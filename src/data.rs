//! Launcher data that is not a profile or a Microsoft account: offline
//! accounts, the account to play as, and defaults for new profiles.
//!
//! It is stored next to the profiles, as top-level sections of
//! `profiles.json`. Every change re-reads the file first, so profile changes
//! made in between are kept. A damaged file is never overwritten.

use crate::core::auth::AuthStore;
use crate::core::config::{DEFAULT_JVM_ARGS, Paths, Result};
use crate::core::launcher::{Identity, offline_uuid};
use crate::core::profile::{read_profiles_file, write_profiles_file};
use crate::core::report::say;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Max memory for new profiles.
    pub default_memory_mb: u32,
    /// Java for new profiles; empty means the bundled (auto-downloaded) one.
    pub default_java_path: String,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            default_memory_mb: 4096,
            default_java_path: String::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfflineAccount {
    pub username: String,
    /// Empty: the UUID vanilla derives from the name (`OfflinePlayer:<name>`).
    #[serde(default)]
    pub uuid: String,
}

impl OfflineAccount {
    pub fn effective_uuid(&self) -> String {
        if self.uuid.is_empty() {
            offline_uuid(&self.username)
        } else {
            self.uuid.clone()
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "name", rename_all = "lowercase")]
pub enum AccountRef {
    Microsoft(String),
    Offline(String),
}

impl AccountRef {
    pub fn name(&self) -> &str {
        match self {
            AccountRef::Microsoft(n) | AccountRef::Offline(n) => n,
        }
    }

