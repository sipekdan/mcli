//! Persistent launch profiles and the `mcli profile` subcommands.

use crate::core::config::{DEFAULT_JVM_ARGS, Paths, Result};
use crate::core::report::say;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Profile {
    pub version: String,
    pub game_dir: String,
    pub width: String,
    pub height: String,
    pub fullscreen: bool,
    pub java_bin: String,
    pub jvm_args: String,
    pub username: String,
    pub uuid: String,
    /// Shown in `profile list`; empty: not in a group.
    pub group: String,
    /// A command the game is started through, e.g. `gamescope -f --` (the
    /// Java command line is appended). Empty: none.
    pub wrapper: String,
    /// Total time the game ran, in seconds.
    pub play_secs: u64,
    /// Unix time of the last launch; 0 = never.
    pub last_played: u64,
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            version: "1.20.4".to_string(),
            game_dir: String::new(),
            width: "auto".to_string(),
            height: "auto".to_string(),
            fullscreen: false,
            java_bin: "bundled".to_string(),
            jvm_args: DEFAULT_JVM_ARGS.to_string(),
            username: "Player".to_string(),
            uuid: "0".to_string(),
            group: String::new(),
            wrapper: String::new(),
            play_secs: 0,
            last_played: 0,
        }
    }
}

impl Profile {
    pub fn new(paths: &Paths, name: &str, version: Option<&str>) -> Self {
        Self {
            version: version.unwrap_or(name).to_string(),
            game_dir: paths.profiles.join(name).to_string_lossy().to_string(),
            ..Default::default()
        }
    }
}

/// Move profiles saved by mcli < 1.1 out of `launcher_profiles.json`, a name
/// that mod-loader installers expect to belong to the official launcher.
pub fn migrate_legacy_profiles(paths: &Paths) -> Result<()> {
    let legacy = &paths.legacy_profiles_file;
    if paths.profiles_file.exists() || !legacy.exists() {
        return Ok(());
    }
    let content = fs::read_to_string(legacy)?;
    let value: Value = serde_json::from_str(&content)?;
    // An official-launcher file has `profiles: { id: { lastVersionId, ... } }`;
    // mcli's own entries always carry a `version` field.
    let official = value
        .get("profiles")
        .and_then(Value::as_object)
        .is_some_and(|p| p.values().all(|v| v.get("version").is_none()));
    if official {
        return Ok(());
    }
    fs::write(&paths.profiles_file, &content)?;
    fs::remove_file(legacy)?;
    Ok(())
}

/// Everything in `profiles.json`: the profiles, plus the sections
/// `crate::data` owns (settings, offline accounts, the active account),
/// which are kept as they are when only profiles change.
#[derive(Serialize, Deserialize, Default)]
pub struct ProfilesFile {
    #[serde(default)]
    pub profiles: BTreeMap<String, Profile>,
    #[serde(flatten)]
    pub sections: Map<String, Value>,
}

/// Read `profiles.json`. A missing file is empty; a damaged one is an error,
/// so it is never replaced by an (almost) empty one. Older versions of mcli
/// stored only the profiles, keyed by name; that format still loads.
pub fn read_profiles_file(paths: &Paths) -> Result<ProfilesFile> {
    if let Err(error) = migrate_legacy_profiles(paths) {
        say!("[!] Could not migrate old profile file: {error}");
    }
    let content = match fs::read_to_string(&paths.profiles_file) {
        Ok(content) => content,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(ProfilesFile::default()),
        Err(e) => {
            return Err(format!("Cannot read {}: {e}", paths.profiles_file.display()).into());
        }
    };
    let damaged = |e: serde_json::Error| {
        format!(
            "{} is damaged ({e}). Fix or move that file; profiles, accounts and settings are \
             not changed until then.",
            paths.profiles_file.display()
        )
    };
    let value: Value = serde_json::from_str(&content).map_err(damaged)?;
    // The old format's entries are profiles (with a `version`); a profile
    // named "profiles" is one of them, not the new `profiles` section.
    let new_format = value
        .get("profiles")
        .and_then(Value::as_object)
        .is_some_and(|p| p.get("version").is_none_or(|v| !v.is_string()));
    let mut file = if new_format || value.as_object().is_some_and(Map::is_empty) {
        serde_json::from_value::<ProfilesFile>(value).map_err(damaged)?
    } else {
        ProfilesFile {
            profiles: serde_json::from_value(value).map_err(damaged)?,
            sections: Map::new(),
        }
    };
    for (name, prof) in file.profiles.iter_mut() {
        if prof.game_dir.is_empty() {
            prof.game_dir = paths.profiles.join(name).to_string_lossy().to_string();
        }
    }
    Ok(file)
}

