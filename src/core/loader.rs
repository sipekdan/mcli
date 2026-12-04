//! Mod-loader installation: Fabric, Quilt, Forge and NeoForge.
//!
//! Every loader ends up as an ordinary version JSON in `versions/<id>/` that
//! `inheritsFrom` the vanilla version, so launching a modded version uses
//! exactly the same pipeline as vanilla.
//!
//! - Fabric / Quilt publish a ready-made version JSON through their meta APIs.
//! - Legacy Forge installers (<= 1.12.2 early builds) embed a version JSON and
//!   the universal jar, which mcli unpacks itself.
//! - Modern Forge / NeoForge must patch the game jar, which only their
//!   installer can do; mcli runs it headlessly with `--installClient`.

use crate::core::config::{Paths, Result, validate_id};
use crate::core::http::{download_file, get_json, get_text, read_zip_entry};
use crate::core::report::say;
use crate::core::rules::compare_versions;
use crate::core::version::{
    maven_to_path, read_local_version, resolve_blueprint, version_json_path,
};
use reqwest::Client;
use serde_json::Value;
use std::fmt;
use std::fs::{self, File};
use std::io;
use std::process::Command;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Loader {
    Vanilla,
    Fabric,
    Quilt,
    Forge,
    Neoforge,
}

impl Loader {
    pub const ALL: [Loader; 5] = [
        Loader::Vanilla,
        Loader::Fabric,
        Loader::Quilt,
        Loader::Forge,
        Loader::Neoforge,
    ];
}

/// What an installed (or planned) version id is made of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VersionInfo {
    /// The vanilla game version underneath (or the id itself).
    pub mc: String,
    pub loader: Loader,
    /// `None` for vanilla.
    pub loader_version: Option<String>,
    /// A child version mcli does not recognize (e.g. a hand-installed one).
    pub custom: bool,
}

/// Work out the game version and mod loader of a version id, using the
/// locally installed version JSONs for the game version when available.
pub fn describe(paths: &Paths, id: &str) -> VersionInfo {
    let local_parent =
        read_local_version(paths, id).and_then(|v| v["inheritsFrom"].as_str().map(String::from));
    let mc_from_disk = local_parent
        .as_ref()
        .map(|_| crate::core::version::base_game_version(paths, id));
    let parsed = parse_loader_id(id, mc_from_disk.as_deref());
    match parsed {
        Some((loader, mc, loader_version)) => VersionInfo {
            mc,
            loader,
            loader_version: Some(loader_version),
            custom: false,
        },
        None => VersionInfo {
            custom: local_parent.is_some(),
            mc: mc_from_disk.unwrap_or_else(|| id.to_string()),
            loader: Loader::Vanilla,
            loader_version: None,
        },
    }
}

/// Recognize the version ids the loaders produce:
/// `fabric-loader-0.16.9-1.21.1`, `quilt-loader-0.26.4-1.21.1`,
/// `1.20.1-forge-47.3.0`, `1.7.10-Forge10.13.4.1614-1.7.10`,
/// `1.8.9-forge1.8.9-11.15.1.2318-1.8.9`, `neoforge-21.1.77`.
/// `mc` is the known base version, if the version JSON is installed.
fn parse_loader_id(id: &str, mc: Option<&str>) -> Option<(Loader, String, String)> {
    let lower = id.to_ascii_lowercase();
    for (prefix, loader) in [
        ("fabric-loader-", Loader::Fabric),
        ("quilt-loader-", Loader::Quilt),
    ] {
        if let Some(rest) = id.strip_prefix(prefix) {
            let (lv, game) = match mc {
                Some(mc) => (rest.strip_suffix(&format!("-{mc}"))?, mc.to_string()),
                None => {
                    let (lv, game) = rest.split_once('-')?;
                    (lv, game.to_string())
                }
            };
            return (!lv.is_empty()).then(|| (loader, game, lv.to_string()));
        }
    }
    if let Some(rest) = lower.strip_prefix("neoforge-") {
        let version = &id[id.len() - rest.len()..];
        let game = match mc {
            Some(mc) => mc.to_string(),
            None => neoforge_game_version(version)?,
        };
        return Some((Loader::Neoforge, game, version.to_string()));
    }
    let pos = lower.find("forge")?;
    if lower.contains("neoforge") {
        return None;
    }
    let game = match mc {
        Some(mc) => mc.to_string(),
        None => id[..pos].trim_end_matches('-').to_string(),
    };
    if game.is_empty() {
        return None;
    }
    let mut rest = id[pos + "forge".len()..].trim_start_matches('-');
    rest = rest.strip_prefix(&format!("{game}-")).unwrap_or(rest);
    rest = rest.strip_suffix(&format!("-{game}")).unwrap_or(rest);
    (!rest.is_empty()).then(|| (Loader::Forge, game, rest.to_string()))
}