    pub fn kind(&self) -> &'static str {
        match self {
            AccountRef::Microsoft(_) => "Microsoft",
            AccountRef::Offline(_) => "offline",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LauncherData {
    pub settings: Settings,
    pub offline_accounts: Vec<OfflineAccount>,
    /// The account to play as. `None` follows the active Microsoft account.
    pub active: Option<AccountRef>,
}

/// The `profiles.json` sections this module owns.
const SECTIONS: [&str; 3] = ["settings", "offline_accounts", "active"];

impl LauncherData {
    /// The saved data; a missing file gives the defaults. A damaged file is
    /// an error, so it is never replaced.
    pub fn load_checked(paths: &Paths) -> Result<Self> {
        let file = read_profiles_file(paths)?;
        let sections = SECTIONS
            .iter()
            .filter_map(|k| file.sections.get(*k).map(|v| (k.to_string(), v.clone())))
            .collect();
        serde_json::from_value(Value::Object(sections)).map_err(|e| {
            format!(
                "{} has damaged account or settings data ({e}). Fix or move that file; \
                 nothing is changed until then.",
                paths.profiles_file.display()
            )
            .into()
        })
    }

    /// For display: a damaged file is reported and treated as empty.
    pub fn load(paths: &Paths) -> Self {
        Self::load_checked(paths).unwrap_or_else(|e| {
            eprintln!("[!] {e}");
            Self::default()
        })
    }

    /// Re-read the file, apply `change`, and save.
    pub fn update<T>(paths: &Paths, change: impl FnOnce(&mut Self) -> T) -> Result<T> {
        let mut data = Self::load_checked(paths)?;
        let out = change(&mut data);
        let mut file = read_profiles_file(paths)?;
        let Value::Object(sections) = serde_json::to_value(&data)? else {
            unreachable!("LauncherData serializes to an object");
        };
        file.sections.extend(sections);
        write_profiles_file(paths, &file)?;
        Ok(out)
    }

    pub fn find_offline(&self, name: &str) -> Option<&OfflineAccount> {
        self.offline_accounts.iter().find(|a| a.username == name)
    }

    /// Add an offline account; returns the error to show if it is invalid.
    pub fn add_offline(&mut self, username: &str, uuid: &str) -> std::result::Result<(), String> {
        let username = username.trim();
        validate_offline_name(username)?;
        let uuid = normalize_uuid(uuid)?;
        if self
            .offline_accounts
            .iter()
            .any(|a| a.username.eq_ignore_ascii_case(username))
        {
            return Err(format!(
                "An offline account named \"{username}\" already exists."
            ));
        }
        self.offline_accounts.push(OfflineAccount {
            username: username.to_string(),
            uuid,
        });
        Ok(())
    }

    pub fn remove_offline(&mut self, username: &str) {
        self.offline_accounts.retain(|a| a.username != username);
        if self.active == Some(AccountRef::Offline(username.to_string())) {
            self.active = None;
        }
    }
}

// ---------- moving away from mcui.json ----------

/// The former mcui launcher kept accounts, settings and per-profile extras
/// in `mcui.json` (and profile pictures in `mcui/`). Move what mcli uses into
/// `profiles.json`, then delete both. Data already in `profiles.json` wins.
/// mcui-only data (pictures, tile colors, folded groups) is dropped. A
/// damaged `mcui.json` is reported and left alone.
pub fn migrate_mcui(paths: &Paths) -> Result<()> {
    let text = match fs::read_to_string(&paths.legacy_mcui_file) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    let old: Value = serde_json::from_str(&text).map_err(|e| {
        format!(
            "{} is damaged ({e}); its accounts and settings were not moved into {}. \
             Fix or delete it.",
            paths.legacy_mcui_file.display(),
            paths.profiles_file.display()
        )
    })?;

    let mut file = read_profiles_file(paths)?;
    for key in SECTIONS {
        if let Some(value) = old.get(key)
            && !file.sections.contains_key(key)
        {
            file.sections.insert(key.to_string(), value.clone());
        }
    }
    // Only keep the settings mcli has (mcui also had e.g. close_on_launch).
    if let Some(Value::Object(settings)) = file.sections.get_mut("settings") {
        settings.retain(|k, _| k == "default_memory_mb" || k == "default_java_path");
    }
    if let Some(extras) = old.get("profiles").and_then(Value::as_object) {
        for (name, extra) in extras {
            let Some(prof) = file.profiles.get_mut(name) else {
                continue; // left behind by a removed profile
            };
            let text = |k: &str| extra.get(k).and_then(Value::as_str).unwrap_or("").trim();
            let number = |k: &str| extra.get(k).and_then(Value::as_u64).unwrap_or(0);
            if prof.group.is_empty() {
                prof.group = text("group").to_string();
            }
            if prof.wrapper.is_empty() {
                prof.wrapper = text("wrapper").to_string();
            }
            prof.play_secs = prof.play_secs.max(number("play_secs"));
            prof.last_played = prof.last_played.max(number("last_played"));
        }
    }
    // Refuse to save data that would not load back.
    serde_json::from_value::<LauncherData>(Value::Object(
        SECTIONS
            .iter()
            .filter_map(|k| file.sections.get(*k).map(|v| (k.to_string(), v.clone())))
            .collect(),
    ))
    .map_err(|e| {
        format!(
            "{} has accounts or settings mcli cannot read ({e}); it was left as it is.",
            paths.legacy_mcui_file.display()
        )
    })?;
    write_profiles_file(paths, &file)?;
    fs::remove_file(&paths.legacy_mcui_file)?;
    if paths.legacy_mcui_dir.is_dir() {
        fs::remove_dir_all(&paths.legacy_mcui_dir)?;
    }
    say!(
        "[i] Moved accounts, settings and play times from mcui.json into {}; removed mcui.json \
         and the mcui folder.",
        paths.profiles_file.display()
    );
    Ok(())
}

// ---------- accounts ----------

/// One row in the account list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountEntry {
    pub account: AccountRef,
    pub uuid: String,
}

/// Microsoft accounts (sorted), then offline accounts in the order they were
/// added.
pub fn list_accounts(store: &AuthStore, data: &LauncherData) -> Vec<AccountEntry> {
    let mut microsoft: Vec<_> = store.accounts.values().collect();
    microsoft.sort_by_key(|a| a.username.to_lowercase());
    let mut list: Vec<AccountEntry> = microsoft
        .into_iter()
        .map(|a| AccountEntry {
            account: AccountRef::Microsoft(a.username.clone()),
            uuid: a.uuid.clone(),
        })
        .collect();
    list.extend(data.offline_accounts.iter().map(|a| AccountEntry {
        account: AccountRef::Offline(a.username.clone()),
        uuid: a.effective_uuid(),
    }));
    list
}

/// The account a launch uses: the one chosen with `account switch` if it
/// still exists, else the active Microsoft account, else the
/// first account.
pub fn active_account(store: &AuthStore, data: &LauncherData) -> Option<AccountRef> {
    let exists = |a: &AccountRef| match a {
        AccountRef::Microsoft(n) => store.accounts.contains_key(n),
        AccountRef::Offline(n) => data.find_offline(n).is_some(),
    };
    if let Some(chosen) = data.active.as_ref().filter(|a| exists(a)) {
        return Some(chosen.clone());
    }
    if let Some(name) = store
        .active_account
        .as_ref()
        .filter(|n| store.accounts.contains_key(*n))
    {
        return Some(AccountRef::Microsoft(name.clone()));
    }
    list_accounts(store, data)
        .into_iter()
        .next()
        .map(|e| e.account)
}

/// Find a saved account by name: exact first, then ignoring case. A name
/// used by both a Microsoft and an offline account is an error.
pub fn find_account(
    store: &AuthStore,
    data: &LauncherData,
    name: &str,
) -> std::result::Result<AccountRef, String> {
    let entries = list_accounts(store, data);
    let mut matches: Vec<AccountRef> = entries
        .iter()
        .filter(|e| e.account.name() == name)
        .map(|e| e.account.clone())
        .collect();
    if matches.is_empty() {
        matches = entries
            .iter()
            .filter(|e| e.account.name().eq_ignore_ascii_case(name))
            .map(|e| e.account.clone())
            .collect();
    }
    match matches.len() {
        1 => Ok(matches.remove(0)),
        0 => Err(format!(
            "No account named \"{name}\". See 'mcli account list'; add one with \
             'mcli account login' (Microsoft) or 'mcli account add <name>' (offline)."
        )),
        _ => Err(format!(
            "Both a Microsoft and an offline account are named \"{name}\". Remove the offline \
             one with 'mcli account remove {name} --offline'."
        )),
    }
}

/// Who to launch as. `offline` plays without signing in: a Microsoft
/// account keeps its name and UUID but is not authenticated.
pub fn identity(
    account: &AccountRef,
    store: &AuthStore,
    data: &LauncherData,
    offline: bool,
) -> Identity {
    match account {
        AccountRef::Microsoft(name) if offline => Identity::Offline {
            username: name.clone(),
            uuid: store
                .accounts
                .get(name)
                .map(|a| a.uuid.clone())
                .unwrap_or_default(),
        },
        AccountRef::Microsoft(name) => Identity::Microsoft(name.clone()),
        AccountRef::Offline(name) => Identity::Offline {
            username: name.clone(),
            uuid: data
                .find_offline(name)
                .map(|a| a.uuid.clone())
                .unwrap_or_default(),
        },
    }
}

/// Minecraft usernames: 1–16 letters, digits or underscores. Newer game
/// versions reject anything else, and servers in offline mode expect it.
pub fn validate_offline_name(name: &str) -> std::result::Result<(), String> {
    if name.is_empty() {
        return Err("Enter a username.".into());
    }
    if name.chars().count() > 16 {
        return Err("Usernames can be at most 16 characters.".into());
    }
    if !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return Err("Usernames may only contain letters, digits and _.".into());
    }
    Ok(())
}

/// Accept a UUID with or without dashes; empty means "derive from name".
pub fn normalize_uuid(uuid: &str) -> std::result::Result<String, String> {
    let compact: String = uuid.trim().chars().filter(|c| *c != '-').collect();
    if compact.is_empty() {
        return Ok(String::new());
    }
    if compact.len() != 32 || !compact.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err("A UUID has 32 hexadecimal digits (dashes optional).".into());
    }
    Ok(compact.to_ascii_lowercase())
}