pub fn write_profiles_file(paths: &Paths, file: &ProfilesFile) -> Result<()> {
    let text = serde_json::to_string_pretty(file)?;
    crate::core::files::write_atomic(&paths.profiles_file, text.as_bytes(), false)?;
    Ok(())
}

/// The saved profiles for display. A damaged file shows as an empty list (so
/// a version can still be launched); see [`load_profiles_checked`] for
/// anything that saves.
pub fn load_profiles(paths: &Paths) -> HashMap<String, Profile> {
    load_profiles_checked(paths).unwrap_or_default()
}

/// The saved profiles, or an error when `profiles.json` exists but cannot be
/// read. Every change goes through this, so a damaged file is never
/// replaced.
pub fn load_profiles_checked(paths: &Paths) -> Result<HashMap<String, Profile>> {
    Ok(read_profiles_file(paths)?.profiles.into_iter().collect())
}

/// Save the profiles; the file's other sections are re-read and kept.
pub fn save_profiles(paths: &Paths, profiles: &HashMap<String, Profile>) -> Result<()> {
    let mut file = read_profiles_file(paths)?;
    file.profiles = profiles
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    write_profiles_file(paths, &file)
}

/// Re-read one profile, change it and save. `false`: it no longer exists.
pub fn update_profile(
    paths: &Paths,
    name: &str,
    change: impl FnOnce(&mut Profile),
) -> Result<bool> {
    let mut file = read_profiles_file(paths)?;
    let Some(prof) = file.profiles.get_mut(name) else {
        return Ok(false);
    };
    change(prof);
    write_profiles_file(paths, &file)?;
    Ok(true)
}

/// Whether two existing paths are the same folder on disk.
fn same_dir(a: &Path, b: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        match (fs::metadata(a), fs::metadata(b)) {
            (Ok(a), Ok(b)) => (a.dev(), a.ino()) == (b.dev(), b.ino()),
            _ => false,
        }
    }
    #[cfg(not(unix))]
    {
        // Windows resolves both to the folder's name as stored on disk.
        matches!((fs::canonicalize(a), fs::canonicalize(b)), (Ok(a), Ok(b)) if a == b)
    }
}

/// When a renamed profile uses its managed directory (`<root>/<old>`), move
/// that directory to `<root>/<new>` and point the profile at it. Custom game
/// directories are left alone. Returns `(from, to)` if files were moved.
fn move_managed_dir(
    root: &Path,
    old: &str,
    new: &str,
    prof: &mut Profile,
    others: &HashMap<String, Profile>,
) -> Result<Option<(PathBuf, PathBuf)>> {
    let old_dir = root.join(old);
    if Path::new(&prof.game_dir) != old_dir {
        return Ok(None);
    }
    let new_dir = root.join(new);
    for (other, p) in others {
        let dir = Path::new(&p.game_dir);
        if dir == old_dir {
            return Err(format!(
                "Profile '{other}' also uses {}; not moving it",
                old_dir.display()
            )
            .into());
        }
        if dir == new_dir {
            return Err(format!("Profile '{other}' already uses {}", new_dir.display()).into());
        }
    }
    // A rename that changes only letter case finds "its own" new folder on
    // case-insensitive file systems (Windows, macOS); renaming it is fine.
    if new_dir.exists() && !same_dir(&old_dir, &new_dir) {
        return Err(format!(
            "{} already exists. Move or remove it first.",
            new_dir.display()
        )
        .into());
    }
    prof.game_dir = new_dir.to_string_lossy().to_string();
    if !old_dir.exists() {
        // Never launched: nothing on disk to move.
        return Ok(None);
    }
    fs::rename(&old_dir, &new_dir)?;
    Ok(Some((old_dir, new_dir)))
}

/// The game directory a profile gets when none is chosen.
pub fn managed_dir(paths: &Paths, name: &str) -> PathBuf {
    paths.profiles.join(name)
}

/// Rename a profile (`mcli profile rename`): its managed game directory
/// moves along; a custom one stays where it is.
pub fn rename_profile(paths: &Paths, name: &str, new_name: &str) -> Result<()> {
    crate::core::config::validate_id(new_name)?;
    let mut profiles = load_profiles_checked(paths)?;
    if profiles.contains_key(new_name) {
        return Err(format!("Profile '{new_name}' already exists").into());
    }
    let Some(mut prof) = profiles.remove(name) else {
        return Err(format!("Profile '{name}' does not exist").into());
    };
    let moved = move_managed_dir(&paths.profiles, name, new_name, &mut prof, &profiles)?;
    profiles.insert(new_name.to_string(), prof);
    if let Err(error) = save_profiles(paths, &profiles) {
        // Keep files and configuration in agreement.
        if let Some((from, to)) = &moved {
            let _ = fs::rename(to, from);
        }
        return Err(error);
    }
    say!("[+] Renamed profile '{}' -> '{}'.", name, new_name);
    if let Some((_, to)) = moved {
        say!("[+] Moved game directory to {}", to.display());
    }
    Ok(())
}