/// Inverse of `neoforge_prefix`: 21.1.77 -> 1.21.1, 21.0.5 -> 1.21,
/// 26.1.0.3 -> 26.1, 26.1.1.3 -> 26.1.1.
fn neoforge_game_version(version: &str) -> Option<String> {
    let parts: Vec<&str> = version.split(['.', '-']).collect();
    let (a, b, c) = (parts.first()?, parts.get(1)?, parts.get(2)?);
    let year: u32 = a.parse().ok()?;
    if year >= 25 && parts.len() >= 4 {
        return Some(if *c == "0" {
            format!("{a}.{b}")
        } else {
            format!("{a}.{b}.{c}")
        });
    }
    Some(if *b == "0" {
        format!("1.{a}")
    } else {
        format!("1.{a}.{b}")
    })
}

impl fmt::Display for Loader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Loader::Vanilla => "Vanilla",
            Loader::Fabric => "Fabric",
            Loader::Quilt => "Quilt",
            Loader::Forge => "Forge",
            Loader::Neoforge => "NeoForge",
        })
    }
}

#[derive(Debug, Clone)]
pub struct LoaderVersion {
    pub version: String,
    pub stable: bool,
    pub recommended: bool,
}

const FABRIC_META: &str = "https://meta.fabricmc.net/v2";
const QUILT_META: &str = "https://meta.quiltmc.org/v3";
const FORGE_MAVEN: &str = "https://maven.minecraftforge.net/net/minecraftforge/forge";
const FORGE_PROMOS: &str =
    "https://files.minecraftforge.net/net/minecraftforge/forge/promotions_slim.json";
const NEOFORGE_MAVEN: &str = "https://maven.neoforged.net/releases/net/neoforged/neoforge";
const NEOFORGE_VERSIONS: &str =
    "https://maven.neoforged.net/api/maven/versions/releases/net/neoforged/neoforge";