// ---------- profile names ----------

/// Longest profile name: it becomes a folder name.
pub const MAX_PROFILE_NAME: usize = 64;

/// A profile name must work as a folder name on every system (the game
/// folder is named after it), so the profile cannot end up pointing
/// somewhere else or breaking on another OS.
pub fn validate_profile_name(name: &str) -> std::result::Result<(), String> {
    if name.is_empty() {
        return Err("Name cannot be empty.".into());
    }
    if name.trim() != name {
        return Err("Names cannot start or end with a space.".into());
    }
    if name.chars().count() > MAX_PROFILE_NAME {
        return Err(format!(
            "Names can be at most {MAX_PROFILE_NAME} characters."
        ));
    }
    if let Some(c) = name
        .chars()
        .find(|c| c.is_control() || "<>:\"/\\|?*".contains(*c))
    {
        let shown = if c.is_control() {
            "line breaks or tabs".to_string()
        } else {
            format!("\"{c}\"")
        };
        return Err(format!(
            "Names cannot contain {shown}. Not allowed: / \\ : * ? \" < > |"
        ));
    }
    if name.starts_with('.') {
        return Err("Names cannot start with a dot.".into());
    }
    if name.ends_with('.') {
        return Err("Names cannot end with a dot.".into());
    }
    if name.starts_with('-') {
        return Err("Names cannot start with \"-\" (it would be read as an option).".into());
    }
    // Device names Windows refuses as file names, also with an extension.
    let stem = name
        .split('.')
        .next()
        .unwrap_or(name)
        .trim_end()
        .to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.as_bytes()[3].is_ascii_digit()
            && stem.as_bytes()[3] != b'0');
    if reserved {
        return Err(format!("\"{name}\" is a reserved name on Windows."));
    }
    crate::core::config::validate_id(name).map_err(|e| e.to_string())
}

