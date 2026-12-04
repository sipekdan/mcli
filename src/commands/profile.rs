//! `mcli profile ...`: profiles are the center of mcli. Each one names a game
//! version (and mod loader) and a game folder; `mcli run` only ever launches
//! a profile.

use super::{
    absolute_path, get_profile, missing_profile, print_table, shell_word, show_game_dir, show_path,
};
use crate::cli::{ProfileAction, ProfileSettings};
use crate::core::config::{Paths, Result};
use crate::core::launcher::split_command;
use crate::core::loader::{self, Loader};
use crate::core::profile::{
    Profile, load_profiles_checked, managed_dir, remove_profile, rename_profile, save_profiles,
};
use crate::core::report::say;
use crate::core::version::{resolve_alias, resolve_blueprint, version_json_path};
use crate::data::{self, LauncherData};
use crate::mods;
use reqwest::Client;
use std::path::{Path, PathBuf};

pub async fn handle(action: ProfileAction, client: &Client, paths: &Paths) -> Result<()> {
    match action {
        ProfileAction::List => list(paths),
        ProfileAction::Show { name } => show(paths, &name),
        ProfileAction::Create { name, settings } => create(client, paths, &name, &settings).await,
        ProfileAction::Edit { name, settings } => edit(client, paths, &name, &settings).await,
        ProfileAction::Copy { name, new_name } => copy(paths, &name, new_name.as_deref()),
        ProfileAction::Rename { name, new_name } => rename(paths, &name, &new_name),
        ProfileAction::Remove { name, purge } => remove(paths, &name, purge),
        ProfileAction::Dir { name } => {
            println!("{}", get_profile(paths, &name)?.game_dir);
            Ok(())
        }
    }
}

// ---------- display ----------

/// "1.21.1", "1.21.1 + Fabric 0.16.9", or a version id mcli does not know.
pub fn version_summary(paths: &Paths, version: &str) -> String {
    let info = loader::describe(paths, version);
    if info.custom {
        return version.to_string();
    }
    match &info.loader_version {
        Some(lv) => format!("{} + {} {lv}", info.mc, info.loader),
        None => info.mc,
    }
}

fn memory_summary(jvm_args: &str) -> String {
    match data::split_jvm_args(jvm_args).0 {
        Some(mb) => data::format_memory(mb),
        None => "Java default".into(),
    }
}

fn window_summary(p: &Profile) -> String {
    if p.fullscreen {
        "fullscreen".into()
    } else if p.width == "auto" || p.height == "auto" {
        "auto".into()
    } else {
        format!("{}x{}", p.width, p.height)
    }
}

fn played_summary(meta: &Profile) -> String {
    if meta.play_secs == 0 && meta.last_played == 0 {
        return "never".into();
    }
    format!(
        "{}, last {}",
        data::format_duration(meta.play_secs),
        data::format_ago(meta.last_played, data::unix_now())
    )
}