/// Available loader versions for a game version, newest first.
pub async fn list_versions(
    client: &Client,
    loader: Loader,
    mc: &str,
) -> Result<Vec<LoaderVersion>> {
    let list = match loader {
        Loader::Vanilla => return Err("Vanilla has no loader versions".into()),
        Loader::Fabric | Loader::Quilt => {
            let base = if loader == Loader::Fabric {
                FABRIC_META
            } else {
                QUILT_META
            };
            let data = get_json(client, &format!("{base}/versions/loader/{mc}"), None).await?;
            let mut list: Vec<LoaderVersion> = data
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|entry| {
                    let l = &entry["loader"];
                    let version = l["version"].as_str()?.to_string();
                    // Quilt has no `stable` flag; it marks pre-releases in the name.
                    let stable = l["stable"]
                        .as_bool()
                        .unwrap_or_else(|| !is_prerelease(&version));
                    Some(LoaderVersion {
                        version,
                        stable,
                        recommended: false,
                    })
                })
                .collect();
            // Quilt's API returns versions in no particular order, and the
            // first stable entry is what gets installed by default.
            list.sort_by(newest_first);
            list
        }
        Loader::Forge => {
            let xml = get_text(client, &format!("{FORGE_MAVEN}/maven-metadata.xml")).await?;
            let promos = get_json(client, FORGE_PROMOS, None)
                .await
                .unwrap_or(Value::Null);
            let recommended = promos["promos"][format!("{mc}-recommended")].as_str();
            let prefix = format!("{mc}-");
            let mut list: Vec<LoaderVersion> = xml_versions(&xml)
                .filter_map(|full| full.strip_prefix(&prefix))
                // Old builds repeat the game version as a suffix: 10.13.4.1614-1.7.10
                .map(|v| v.split('-').next().unwrap_or(v).to_string())
                .map(|version| LoaderVersion {
                    stable: true,
                    recommended: Some(version.as_str()) == recommended,
                    version,
                })
                .collect();
            list.sort_by(|a, b| compare_versions(&b.version, &a.version));
            list.dedup_by(|a, b| a.version == b.version);
            list
        }
        Loader::Neoforge => {
            let data = get_json(client, NEOFORGE_VERSIONS, None).await?;
            let prefix = neoforge_prefix(mc);
            let mut list: Vec<LoaderVersion> = data["versions"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .filter(|v| prefix.as_deref().is_some_and(|p| v.starts_with(p)))
                .map(|v| LoaderVersion {
                    version: v.to_string(),
                    stable: !is_prerelease(v),
                    recommended: false,
                })
                .collect();
            list.sort_by(|a, b| compare_versions(&b.version, &a.version));
            list
        }
    };
    if list.is_empty() {
        let hint = if loader == Loader::Neoforge && mc == "1.20.1" {
            " (NeoForge for 1.20.1 is Forge-compatible; choose Forge instead)"
        } else {
            ""
        };
        return Err(format!("{loader} has no builds for Minecraft {mc}{hint}").into());
    }
    Ok(list)
}

/// Newest first; a release ranks above its own pre-releases
/// (0.29.0 before 0.29.0-beta.3).
fn newest_first(a: &LoaderVersion, b: &LoaderVersion) -> std::cmp::Ordering {
    let release = |v: &str| v.split('-').next().unwrap_or(v).to_string();
    compare_versions(&release(&b.version), &release(&a.version))
        .then(b.stable.cmp(&a.stable))
        .then_with(|| compare_versions(&b.version, &a.version))
}

fn is_prerelease(v: &str) -> bool {
    let v = v.to_ascii_lowercase();
    v.contains("beta") || v.contains("alpha") || v.contains("-rc") || v.contains("pre")
}

fn xml_versions(xml: &str) -> impl Iterator<Item = &str> {
    xml.split("<version>")
        .skip(1)
        .filter_map(|chunk| chunk.split_once("</version>").map(|(v, _)| v.trim()))
}

