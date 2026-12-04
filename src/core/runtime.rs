//! Java runtime discovery and portable Adoptium runtime installation.

use crate::core::config::{ADOPTIUM_ARCH, ADOPTIUM_OS, Paths, Result};
use crate::core::http::{download_verified, extract_zip, file_sha256, get_json};
use crate::core::report::say;
use reqwest::Client;
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn find_java_bin(dir: &Path, bin_name: &str) -> Option<PathBuf> {
    // Adoptium archives contain a versioned top-level directory, so the exact
    // extraction path cannot be assumed.
    for entry in fs::read_dir(dir).ok()?.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if let Some(found) = find_java_bin(&path, bin_name) {
                return Some(found);
            }
        } else if path.file_name().and_then(|n| n.to_str()) == Some(bin_name)
            && path
                .parent()
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str())
                == Some("bin")
        {
            return Some(path);
        }
    }
    None
}

/// A child process that is killed if the job waiting for it is cancelled,
/// so nothing keeps writing files after the job let go of them.
pub struct KillOnDrop(pub std::process::Child);

impl KillOnDrop {
    pub async fn wait(&mut self) -> std::io::Result<std::process::ExitStatus> {
        loop {
            if let Some(status) = self.0.try_wait()? {
                return Ok(status);
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    }
}

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        if let Ok(None) = self.0.try_wait() {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

pub async fn ensure_java(
    client: &Client,
    paths: &Paths,
    blueprint: &Value,
    custom_java: Option<&str>,
) -> Result<String> {
    if let Some(cj) = custom_java
        && !cj.is_empty()
        && cj != "bundled"
    {
        return Ok(cj.to_string());
    }

    // Mojang version metadata specifies the Java major required by each game.
    let major = blueprint["javaVersion"]["majorVersion"]
        .as_u64()
        .unwrap_or(8);
    let java_dir = paths.java.join(format!("java{}", major));
    let bin_name = if cfg!(windows) { "java.exe" } else { "java" };

    if let Some(found) = find_java_bin(&java_dir, bin_name) {
        return Ok(found.to_string_lossy().to_string());
    }

    say!(
        "\n[!] Java {} not found. Downloading Adoptium JRE for {}...",
        major,
        ADOPTIUM_OS
    );
    fs::create_dir_all(&paths.java)?;

    let ext = if cfg!(windows) { "zip" } else { "tar.gz" };
    let archive_path = paths.java.join(format!("jre{}.{}", major, ext));

    // Adoptium does not publish every combination: there is no Java 16 JRE
    // (Minecraft 1.17) and no Java 8 build for Apple Silicon. Fall back to a
    // JDK, then to x64 (which macOS runs through Rosetta).
    let mut candidates = vec![(ADOPTIUM_ARCH, "jre"), (ADOPTIUM_ARCH, "jdk")];
    if cfg!(target_os = "macos") && ADOPTIUM_ARCH == "aarch64" {
        candidates.extend([("x64", "jre"), ("x64", "jdk")]);
    }
    let mut chosen = None;
    let mut last_error: Option<String> = None;
    for (arch, image) in candidates {
        let url = format!(
            "https://api.adoptium.net/v3/assets/latest/{major}/hotspot?architecture={arch}&image_type={image}&os={ADOPTIUM_OS}&vendor=eclipse"
        );
        match get_json(client, &url, None).await {
            // An empty list means Adoptium has no such build.
            Ok(list) => {
                if let Some(package) = list[0]["binary"].get("package") {
                    chosen = Some(package.clone());
                    break;
                }
            }
            Err(error) => last_error = Some(error.to_string()),
        }
    }
    let Some(package) = chosen else {
        return Err(format!(
            "No Java {major} runtime available from Adoptium for {ADOPTIUM_OS}/{ADOPTIUM_ARCH}{}. \
             Install one yourself and set the profile's Java path.",
            last_error.map(|e| format!(" ({e})")).unwrap_or_default()
        )
        .into());
    };
    let link = package["link"]
        .as_str()
        .ok_or("Adoptium package has no link")?;
    download_verified(
        client,
        link,
        &archive_path,
        None,
        package["size"].as_u64(),
        false,
    )
    .await?;
    // Adoptium publishes a SHA-256 for every package.
    if let Some(expected) = package["checksum"].as_str() {
        let actual = file_sha256(&archive_path)?;
        if !actual.eq_ignore_ascii_case(expected) {
            let _ = fs::remove_file(&archive_path);
            return Err(format!(
                "Java {major} download is corrupt (SHA-256 {actual}, expected {expected}). Try again."
            )
            .into());
        }
    }
    say!("Extracting Java {}...", major);

    // Extract next to the final folder and move it into place only when
    // complete, so an interrupted extraction is never taken for a runtime.
    let staging = paths.java.join(format!(".java{major}.partial"));
    if staging.exists() {
        fs::remove_dir_all(&staging)?;
    }
    fs::create_dir_all(&staging)?;
    if cfg!(windows) {
        let (archive, target) = (archive_path.clone(), staging.clone());
        tokio::task::spawn_blocking(move || extract_zip(&archive, &target))
            .await
            .map_err(|e| e.to_string())??;
    } else {
        let tar = Command::new("tar")
            .args([
                "-xzf",
                &archive_path.to_string_lossy(),
                "-C",
                &staging.to_string_lossy(),
            ])
            .spawn()?;
        let status = KillOnDrop(tar).wait().await?;
        if !status.success() {
            return Err(format!("Java archive extraction failed with {status}").into());
        }
    }
    // Whatever is left in the final folder holds no usable runtime.
    if java_dir.exists() {
        fs::remove_dir_all(&java_dir)?;
    }
    fs::rename(&staging, &java_dir)?;
    if let Err(error) = fs::remove_file(&archive_path) {
        say!(
            "[!] Java was extracted, but the temporary archive could not be removed ({}): {}",
            archive_path.display(),
            error
        );
    }

    let found =
        find_java_bin(&java_dir, bin_name).ok_or("Java binary not found after extraction!")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&found, fs::Permissions::from_mode(0o755));
    }
    Ok(found.to_string_lossy().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[tokio::test]
    async fn cancelled_waits_kill_the_process() {
        let child = Command::new("sleep").arg("30").spawn().unwrap();
        let pid = child.id();
        let mut guarded = KillOnDrop(child);
        // Cancel the wait, as aborting a job does.
        let wait = tokio::time::timeout(std::time::Duration::from_millis(200), guarded.wait());
        assert!(wait.await.is_err());
        drop(guarded);
        assert!(!Path::new(&format!("/proc/{pid}")).exists());
    }
}
