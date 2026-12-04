//! `mcli version ...` and `mcli server`.

use crate::cli::VersionAction;
use crate::core::config::{Paths, Result};
use crate::core::loader::{self, Loader};
use crate::core::profile::load_profiles;
use crate::core::version::{
    self, dependants, download_server_jar, installed_versions, list_available, read_local_version,
    resolve_alias,
};
use reqwest::Client;
use std::path::PathBuf;

pub async fn handle(action: VersionAction, client: &Client, paths: &Paths) -> Result<()> {
    match action {
        VersionAction::List { snapshots, local } => list(client, paths, snapshots, local).await,
        VersionAction::Install {
            version,
            loader,
            loader_version,
        } => {
            let id = version::install(
                client,
                paths,
                &version,
                loader.unwrap_or(Loader::Vanilla),
                loader_version.as_deref(),
            )
            .await?;
            println!("    Use it in a profile: mcli profile create <name> --version {id}");
            Ok(())
        }
        VersionAction::Loaders {
            loader,
            version,
            all,
        } => loaders(client, paths, loader, &version, all).await,
        VersionAction::Uninstall { version } => uninstall(paths, &version),
        VersionAction::Server { version, output } => server(client, paths, &version, output).await,
    }
}

pub async fn server(
    client: &Client,
    paths: &Paths,
    version: &str,
    output: Option<PathBuf>,
) -> Result<()> {
    let out = output.unwrap_or_else(|| PathBuf::from("."));
    download_server_jar(client, paths, version, &out).await?;
    Ok(())
}

async fn list(client: &Client, paths: &Paths, snapshots: bool, local: bool) -> Result<()> {
    let profiles = load_profiles(paths);
    println!("=== Installed versions ===");
    let installed = installed_versions(paths);
    if installed.is_empty() {
        println!("None");
    }
    for id in &installed {
        let parent = read_local_version(paths, id)
            .and_then(|v| v["inheritsFrom"].as_str().map(String::from));
        let mut users: Vec<&str> = profiles
            .iter()
            .filter(|(_, p)| &p.version == id)
            .map(|(n, _)| n.as_str())
            .collect();
        users.sort_by_key(|n| n.to_lowercase());
        let mut line = format!("  {id}");
        if let Some(p) = parent {
            line.push_str(&format!("  (on {p})"));
        }
        if !users.is_empty() {
            line.push_str(&format!("  used by: {}", users.join(", ")));
        }
        println!("{line}");
    }
    if local {
        return Ok(());
    }
    let list = list_available(client).await?;
    println!("\n=== Official Mojang versions ===");
    println!("Latest release:  {}", list.latest_release);
    println!("Latest snapshot: {}", list.latest_snapshot);
    let shown: Vec<&str> = list
        .versions
        .iter()
        .filter(|v| snapshots || v.kind == "release")
        .map(|v| v.id.as_str())
        .collect();
    let preview: Vec<&str> = shown.iter().copied().take(30).collect();
    println!(
        "Available: {} ... (+{} more{})",
        preview.join(", "),
        shown.len().saturating_sub(30),
        if snapshots {
            ""
        } else {
            "; --snapshots shows snapshots"
        }
    );
    Ok(())
}

async fn loaders(
    client: &Client,
    paths: &Paths,
    loader: Loader,
    version: &str,
    all: bool,
) -> Result<()> {
    if loader == Loader::Vanilla {
        return Err(
            "Vanilla has no loader versions; choose fabric, quilt, forge or neoforge.".into(),
        );
    }
    let version = resolve_alias(client, paths, version).await?;
    let list = loader::list_versions(client, loader, &version).await?;
    let installed = loader::find_installed(paths, loader, &version);
    println!("=== {loader} versions for Minecraft {version} ===");
    let mut shown: Vec<_> = list.iter().filter(|v| all || v.stable).collect();
    if shown.is_empty() {
        shown = list.iter().collect();
    }
    for (i, v) in shown
        .iter()
        .take(if all { usize::MAX } else { 20 })
        .enumerate()
    {
        let mut tags = Vec::new();
        if v.recommended {
            tags.push("recommended");
        }
        if i == 0 {
            tags.push("latest");
        }
        if !v.stable {
            tags.push("unstable");
        }
        if installed.as_deref().is_some_and(|id| {
            loader::describe(paths, id).loader_version.as_deref() == Some(&v.version)
        }) {
            tags.push("installed");
        }
        let tag = if tags.is_empty() {
            String::new()
        } else {
            format!("  ({})", tags.join(", "))
        };
        println!("  {}{}", v.version, tag);
    }
    if !all && shown.len() > 20 {
        println!("  ... {} more (use --all)", shown.len() - 20);
    }
    Ok(())
}

fn uninstall(paths: &Paths, version: &str) -> Result<()> {
    crate::core::config::validate_id(version)?;
    if !paths.versions.join(version).exists() {
        return Err(format!(
            "Version '{version}' is not installed. See: mcli version list --local"
        )
        .into());
    }
    let children = dependants(paths, version);
    if !children.is_empty() {
        println!(
            "[!] Note: {} inherit from {version} and will download it again on next launch.",
            children.join(", ")
        );
    }
    let mut users: Vec<String> = load_profiles(paths)
        .into_iter()
        .filter(|(_, p)| p.version == version)
        .map(|(n, _)| n)
        .collect();
    users.sort();
    version::uninstall(paths, version)?;
    println!("[+] Uninstalled {version}.");
    if !users.is_empty() {
        println!(
            "    Used by {}: it is downloaded (or installed) again on their next launch.",
            users.join(", ")
        );
    }
    Ok(())
}