/// Worlds in a game folder (folders in `saves` with a `level.dat`).
pub fn worlds(game_dir: &Path) -> Vec<String> {
    let mut list: Vec<String> = std::fs::read_dir(game_dir.join("saves"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().join("level.dat").is_file())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    list.sort_by_key(|w| w.to_lowercase());
    list
}

fn list(paths: &Paths) -> Result<()> {
    let profiles = load_profiles_checked(paths)?;
    if profiles.is_empty() {
        println!("No profiles yet. Create one:");
        println!("  mcli profile create <name> --version <version> [--loader fabric]");
        return Ok(());
    }
    let mut names: Vec<&String> = profiles.keys().collect();
    names.sort_by(|a, b| a.to_lowercase().cmp(&b.to_lowercase()).then(a.cmp(b)));
    let any_group = profiles.values().any(|p| !p.group.is_empty());
    let mut rows = Vec::new();
    for name in names {
        let p = &profiles[name];
        let meta = p;
        let mut row = vec![
            name.clone(),
            version_summary(paths, &p.version),
            memory_summary(&p.jvm_args),
        ];
        if any_group {
            row.push(meta.group.clone());
        }
        row.push(if meta.play_secs > 0 {
            data::format_duration(meta.play_secs)
        } else {
            "-".into()
        });
        row.push(data::format_ago(meta.last_played, data::unix_now()));
        row.push(show_game_dir(paths, name, p));
        rows.push(row);
    }
    let header: Vec<&str> = if any_group {
        vec![
            "NAME",
            "VERSION",
            "MEMORY",
            "GROUP",
            "PLAYED",
            "LAST PLAYED",
            "FOLDER",
        ]
    } else {
        vec![
            "NAME",
            "VERSION",
            "MEMORY",
            "PLAYED",
            "LAST PLAYED",
            "FOLDER",
        ]
    };
    print_table(&header, &rows);
    println!("\n(managed) = {}", show_path(&managed_dir(paths, "<name>")));
    Ok(())
}

fn show(paths: &Paths, name: &str) -> Result<()> {
    let p = get_profile(paths, name)?;
    let meta = &p;
    let info = loader::describe(paths, &p.version);
    let game_dir = PathBuf::from(&p.game_dir);
    let folder_note = if game_dir == managed_dir(paths, name) {
        " (managed)"
    } else {
        ""
    };
    let (_, extra_jvm) = data::split_jvm_args(&p.jvm_args);

    let mut rows: Vec<(&str, String)> = vec![
        ("Profile", name.to_string()),
        ("Version", {
            let summary = version_summary(paths, &p.version);
            if summary == p.version {
                summary
            } else {
                format!("{summary} ({})", p.version)
            }
        }),
        (
            "Game folder",
            format!("{}{folder_note}", game_dir.display()),
        ),
        ("Memory", memory_summary(&p.jvm_args)),
        (
            "JVM args",
            if extra_jvm.is_empty() {
                "-".into()
            } else {
                extra_jvm
            },
        ),
        ("Java", p.java_bin.clone()),
        ("Window", window_summary(&p)),
        (
            "Wrapper",
            if meta.wrapper.is_empty() {
                "-".into()
            } else {
                meta.wrapper.clone()
            },
        ),
        (
            "Group",
            if meta.group.is_empty() {
                "-".into()
            } else {
                meta.group.clone()
            },
        ),
    ];
    let mods_dir = game_dir.join("mods");
    let mod_files = mods::list_mods(&mods_dir, &mut mods::Cache::new());
    if info.loader != Loader::Vanilla || !mod_files.is_empty() {
        let off = mod_files.iter().filter(|m| !m.enabled).count();
        let mut text = format!("{} in {}", mod_files.len(), show_path(&mods_dir));
        if off > 0 {
            text = format!(
                "{} ({off} turned off) in {}",
                mod_files.len(),
                show_path(&mods_dir)
            );
        }
        rows.push(("Mods", text));
    }
    let worlds = worlds(&game_dir);
    rows.push((
        "Worlds",
        if worlds.is_empty() {
            "-".into()
        } else {
            worlds.join(", ")
        },
    ));
    rows.push(("Played", played_summary(meta)));

    let width = rows.iter().map(|(k, _)| k.len()).max().unwrap_or(0);
    for (key, value) in rows {
        println!("{:<width$}  {value}", format!("{key}:"), width = width + 1);
    }
    Ok(())
}

// ---------- create / edit ----------

impl ProfileSettings {
    fn is_empty(&self) -> bool {
        self.version.is_none()
            && self.loader.is_none()
            && self.loader_version.is_none()
            && self.memory.is_none()
            && self.jvm_args.is_none()
            && self.java.is_none()
            && self.game_dir.is_none()
            && self.width.is_none()
            && self.height.is_none()
            && !self.fullscreen
            && !self.no_fullscreen
            && self.wrapper.is_none()
            && self.group.is_none()
    }
}

/// `auto`, or a number of pixels.
fn window_size(value: &str, what: &str) -> Result<String> {
    let v = value.trim();
    if v.is_empty() || v.eq_ignore_ascii_case("auto") {
        return Ok("auto".into());
    }
    match v.parse::<u32>() {
        Ok(n) if (100..=16384).contains(&n) => Ok(n.to_string()),
        _ => Err(format!(
            "--{what} must be a number of pixels (100-16384) or 'auto', not {value:?}."
        )
        .into()),
    }
}

/// `bundled`, or a Java that exists. Paths are stored absolute.
pub fn java_setting(value: &str) -> Result<String> {
    let v = value.trim();
    if v.is_empty() || v.eq_ignore_ascii_case("bundled") {
        return Ok("bundled".into());
    }
    let stored = if v.starts_with('~') || Path::new(v).components().count() > 1 {
        absolute_path(v)?.to_string_lossy().into_owned()
    } else {
        v.to_string()
    };
    if !data::program_exists(&stored) {
        return Err(format!(
            "Java not found at {stored}. Use 'bundled' for the Java mcli downloads."
        )
        .into());
    }
    Ok(stored)
}

/// A wrapper command that can be split and whose program exists.
pub fn checked_wrapper(value: &str) -> Result<String> {
    let v = value.trim();
    if v.is_empty() {
        return Ok(String::new());
    }
    let words = split_command(v).map_err(|e| format!("Wrapper command: {e}"))?;
    if let Some(program) = words.first()
        && !data::program_exists(program)
    {
        return Err(format!("Wrapper command: {program} was not found.").into());
    }
    Ok(v.to_string())
}

/// Apply the settings given on the command line (not the version).
fn apply_settings(
    paths: &Paths,
    name: &str,
    prof: &mut Profile,
    s: &ProfileSettings,
) -> Result<()> {
    if let Some(args) = &s.jvm_args {
        prof.jvm_args = args.split_whitespace().collect::<Vec<_>>().join(" ");
    }
    if let Some(memory) = &s.memory {
        let mb = data::parse_memory(memory)?;
        let (_, rest) = data::split_jvm_args(&prof.jvm_args);
        prof.jvm_args = data::join_jvm_args(mb, &rest);
    }
    if let Some(java) = &s.java {
        prof.java_bin = java_setting(java)?;
    }
    if let Some(dir) = &s.game_dir {
        prof.game_dir = match dir.trim() {
            "" | "default" | "managed" => managed_dir(paths, name),
            other => absolute_path(other)?,
        }
        .to_string_lossy()
        .into_owned();
    }
    if let Some(w) = &s.width {
        prof.width = window_size(w, "width")?;
    }
    if let Some(h) = &s.height {
        prof.height = window_size(h, "height")?;
    }
    if s.fullscreen {
        prof.fullscreen = true;
    }
    if s.no_fullscreen {
        prof.fullscreen = false;
    }
    if let Some(w) = &s.wrapper {
        prof.wrapper = checked_wrapper(w)?;
    }
    if let Some(g) = &s.group {
        prof.group = g.trim().to_string();
    }
    Ok(())
}

/// Make sure a vanilla (or custom) version id exists before saving it.
async fn check_version_exists(client: &Client, paths: &Paths, version: &str) -> Result<()> {
    let id = resolve_alias(client, paths, version).await?;
    resolve_blueprint(client, paths, &id).await?;
    Ok(())
}

/// Work out the version id to store from `--version`, `--loader` and
/// `--loader-version`, installing the loader if needed. `None`: unchanged.
///
/// A modded profile keeps its loader when only `--version` changes (the
/// loader is installed for the new game version); `--loader vanilla`
/// removes it.
async fn plan_version(
    client: &Client,
    paths: &Paths,
    current: Option<&Profile>,
    s: &ProfileSettings,
) -> Result<Option<String>> {
    let info = current.map(|p| loader::describe(paths, &p.version));
    let current_loader = info
        .as_ref()
        .filter(|i| !i.custom && i.loader != Loader::Vanilla)
        .map(|i| i.loader);
    let need_version = || -> Result<String> {
        match (&s.version, &info) {
            (Some(v), _) => Ok(loader::describe(paths, v).mc),
            (None, Some(i)) => Ok(i.mc.clone()),
            (None, None) => Err("--version is required, e.g. --version 1.21.1 (or latest).".into()),
        }
    };
    let loader = match (s.loader, &s.loader_version) {
        (Some(Loader::Vanilla), Some(_)) => {
            return Err("--loader-version needs a mod loader (--loader fabric, ...).".into());
        }
        (Some(l), _) => Some(l),
        (None, Some(_)) => Some(current_loader.ok_or(
            "This profile has no mod loader; choose one with --loader (fabric, quilt, forge, neoforge).",
        )?),
        (None, None) => None,
    };
    match loader {
        Some(Loader::Vanilla) => {
            let mc = need_version()?;
            check_version_exists(client, paths, &mc).await?;
            Ok(Some(mc))
        }
        Some(l) => {
            let mc = resolve_alias(client, paths, &need_version()?).await?;
            let id = loader::ensure(client, paths, l, &mc, s.loader_version.as_deref()).await?;
            Ok(Some(id))
        }
        None => {
            let Some(v) = &s.version else {
                return match current {
                    Some(_) => Ok(None),
                    None => Err(need_version().unwrap_err()),
                };
            };
            let new_info = loader::describe(paths, v);
            let plain = new_info.loader == Loader::Vanilla && !new_info.custom;
            if let (Some(l), true) = (current_loader, plain) {
                let mc = resolve_alias(client, paths, v).await?;
                if let (Some(i), Some(p)) = (&info, current)
                    && i.mc == mc
                    && version_json_path(paths, &p.version).exists()
                {
                    return Ok(None);
                }
                say!(
                    "[i] Keeping {l}: installing it for Minecraft {mc} (--loader vanilla removes it)."
                );
                let id = loader::ensure(client, paths, l, &mc, None).await?;
                return Ok(Some(id));
            }
            check_version_exists(client, paths, v).await?;
            Ok(Some(v.clone()))
        }
    }
}

/// Notes about a game folder: shared with another profile, or already
/// holding files.
fn folder_notes(paths: &Paths, name: &str, prof: &Profile, is_new: bool) -> Result<()> {
    let profiles = load_profiles_checked(paths)?;
    for (other, p) in &profiles {
        if other != name && Path::new(&p.game_dir) == Path::new(&prof.game_dir) {
            println!("[i] Profile '{other}' uses the same game folder.");
        }
    }
    let dir = Path::new(&prof.game_dir);
    if is_new && dir.is_dir() && std::fs::read_dir(dir).is_ok_and(|mut d| d.next().is_some()) {
        println!(
            "[i] {} already has files; this profile will use them.",
            dir.display()
        );
    }
    if (prof.width == "auto") != (prof.height == "auto") {
        println!("[i] Set both --width and --height for a fixed window size.");
    }
    Ok(())
}

async fn create(client: &Client, paths: &Paths, name: &str, s: &ProfileSettings) -> Result<()> {
    data::validate_profile_name(name)?;
    let profiles = load_profiles_checked(paths)?;
    if profiles.contains_key(name) {
        return Err(format!(
            "Profile '{name}' already exists. Change it with: mcli profile edit {} ...",
            shell_word(name)
        )
        .into());
    }
    if let Some(other) = profiles.keys().find(|k| k.eq_ignore_ascii_case(name)) {
        return Err(format!(
            "Profile '{other}' already exists (names must differ in more than capitals)."
        )
        .into());
    }
    let defaults = LauncherData::load_checked(paths)?.settings;
    let mut prof = Profile::new(paths, name, None);
    prof.jvm_args =
        data::join_jvm_args(defaults.default_memory_mb, &data::default_extra_jvm_args());
    prof.java_bin = match defaults.default_java_path.trim() {
        "" => "bundled".into(),
        java => java.to_string(),
    };
    apply_settings(paths, name, &mut prof, s)?;
    prof.version = plan_version(client, paths, None, s)
        .await?
        .ok_or("--version is required")?;

    let mut profiles = load_profiles_checked(paths)?;
    if profiles.contains_key(name) {
        return Err(format!("Profile '{name}' already exists.").into());
    }
    folder_notes(paths, name, &prof, true)?;
    profiles.insert(name.to_string(), prof);
    save_profiles(paths, &profiles)?;
    println!("[+] Created profile '{name}'.\n");
    show(paths, name)?;
    println!("\nLaunch it with: mcli run {}", shell_word(name));
    Ok(())
}

async fn edit(client: &Client, paths: &Paths, name: &str, s: &ProfileSettings) -> Result<()> {
    let current = get_profile(paths, name)?;
    if s.is_empty() {
        return Err(format!(
            "Nothing to change. See 'mcli profile edit --help', e.g.\n  mcli profile edit {} --memory 6G",
            shell_word(name)
        )
        .into());
    }
    let mut prof = current.clone();
    apply_settings(paths, name, &mut prof, s)?;
    if let Some(version) = plan_version(client, paths, Some(&current), s).await? {
        prof.version = version;
    }
    let mut profiles = load_profiles_checked(paths)?;
    if !profiles.contains_key(name) {
        return Err(missing_profile(&profiles, name).into());
    }
    folder_notes(paths, name, &prof, false)?;
    profiles.insert(name.to_string(), prof);
    save_profiles(paths, &profiles)?;
    println!("[+] Saved profile '{name}'.\n");
    show(paths, name)
}

// ---------- copy / rename / remove ----------

fn check_new_name(paths: &Paths, new_name: &str, renaming: Option<&str>) -> Result<()> {
    data::validate_profile_name(new_name)?;
    let profiles = load_profiles_checked(paths)?;
    if let Some(other) = profiles
        .keys()
        .find(|k| k.eq_ignore_ascii_case(new_name) && Some(k.as_str()) != renaming)
    {
        return Err(format!("Profile '{other}' already exists.").into());
    }
    Ok(())
}

fn copy(paths: &Paths, name: &str, new_name: Option<&str>) -> Result<()> {
    let source = get_profile(paths, name)?;
    let profiles = load_profiles_checked(paths)?;
    let new_name = match new_name {
        Some(n) => n.to_string(),
        None => (1..)
            .map(|n| {
                if n == 1 {
                    format!("{name} (copy)")
                } else {
                    format!("{name} (copy {n})")
                }
            })
            .find(|n| !profiles.keys().any(|k| k.eq_ignore_ascii_case(n)))
            .expect("an unused name"),
    };
    check_new_name(paths, &new_name, None)?;
    // A copy keeps the wrapper and group, but starts without play time.
    let mut copy = Profile {
        play_secs: 0,
        last_played: 0,
        ..source
    };
    let managed = Path::new(&copy.game_dir) == managed_dir(paths, name);
    if managed {
        copy.game_dir = managed_dir(paths, &new_name).to_string_lossy().into_owned();
    }
    let mut profiles = load_profiles_checked(paths)?;
    profiles.insert(new_name.clone(), copy.clone());
    save_profiles(paths, &profiles)?;
    println!("[+] Copied '{name}' to '{new_name}'.");
    if managed {
        println!("    It has its own game folder: {}", copy.game_dir);
    } else {
        println!("    It uses the same game folder: {}", copy.game_dir);
    }
    Ok(())
}

fn rename(paths: &Paths, name: &str, new_name: &str) -> Result<()> {
    get_profile(paths, name)?;
    check_new_name(paths, new_name, Some(name))?;
    rename_profile(paths, name, new_name)
}

fn remove(paths: &Paths, name: &str, purge: bool) -> Result<()> {
    let prof = get_profile(paths, name)?;
    remove_profile(paths, name, purge)?;
    println!("[+] Removed profile '{name}'.");
    let dir = Path::new(&prof.game_dir);
    if !purge && dir.exists() {
        println!("    Its game folder was kept: {}", dir.display());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_window_sizes() {
        assert_eq!(window_size("auto", "width").unwrap(), "auto");
        assert_eq!(window_size("", "width").unwrap(), "auto");
        assert_eq!(window_size("1280", "width").unwrap(), "1280");
        assert!(window_size("12", "width").is_err());
        assert!(window_size("wide", "width").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn checks_wrappers_and_java() {
        assert_eq!(checked_wrapper("  ").unwrap(), "");
        assert_eq!(checked_wrapper("sh -c 'x'").unwrap(), "sh -c 'x'");
        assert!(
            checked_wrapper("no-such-wrapper -f")
                .unwrap_err()
                .to_string()
                .contains("not found")
        );
        assert!(checked_wrapper("sh 'oops").is_err());
        assert_eq!(java_setting("bundled").unwrap(), "bundled");
        assert_eq!(java_setting("").unwrap(), "bundled");
        assert_eq!(java_setting("sh").unwrap(), "sh");
        assert!(java_setting("/no/such/java").is_err());
    }

    #[test]
    fn applies_settings() {
        let paths = Paths::with_base(std::env::temp_dir().join("mcli-apply"));
        let mut prof = Profile::new(&paths, "P", Some("1.21.1"));
        let s = ProfileSettings {
            memory: Some("6G".into()),
            width: Some("1280".into()),
            height: Some("720".into()),
            game_dir: Some("/games/p".into()),
            ..Default::default()
        };
        apply_settings(&paths, "P", &mut prof, &s).unwrap();
        assert!(
            prof.jvm_args
                .starts_with("-Xmx6G -XX:+UnlockExperimentalVMOptions")
        );
        assert_eq!((prof.width.as_str(), prof.height.as_str()), ("1280", "720"));
        assert_eq!(prof.game_dir, "/games/p");

        let s = ProfileSettings {
            jvm_args: Some("-Xmx2G  -XX:+UseZGC".into()),
            memory: Some("3G".into()),
            game_dir: Some("default".into()),
            fullscreen: true,
            ..Default::default()
        };
        apply_settings(&paths, "P", &mut prof, &s).unwrap();
        assert_eq!(prof.jvm_args, "-Xmx3G -XX:+UseZGC");
        assert_eq!(PathBuf::from(&prof.game_dir), managed_dir(&paths, "P"));
        assert!(prof.fullscreen);
        assert!(ProfileSettings::default().is_empty());
    }

    #[test]
    fn summarizes_versions() {
        let paths = Paths::with_base(std::env::temp_dir().join("mcli-summary"));
        assert_eq!(version_summary(&paths, "1.21.1"), "1.21.1");
        assert_eq!(
            version_summary(&paths, "fabric-loader-0.16.9-1.21.1"),
            "1.21.1 + Fabric 0.16.9"
        );
        assert_eq!(
            version_summary(&paths, "1.20.1-forge-47.3.0"),
            "1.20.1 + Forge 47.3.0"
        );
    }
}