// ---------- play time ----------

pub fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// "45 s", "12 min", "3 h 5 min", "120 h".
pub fn format_duration(secs: u64) -> String {
    let minutes = secs / 60;
    match (minutes / 60, minutes % 60) {
        (0, 0) => format!("{secs} s"),
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h} h"),
        (h, _) if h >= 100 => format!("{h} h"),
        (h, m) => format!("{h} h {m} min"),
    }
}

/// When `then` was, relative to `now` (both Unix seconds).
pub fn format_ago(then: u64, now: u64) -> String {
    if then == 0 {
        return "never".into();
    }
    let secs = now.saturating_sub(then);
    let days = secs / 86_400;
    match secs {
        0..60 => "just now".into(),
        60..3600 => format!("{} min ago", secs / 60),
        3600..86_400 => format!("{} h ago", secs / 3600),
        _ if days == 1 => "yesterday".into(),
        _ if days < 31 => format!("{days} days ago"),
        _ if days < 60 => "1 month ago".into(),
        _ if days < 365 => format!("{} months ago", days / 30),
        _ if days < 730 => "1 year ago".into(),
        _ => format!("{} years ago", days / 365),
    }
}

// ---------- memory <-> JVM arguments ----------

/// The stock arguments without their `-Xmx2G`.
pub fn default_extra_jvm_args() -> String {
    split_jvm_args(DEFAULT_JVM_ARGS).1
}

/// Split JVM arguments into the max heap (`-Xmx`, in MB) and the rest.
pub fn split_jvm_args(args: &str) -> (Option<u32>, String) {
    let mut memory = None;
    let mut rest = Vec::new();
    for arg in args.split_whitespace() {
        match arg.strip_prefix("-Xmx").and_then(parse_java_size_mb) {
            Some(mb) => memory = Some(mb),
            None => rest.push(arg),
        }
    }
    (memory, rest.join(" "))
}