/// NeoForge versions encode the game version: 1.21.1 -> 21.1.x,
/// 1.21 -> 21.0.x, and since the 2026 scheme 26.1 -> 26.1.0.x, 26.1.1 -> 26.1.1.x.
fn neoforge_prefix(mc: &str) -> Option<String> {
    let parts: Vec<&str> = mc.split('.').collect();
    if parts
        .iter()
        .any(|p| p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    match parts.as_slice() {
        ["1", minor] => Some(format!("{minor}.0.")),
        ["1", minor, patch] => Some(format!("{minor}.{patch}.")),
        [year, drop] => Some(format!("{year}.{drop}.0.")),
        [year, drop, patch] => Some(format!("{year}.{drop}.{patch}.")),
        _ => None,
    }
}

fn pick(
    list: &[LoaderVersion],
    requested: Option<&str>,
    loader: Loader,
    mc: &str,
) -> Result<String> {
    if let Some(req) = requested {
        return list
            .iter()
            .find(|v| v.version == req)
            .map(|v| v.version.clone())
            .ok_or_else(|| format!("{loader} {req} is not available for Minecraft {mc}.").into());
    }
    Ok(list
        .iter()
        .find(|v| v.recommended)
        .or_else(|| list.iter().find(|v| v.stable))
        .unwrap_or(&list[0])
        .version
        .clone())
}

/// Does `id` (an installed version) belong to `loader` on game version `mc`?
fn is_loader_version(paths: &Paths, id: &str, loader: Loader, mc: &str) -> bool {
    let lower = id.to_ascii_lowercase();
    let matches_name = match loader {
        Loader::Vanilla => return false,
        Loader::Fabric => lower.starts_with("fabric-loader-"),
        Loader::Quilt => lower.starts_with("quilt-loader-"),
        Loader::Forge => lower.contains("forge") && !lower.starts_with("neoforge"),
        Loader::Neoforge => lower.starts_with("neoforge-"),
    };
    matches_name
        && read_local_version(paths, id).is_some_and(|v| v["inheritsFrom"].as_str() == Some(mc))
}

/// Newest locally installed version of `loader` for `mc`, if any.
pub fn find_installed(paths: &Paths, loader: Loader, mc: &str) -> Option<String> {
    let mut found: Vec<String> = fs::read_dir(&paths.versions)
        .ok()?
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|id| is_loader_version(paths, id, loader, mc))
        .collect();
    found.sort_by(|a, b| compare_versions(b, a));
    found.into_iter().next()
}

/// Use an installed loader if one matches (no network), otherwise install.
pub async fn ensure(
    client: &Client,
    paths: &Paths,
    loader: Loader,
    mc: &str,
    requested: Option<&str>,
) -> Result<String> {
    if loader == Loader::Vanilla {
        return Ok(mc.to_string());
    }
    if requested.is_none()
        && let Some(id) = find_installed(paths, loader, mc)
    {
        return Ok(id);
    }
    install(client, paths, loader, mc, requested).await
}

/// Install a loader version and return the resulting version id.
pub async fn install(
    client: &Client,
    paths: &Paths,
    loader: Loader,
    mc: &str,
    requested: Option<&str>,
) -> Result<String> {
    validate_id(mc)?;
    let list = list_versions(client, loader, mc).await?;
    let version = pick(&list, requested, loader, mc)?;
    say!("=== Installing {loader} {version} for Minecraft {mc} ===");
    match loader {
        Loader::Vanilla => Ok(mc.to_string()),
        Loader::Fabric | Loader::Quilt => {
            let base = if loader == Loader::Fabric {
                FABRIC_META
            } else {
                QUILT_META
            };
            let url = format!("{base}/versions/loader/{mc}/{version}/profile/json");
            let profile = get_json(client, &url, None).await?;
            save_version_json(paths, profile)
        }
        Loader::Forge => {
            // The Maven artifact may carry a game-version suffix on old builds.
            let xml = get_text(client, &format!("{FORGE_MAVEN}/maven-metadata.xml")).await?;
            let exact = format!("{mc}-{version}");
            let full = xml_versions(&xml)
                .find(|v| *v == exact || v.starts_with(&format!("{exact}-")))
                .unwrap_or(&exact)
                .to_string();
            say!(
                "[i] Forge is funded by ads on its download page. If you use it a lot, \
                 consider supporting it: https://www.patreon.com/LexManos/"
            );
            let url = format!("{FORGE_MAVEN}/{full}/forge-{full}-installer.jar");
            install_from_installer(client, paths, &url, mc).await
        }
        Loader::Neoforge => {
            let url = format!("{NEOFORGE_MAVEN}/{version}/neoforge-{version}-installer.jar");
            install_from_installer(client, paths, &url, mc).await
        }
    }
}