/// Remove a profile (`mcli profile remove [--purge]`). Purging deletes its
/// game directory, but only inside the managed profiles folder and never a
/// directory another profile still uses.
pub fn remove_profile(paths: &Paths, name: &str, purge: bool) -> Result<()> {
    let mut profiles = load_profiles_checked(paths)?;
    // Validate before changing configuration or deleting any files.
    if purge && let Some(prof) = profiles.get(name) {
        let gdir = PathBuf::from(&prof.game_dir);
        if gdir.exists() {
            let root = fs::canonicalize(&paths.profiles)?;
            let target = fs::canonicalize(&gdir)?;
            if target == root || !target.starts_with(&root) {
                return Err(
                    "Refusing to delete a game folder outside the managed profiles \
                                folder. Remove the profile without deleting files and manage \
                                that folder yourself."
                        .into(),
                );
            }
            for (other, profile) in &profiles {
                if other != name
                    && let Ok(other_dir) = fs::canonicalize(&profile.game_dir)
                    && other_dir.starts_with(&target)
                {
                    return Err(format!(
                        "Cannot delete the game folder: profile '{other}' uses it too"
                    )
                    .into());
                }
            }
        }
    }
    let Some(prof) = profiles.remove(name) else {
        return Err(format!("Profile '{name}' does not exist").into());
    };
    save_profiles(paths, &profiles)?;
    if purge {
        let gdir = PathBuf::from(&prof.game_dir);
        if gdir.exists() && gdir != paths.base {
            fs::remove_dir_all(&gdir)?;
            say!("[+] Deleted game directory: {}", gdir.display());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::fs;
    use std::path::PathBuf;

    fn temp_root(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("mcli-rename-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        root
    }

    fn managed(root: &std::path::Path, name: &str) -> Profile {
        Profile {
            game_dir: root.join(name).to_string_lossy().to_string(),
            ..Default::default()
        }
    }

    #[test]
    fn moves_managed_directory() {
        let root = temp_root("move");
        fs::create_dir_all(root.join("Old/mods")).unwrap();
        let mut prof = managed(&root, "Old");
        let moved = move_managed_dir(&root, "Old", "New", &mut prof, &HashMap::new()).unwrap();
        assert_eq!(moved, Some((root.join("Old"), root.join("New"))));
        assert!(root.join("New/mods").is_dir() && !root.join("Old").exists());
        assert_eq!(PathBuf::from(&prof.game_dir), root.join("New"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn updates_path_of_never_launched_profile() {
        let root = temp_root("unlaunched");
        let mut prof = managed(&root, "Old");
        assert_eq!(
            move_managed_dir(&root, "Old", "New", &mut prof, &HashMap::new()).unwrap(),
            None
        );
        assert_eq!(PathBuf::from(&prof.game_dir), root.join("New"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn leaves_custom_directory_alone() {
        let root = temp_root("custom");
        let mut prof = Profile {
            game_dir: "/somewhere/else".into(),
            ..Default::default()
        };
        assert_eq!(
            move_managed_dir(&root, "Old", "New", &mut prof, &HashMap::new()).unwrap(),
            None
        );
        assert_eq!(prof.game_dir, "/somewhere/else");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn refuses_existing_target_or_shared_directory() {
        let root = temp_root("refuse");
        fs::create_dir_all(root.join("Old")).unwrap();
        fs::create_dir_all(root.join("New")).unwrap();
        let mut prof = managed(&root, "Old");
        assert!(move_managed_dir(&root, "Old", "New", &mut prof, &HashMap::new()).is_err());
        assert_eq!(PathBuf::from(&prof.game_dir), root.join("Old"));

        fs::remove_dir(root.join("New")).unwrap();
        let others = HashMap::from([("Twin".to_string(), managed(&root, "Old"))]);
        assert!(move_managed_dir(&root, "Old", "New", &mut prof, &others).is_err());
        assert!(root.join("Old").is_dir() && !root.join("New").exists());
        fs::remove_dir_all(root).unwrap();
    }

    fn temp_paths(tag: &str) -> Paths {
        let base = temp_root(&format!("paths-{tag}"));
        Paths::with_base(base)
    }

    #[test]
    fn a_damaged_profile_file_is_never_overwritten() {
        let paths = temp_paths("damaged");
        fs::create_dir_all(&paths.base).unwrap();
        fs::write(&paths.profiles_file, r#"{"A": {"width": 854}}"#).unwrap();
        assert!(load_profiles(&paths).is_empty());
        let error = load_profiles_checked(&paths).unwrap_err().to_string();
        assert!(error.contains("damaged"), "{error}");
        assert!(rename_profile(&paths, "A", "B").is_err());
        assert!(remove_profile(&paths, "A", false).is_err());
        assert_eq!(
            fs::read_to_string(&paths.profiles_file).unwrap(),
            r#"{"A": {"width": 854}}"#
        );
        fs::remove_dir_all(&paths.base).unwrap();
    }

    fn add(paths: &Paths, name: &str, dir: Option<&std::path::Path>) {
        let mut profiles = load_profiles(paths);
        let mut prof = Profile::new(paths, name, Some("1.21.1"));
        if let Some(dir) = dir {
            prof.game_dir = dir.to_string_lossy().into();
        }
        profiles.insert(name.into(), prof);
        save_profiles(paths, &profiles).unwrap();
    }

    #[test]
    fn rename_moves_managed_folder_and_updates_config() {
        let paths = temp_paths("rename");
        add(&paths, "Old", None);
        fs::create_dir_all(paths.profiles.join("Old/saves")).unwrap();
        rename_profile(&paths, "Old", "New").unwrap();
        let profiles = load_profiles(&paths);
        assert!(profiles.contains_key("New") && !profiles.contains_key("Old"));
        assert_eq!(
            PathBuf::from(&profiles["New"].game_dir),
            paths.profiles.join("New")
        );
        assert!(paths.profiles.join("New/saves").is_dir());
        assert!(rename_profile(&paths, "New", "../evil").is_err());
        assert!(rename_profile(&paths, "Missing", "X").is_err());
        fs::remove_dir_all(&paths.base).unwrap();
    }

    #[test]
    fn purge_only_deletes_managed_unshared_folders() {
        let paths = temp_paths("purge");
        let outside = paths.base.join("outside");
        fs::create_dir_all(&outside).unwrap();
        add(&paths, "Custom", Some(&outside));
        assert!(remove_profile(&paths, "Custom", true).is_err());
        assert!(outside.is_dir() && load_profiles(&paths).contains_key("Custom"));
        remove_profile(&paths, "Custom", false).unwrap();
        assert!(outside.is_dir() && !load_profiles(&paths).contains_key("Custom"));

        add(&paths, "A", None);
        add(&paths, "B", Some(&paths.profiles.join("A")));
        fs::create_dir_all(paths.profiles.join("A/saves")).unwrap();
        assert!(
            remove_profile(&paths, "A", true).is_err(),
            "B still uses A's folder"
        );
        remove_profile(&paths, "B", false).unwrap();
        remove_profile(&paths, "A", true).unwrap();
        assert!(!paths.profiles.join("A").exists());
        fs::remove_dir_all(&paths.base).unwrap();
    }

    #[test]
    fn reads_the_old_format_and_keeps_other_sections() {
        let paths = temp_paths("format");
        fs::create_dir_all(&paths.base).unwrap();
        // The old format: only profiles, keyed by name (one named "profiles").
        fs::write(
            &paths.profiles_file,
            r#"{"A": {"version": "1.21.1"}, "profiles": {"version": "1.20.1"}}"#,
        )
        .unwrap();
        let profiles = load_profiles(&paths);
        assert_eq!(profiles["profiles"].version, "1.20.1");
        assert_eq!(profiles["A"].group, "");

        let mut file = read_profiles_file(&paths).unwrap();
        file.sections.insert(
            "settings".into(),
            serde_json::json!({"default_memory_mb": 6144}),
        );
        write_profiles_file(&paths, &file).unwrap();
        assert!(update_profile(&paths, "A", |p| p.play_secs += 30).unwrap());
        assert!(!update_profile(&paths, "Gone", |p| p.play_secs += 30).unwrap());

        let saved: Value =
            serde_json::from_str(&fs::read_to_string(&paths.profiles_file).unwrap()).unwrap();
        assert_eq!(saved["settings"]["default_memory_mb"], 6144);
        assert_eq!(saved["profiles"]["A"]["play_secs"], 30);
        assert_eq!(load_profiles(&paths).len(), 2);
        fs::remove_dir_all(&paths.base).unwrap();
    }
}