/// Inverse of [`split_jvm_args`]. 2 GB with the stock extras gives exactly
/// the stock string, which lets versions with recommended JVM arguments
/// (26.x) use those.
pub fn join_jvm_args(memory_mb: u32, rest: &str) -> String {
    let rest = rest.split_whitespace().collect::<Vec<_>>().join(" ");
    if memory_mb == 2048 && rest == default_extra_jvm_args() {
        return DEFAULT_JVM_ARGS
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
    }
    let xmx = if memory_mb.is_multiple_of(1024) {
        format!("-Xmx{}G", memory_mb / 1024)
    } else {
        format!("-Xmx{memory_mb}M")
    };
    if rest.is_empty() {
        xmx
    } else {
        format!("{xmx} {rest}")
    }
}

/// A Java size (`4G`, `4096M`, `4194304k` or plain bytes) in MB.
fn parse_java_size_mb(size: &str) -> Option<u32> {
    let (num, unit) = match size.char_indices().last()? {
        (i, c) if c.is_ascii_alphabetic() => (&size[..i], c.to_ascii_lowercase()),
        _ => (size, 'b'),
    };
    let n: u64 = num.parse().ok()?;
    let mb = match unit {
        'g' => n * 1024,
        'm' => n,
        'k' => n / 1024,
        'b' => n / (1024 * 1024),
        _ => return None,
    };
    u32::try_from(mb).ok().filter(|mb| *mb > 0)
}

/// A memory size typed on the command line: `4G`, `4096M`, `4.5G`, or a
/// plain number of MB.
pub fn parse_memory(text: &str) -> std::result::Result<u32, String> {
    let t = text.trim().to_ascii_lowercase();
    let t = t.strip_suffix('b').unwrap_or(&t);
    let (num, factor) = if let Some(n) = t.strip_suffix('g') {
        (n, 1024.0)
    } else if let Some(n) = t.strip_suffix('m') {
        (n, 1.0)
    } else {
        (t, 1.0)
    };
    let mb = num
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|n| n.is_finite() && *n > 0.0)
        .map(|n| (n * factor).round() as u64)
        .ok_or_else(|| format!("\"{text}\" is not a memory size. Examples: 4G, 6144M"))?;
    if !(512..=65536).contains(&mb) {
        return Err(format!("Memory must be between 512M and 64G (got {text})."));
    }
    Ok(mb as u32)
}

/// "4 GB", "3000 MB".
pub fn format_memory(mb: u32) -> String {
    if mb.is_multiple_of(1024) {
        format!("{} GB", mb / 1024)
    } else {
        format!("{mb} MB")
    }
}