fn save_version_json(paths: &Paths, json: Value) -> Result<String> {
    let id = json["id"]
        .as_str()
        .ok_or("Loader profile has no id")?
        .to_string();
    validate_id(&id)?;
    let path = version_json_path(paths, &id);
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    fs::write(&path, serde_json::to_string_pretty(&json)?)?;
    Ok(id)
}

async fn install_from_installer(
    client: &Client,
    paths: &Paths,
    url: &str,
    mc: &str,
) -> Result<String> {
    fs::create_dir_all(&paths.cache)?;
    let file_name = url.rsplit('/').next().unwrap_or("installer.jar");
    let jar = paths.cache.join(file_name);
    download_file(client, url, &jar, false).await?;
    let result = run_installer(client, paths, &jar, mc).await;
    let _ = fs::remove_file(&jar);
    let _ = fs::remove_file(paths.cache.join(format!("{file_name}.log")));
    result
}

async fn run_installer(
    client: &Client,
    paths: &Paths,
    jar: &std::path::Path,
    mc: &str,
) -> Result<String> {
    let profile: Value = serde_json::from_str(
        &read_zip_entry(jar, "install_profile.json")?
            .ok_or("Installer has no install_profile.json")?,
    )?;

    // Legacy format: the full version JSON and the universal jar are embedded.
    if let Some(info) = profile.get("versionInfo") {
        let install = &profile["install"];
        let lib_coord = install["path"]
            .as_str()
            .ok_or("Legacy installer has no install.path")?;
        let embedded = install["filePath"]
            .as_str()
            .ok_or("Legacy installer has no install.filePath")?;
        let rel = maven_to_path(lib_coord).ok_or("Invalid Forge library coordinate")?;
        crate::core::config::validate_relative_path(&rel)?;
        let dest = paths.libraries.join(rel);
        if let Some(dir) = dest.parent() {
            fs::create_dir_all(dir)?;
        }
        let mut archive = zip::ZipArchive::new(File::open(jar)?)?;
        let mut entry = archive.by_name(embedded)?;
        io::copy(&mut entry, &mut File::create(&dest)?)?;
        return save_version_json(paths, info.clone());
    }

    // Modern format: the installer must run to patch the game jar.
    let version_json: Value = serde_json::from_str(
        &read_zip_entry(jar, "version.json")?.ok_or("Installer has no version.json")?,
    )?;
    let id = version_json["id"]
        .as_str()
        .ok_or("Installer version.json has no id")?
        .to_string();
    validate_id(&id)?;
    if version_json_path(paths, &id).exists() {
        say!("[!] {id} is already installed.");
        return Ok(id);
    }

    // The installer reuses our vanilla files and needs a Java runtime.
    let vanilla = resolve_blueprint(client, paths, mc).await?;
    crate::core::launcher::download_game_files(client, paths, &vanilla, None).await?;
    let java = crate::core::runtime::ensure_java(client, paths, &vanilla, None).await?;

    // Installers refuse to run unless the target looks like an official
    // launcher directory. Provide a throwaway profile file for the duration.
    crate::core::profile::migrate_legacy_profiles(paths)?;
    let stub = &paths.legacy_profiles_file;
    let created_stub = !stub.exists();
    if created_stub {
        fs::write(stub, r#"{"profiles":{}}"#)?;
    }
    say!("[!] Running installer (this patches the game and can take a minute)...");
    let mut cmd = Command::new(&java);
    cmd.arg("-jar")
        .arg(jar)
        .arg("--installClient")
        .arg(&paths.base)
        .current_dir(&paths.cache);
    let status = run_logged(cmd).await;
    if created_stub {
        let _ = fs::remove_file(stub);
    }
    let status = status?;
    if !status.success() || !version_json_path(paths, &id).exists() {
        return Err(format!("Installer failed ({status}). See the log above.").into());
    }
    Ok(id)
}

/// Run a process to completion, forwarding its output to the job log.
async fn run_logged(mut cmd: Command) -> io::Result<std::process::ExitStatus> {
    use std::io::BufRead;
    use std::process::Stdio;
    let sink = crate::core::report::current();
    let forward = move |stream: Box<dyn io::Read + Send>| {
        let sink = sink.clone();
        std::thread::spawn(move || {
            for line in io::BufReader::new(stream).lines().map_while(|l| l.ok()) {
                match &sink {
                    Some(sink) => sink.line(format!("  {line}")),
                    None => println!("  {line}"),
                }
            }
        })
    };
    let child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut child = crate::core::runtime::KillOnDrop(child);
    let readers = [
        child.0.stdout.take().map(|s| forward(Box::new(s))),
        child.0.stderr.take().map(|s| forward(Box::new(s))),
    ];
    let status = child.wait().await?;
    for reader in readers.into_iter().flatten() {
        let _ = reader.join();
    }
    Ok(status)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_game_versions_to_neoforge_prefixes() {
        assert_eq!(neoforge_prefix("1.21.1").as_deref(), Some("21.1."));
        assert_eq!(neoforge_prefix("1.21").as_deref(), Some("21.0."));
        assert_eq!(neoforge_prefix("26.1").as_deref(), Some("26.1.0."));
        assert_eq!(neoforge_prefix("26.1.1").as_deref(), Some("26.1.1."));
        assert_eq!(neoforge_prefix("26.4-snapshot-1"), None);
    }

    #[test]
    fn recognizes_loader_version_ids() {
        let p = |id: &str, mc: Option<&str>| parse_loader_id(id, mc);
        let s = |l, mc: &str, v: &str| Some((l, mc.to_string(), v.to_string()));
        assert_eq!(
            p("fabric-loader-0.16.9-1.21.1", None),
            s(Loader::Fabric, "1.21.1", "0.16.9")
        );
        assert_eq!(
            p("fabric-loader-0.16.9-24w14a", Some("24w14a")),
            s(Loader::Fabric, "24w14a", "0.16.9")
        );
        assert_eq!(
            p("quilt-loader-0.26.4-beta.1-1.21.1", Some("1.21.1")),
            s(Loader::Quilt, "1.21.1", "0.26.4-beta.1")
        );
        assert_eq!(
            p("1.20.1-forge-47.3.0", None),
            s(Loader::Forge, "1.20.1", "47.3.0")
        );
        assert_eq!(
            p("1.12.2-forge-14.23.5.2859", None),
            s(Loader::Forge, "1.12.2", "14.23.5.2859")
        );
        assert_eq!(
            p("1.7.10-Forge10.13.4.1614-1.7.10", None),
            s(Loader::Forge, "1.7.10", "10.13.4.1614")
        );
        assert_eq!(
            p("1.8.9-forge1.8.9-11.15.1.2318-1.8.9", None),
            s(Loader::Forge, "1.8.9", "11.15.1.2318")
        );
        assert_eq!(
            p("neoforge-21.1.77", None),
            s(Loader::Neoforge, "1.21.1", "21.1.77")
        );
        assert_eq!(
            p("neoforge-21.0.5-beta", None),
            s(Loader::Neoforge, "1.21", "21.0.5-beta")
        );
        assert_eq!(
            p("neoforge-26.1.0.3", None),
            s(Loader::Neoforge, "26.1", "26.1.0.3")
        );
        assert_eq!(p("1.21.1", None), None);
        assert_eq!(p("OptiFine_1.20.1_HD_U_I6", None), None);
    }

    #[test]
    fn neoforge_versions_round_trip_to_their_prefix() {
        for mc in ["1.21.1", "1.21", "1.20.4", "26.1", "26.1.1"] {
            let prefix = neoforge_prefix(mc).unwrap();
            assert_eq!(
                neoforge_game_version(&format!("{prefix}7")).as_deref(),
                Some(mc),
                "{mc}"
            );
        }
    }

    #[test]
    fn describes_installed_and_unknown_versions() {
        let base = std::env::temp_dir().join(format!("mcli-describe-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let paths = Paths::with_base(base.clone());
        let write = |id: &str, json: &str| {
            let path = version_json_path(&paths, id);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, json).unwrap();
        };
        write("1.21.1", r#"{"id":"1.21.1"}"#);
        write(
            "fabric-loader-0.16.9-1.21.1",
            r#"{"id":"fabric-loader-0.16.9-1.21.1","inheritsFrom":"1.21.1"}"#,
        );
        write("MyPack", r#"{"id":"MyPack","inheritsFrom":"1.21.1"}"#);

        let fabric = describe(&paths, "fabric-loader-0.16.9-1.21.1");
        assert_eq!(
            (fabric.loader, fabric.mc.as_str(), fabric.custom),
            (Loader::Fabric, "1.21.1", false)
        );
        assert_eq!(fabric.loader_version.as_deref(), Some("0.16.9"));
        let vanilla = describe(&paths, "1.21.1");
        assert_eq!((vanilla.loader, vanilla.custom), (Loader::Vanilla, false));
        let alias = describe(&paths, "latest");
        assert_eq!(
            (alias.mc.as_str(), alias.loader),
            ("latest", Loader::Vanilla)
        );
        let custom = describe(&paths, "MyPack");
        assert_eq!((custom.mc.as_str(), custom.custom), ("1.21.1", true));
        fs::remove_dir_all(base).unwrap();
    }

    #[tokio::test]
    async fn installer_output_is_forwarded_to_the_log() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "echo out; echo err >&2; exit 3"]);
        let status = run_logged(cmd).await.unwrap();
        assert_eq!(status.code(), Some(3));
    }

    #[test]
    fn parses_maven_metadata_versions() {
        let xml = "<metadata><versioning><versions><version>1.21.1-52.1.20</version>\n<version>1.7.10-10.13.4.1614-1.7.10</version></versions></versioning></metadata>";
        assert_eq!(
            xml_versions(xml).collect::<Vec<_>>(),
            ["1.21.1-52.1.20", "1.7.10-10.13.4.1614-1.7.10"]
        );
    }

    #[test]
    fn sorts_unordered_quilt_versions_newest_first() {
        let v = |version: &str| LoaderVersion {
            version: version.into(),
            stable: !is_prerelease(version),
            recommended: false,
        };
        let mut list = vec![
            v("0.20.0-beta.9"),
            v("0.24.0"),
            v("0.29.0-beta.3"),
            v("0.29.0"),
            v("0.16.1-beta.3"),
            v("0.28.1"),
        ];
        list.sort_by(newest_first);
        let order: Vec<_> = list.iter().map(|v| v.version.as_str()).collect();
        assert_eq!(
            order,
            [
                "0.29.0",
                "0.29.0-beta.3",
                "0.28.1",
                "0.24.0",
                "0.20.0-beta.9",
                "0.16.1-beta.3"
            ]
        );
        assert_eq!(pick(&list, None, Loader::Quilt, "x").unwrap(), "0.29.0");
    }

    #[test]
    fn picks_recommended_then_stable() {
        let v = |version: &str, stable, recommended| LoaderVersion {
            version: version.into(),
            stable,
            recommended,
        };
        let list = [
            v("3-beta", false, false),
            v("2", true, false),
            v("1", true, true),
        ];
        assert_eq!(pick(&list, None, Loader::Forge, "x").unwrap(), "1");
        assert_eq!(pick(&list[..2], None, Loader::Forge, "x").unwrap(), "2");
        assert_eq!(
            pick(&list, Some("3-beta"), Loader::Forge, "x").unwrap(),
            "3-beta"
        );
        assert!(pick(&list, Some("9"), Loader::Forge, "x").is_err());
    }
}