/// Whether `program` can be started: a path to a file, or a bare command
/// found on `PATH`.
pub fn program_exists(program: &str) -> bool {
    let path = std::path::Path::new(program);
    if path.is_absolute() || path.components().count() > 1 {
        return path.is_file();
    }
    let Some(dirs) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&dirs).any(|dir| {
        dir.join(program).is_file()
            || (cfg!(windows) && dir.join(format!("{program}.exe")).is_file())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::auth::AuthData;
    use crate::core::profile::{Profile, load_profiles, save_profiles};

    fn temp_paths(tag: &str) -> Paths {
        let base = std::env::temp_dir().join(format!("mcli-data-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        Paths::with_base(base)
    }

    fn ms(name: &str) -> AuthData {
        AuthData {
            username: name.into(),
            uuid: format!("{name}-id"),
            access_token: String::new(),
            refresh_token: String::new(),
            expires_at: 0,
        }
    }

    #[test]
    fn moves_mcui_data_into_profiles_json() {
        let paths = temp_paths("migrate");
        let mut profiles = std::collections::HashMap::new();
        profiles.insert(
            "Pack".to_string(),
            Profile::new(&paths, "Pack", Some("1.21.1")),
        );
        save_profiles(&paths, &profiles).unwrap();
        fs::write(
            &paths.legacy_mcui_file,
            r#"{
              "settings": {"default_memory_mb": 6144, "default_java_path": "", "close_on_launch": true},
              "offline_accounts": [{"username": "Alex", "uuid": ""}],
              "active": {"kind": "offline", "name": "Alex"},
              "imported_template_data": true,
              "profiles": {"Pack": {"group": "Mods", "icon": "file:x.png", "play_secs": 60,
                                    "last_played": 5, "color": 120, "wrapper": "gamemoderun"},
                           "Removed": {"play_secs": 9}},
              "collapsed_groups": ["Mods"]
            }"#,
        )
        .unwrap();
        fs::create_dir_all(paths.legacy_mcui_dir.join("icons")).unwrap();

        migrate_mcui(&paths).unwrap();
        assert!(!paths.legacy_mcui_file.exists() && !paths.legacy_mcui_dir.exists());
        let data = LauncherData::load_checked(&paths).unwrap();
        assert_eq!(data.settings.default_memory_mb, 6144);
        assert_eq!(data.active, Some(AccountRef::Offline("Alex".into())));
        assert_eq!(data.offline_accounts.len(), 1);
        let pack = &load_profiles(&paths)["Pack"];
        assert_eq!(
            (pack.group.as_str(), pack.wrapper.as_str()),
            ("Mods", "gamemoderun")
        );
        assert_eq!((pack.play_secs, pack.last_played), (60, 5));

        let saved: Value =
            serde_json::from_str(&fs::read_to_string(&paths.profiles_file).unwrap()).unwrap();
        let keys: Vec<&String> = saved.as_object().unwrap().keys().collect();
        assert_eq!(keys.len(), 4, "{keys:?}");
        assert!(saved["settings"].get("close_on_launch").is_none());
        assert!(saved["profiles"].get("Removed").is_none());
        assert!(saved["profiles"]["Pack"].get("icon").is_none());

        // Nothing left to move: a second run changes nothing.
        migrate_mcui(&paths).unwrap();
        fs::remove_dir_all(&paths.base).unwrap();
    }

    #[test]
    fn leaves_a_damaged_mcui_file_alone() {
        let paths = temp_paths("mcui-damaged");
        fs::write(&paths.legacy_mcui_file, "{not json").unwrap();
        assert!(migrate_mcui(&paths).is_err());
        assert_eq!(
            fs::read_to_string(&paths.legacy_mcui_file).unwrap(),
            "{not json"
        );
        assert!(!paths.profiles_file.exists());
        fs::remove_dir_all(&paths.base).unwrap();
    }

    #[test]
    fn account_changes_keep_profiles() {
        let paths = temp_paths("sections");
        let mut profiles = std::collections::HashMap::new();
        profiles.insert("A".to_string(), Profile::new(&paths, "A", Some("1.21.1")));
        save_profiles(&paths, &profiles).unwrap();
        LauncherData::update(&paths, |d| d.add_offline("Steve", "").unwrap()).unwrap();
        assert!(load_profiles(&paths).contains_key("A"));
        save_profiles(&paths, &std::collections::HashMap::new()).unwrap();
        assert_eq!(LauncherData::load(&paths).offline_accounts.len(), 1);
        fs::remove_dir_all(&paths.base).unwrap();
    }

    #[test]
    fn never_overwrites_a_damaged_file() {
        let paths = temp_paths("damaged");
        fs::write(&paths.profiles_file, "{not json").unwrap();
        assert!(LauncherData::update(&paths, |d| d.active = None).is_err());
        assert_eq!(
            fs::read_to_string(&paths.profiles_file).unwrap(),
            "{not json"
        );
        assert!(LauncherData::load(&paths).offline_accounts.is_empty());
        fs::remove_dir_all(&paths.base).unwrap();
    }

    #[test]
    fn picks_and_finds_accounts() {
        let mut store = AuthStore::default();
        let mut data = LauncherData::default();
        assert_eq!(active_account(&store, &data), None);
        data.add_offline("Offline1", "").unwrap();
        assert!(data.add_offline("offline1", "").is_err());
        assert_eq!(
            active_account(&store, &data),
            Some(AccountRef::Offline("Offline1".into()))
        );
        store.accounts.insert("Zed".into(), ms("Zed"));
        store.active_account = Some("Zed".into());
        assert_eq!(
            active_account(&store, &data),
            Some(AccountRef::Microsoft("Zed".into()))
        );
        data.active = Some(AccountRef::Offline("Offline1".into()));
        assert_eq!(
            active_account(&store, &data),
            Some(AccountRef::Offline("Offline1".into()))
        );
        data.active = Some(AccountRef::Microsoft("Gone".into()));
        assert_eq!(
            active_account(&store, &data),
            Some(AccountRef::Microsoft("Zed".into()))
        );

        assert_eq!(
            find_account(&store, &data, "zed"),
            Ok(AccountRef::Microsoft("Zed".into()))
        );
        assert!(find_account(&store, &data, "nobody").is_err());
        data.offline_accounts.push(OfflineAccount {
            username: "Zed".into(),
            uuid: String::new(),
        });
        assert!(
            find_account(&store, &data, "Zed")
                .unwrap_err()
                .contains("Both")
        );

        // Offline play as a Microsoft account keeps its UUID.
        assert_eq!(
            identity(&AccountRef::Microsoft("Zed".into()), &store, &data, true),
            Identity::Offline {
                username: "Zed".into(),
                uuid: "Zed-id".into()
            }
        );
        assert_eq!(
            identity(&AccountRef::Microsoft("Zed".into()), &store, &data, false),
            Identity::Microsoft("Zed".into())
        );
    }

    #[test]
    fn validates_names_and_uuids() {
        assert!(validate_offline_name("Steve_1").is_ok());
        assert!(validate_offline_name("has space").is_err());
        assert!(validate_offline_name("seventeen_chars__").is_err());
        for good in [
            "Survival",
            "My Pack 1.20.1",
            "Créatif",
            "Mods (copy 2)",
            "a-b",
        ] {
            assert_eq!(validate_profile_name(good), Ok(()), "{good}");
        }
        for bad in [
            "", " lead", "a/b", "..", ".hidden", "end.", "-rf", "con", "COM1", "what?",
        ] {
            assert!(validate_profile_name(bad).is_err(), "{bad:?}");
        }
        assert_eq!(
            normalize_uuid("B50AD385-829D-3141-A216-7E7D7539BA7F").unwrap(),
            "b50ad385829d3141a2167e7d7539ba7f"
        );
        assert!(normalize_uuid("1234").is_err());
    }

    #[test]
    fn converts_memory_sizes() {
        assert_eq!(parse_memory("4G"), Ok(4096));
        assert_eq!(parse_memory("4gb"), Ok(4096));
        assert_eq!(parse_memory("6144M"), Ok(6144));
        assert_eq!(parse_memory("3000"), Ok(3000));
        assert_eq!(parse_memory("1.5G"), Ok(1536));
        assert!(parse_memory("256M").is_err());
        assert!(parse_memory("lots").is_err());
        assert_eq!(format_memory(4096), "4 GB");
        assert_eq!(format_memory(3000), "3000 MB");

        let (mem, rest) = split_jvm_args(DEFAULT_JVM_ARGS);
        assert_eq!(mem, Some(2048));
        assert_eq!(
            join_jvm_args(2048, &rest),
            DEFAULT_JVM_ARGS
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        );
        assert_eq!(join_jvm_args(4096, "-XX:+UseG1GC"), "-Xmx4G -XX:+UseG1GC");
        assert_eq!(
            split_jvm_args("-Xms1G -Xmx6g -Dx=y"),
            (Some(6144), "-Xms1G -Dx=y".into())
        );
    }

    #[test]
    fn formats_play_time() {
        assert_eq!(format_duration(5), "5 s");
        assert_eq!(format_duration(3600 * 3 + 300), "3 h 5 min");
        let now = 1_000_000_000;
        assert_eq!(format_ago(0, now), "never");
        assert_eq!(format_ago(now - 7200, now), "2 h ago");
        assert_eq!(format_ago(now - 86_400 * 5, now), "5 days ago");
    }

    #[cfg(unix)]
    #[test]
    fn finds_programs() {
        assert!(program_exists("sh"));
        assert!(program_exists("/bin/sh"));
        assert!(!program_exists("no-such-program-here"));
    }
}
