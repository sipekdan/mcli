//! What each `mcli` command does.

pub mod account;
pub mod mods;
pub mod profile;
pub mod run;
pub mod settings;
pub mod version;

use crate::core::config::{Paths, Result};
use crate::core::profile::{Profile, load_profiles_checked, managed_dir};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// A saved profile by its exact name. Nothing is ever created implicitly:
/// a missing profile is an error that lists what exists.
pub fn get_profile(paths: &Paths, name: &str) -> Result<Profile> {
    let profiles = load_profiles_checked(paths)?;
    match profiles.get(name) {
        Some(p) => Ok(p.clone()),
        None => Err(missing_profile(&profiles, name).into()),
    }
}

pub fn missing_profile(profiles: &HashMap<String, Profile>, name: &str) -> String {
    let mut message = format!("Profile '{name}' does not exist.");
    if let Some(close) = profiles.keys().find(|k| k.eq_ignore_ascii_case(name)) {
        message.push_str(&format!(" Did you mean '{close}'?"));
    } else if profiles.is_empty() {
        message.push_str(&format!(
            "\nCreate it first: mcli profile create {} --version <version>",
            shell_word(name)
        ));
    } else {
        let mut names: Vec<&str> = profiles.keys().map(String::as_str).collect();
        names.sort_by_key(|n| n.to_lowercase());
        message.push_str(&format!(
            "\nProfiles: {}\nCreate it with: mcli profile create {} --version <version>",
            names.join(", "),
            shell_word(name)
        ));
    }
    message
}

/// A name quoted for a shell when it needs to be.
pub fn shell_word(text: &str) -> String {
    if !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./:=+,@%".contains(c))
    {
        text.to_string()
    } else {
        format!("'{}'", text.replace('\'', r"'\''"))
    }
}

/// A path for display: `~/...` under the home folder.
pub fn show_path(path: &Path) -> String {
    match dirs::home_dir().and_then(|home| path.strip_prefix(home).ok().map(PathBuf::from)) {
        Some(rel) if rel.as_os_str().is_empty() => "~".into(),
        Some(rel) => format!("~/{}", rel.display()),
        None => path.display().to_string(),
    }
}

/// "(managed)" for the default folder, else the path.
pub fn show_game_dir(paths: &Paths, name: &str, profile: &Profile) -> String {
    let dir = Path::new(&profile.game_dir);
    if dir == managed_dir(paths, name) {
        "(managed)".into()
    } else {
        show_path(dir)
    }
}

/// Print rows as columns sized to their widest cell.
pub fn print_table(header: &[&str], rows: &[Vec<String>]) {
    let mut widths: Vec<usize> = header.iter().map(|h| h.chars().count()).collect();
    for row in rows {
        for (w, cell) in widths.iter_mut().zip(row) {
            *w = (*w).max(cell.chars().count());
        }
    }
    let line = |cells: Vec<&str>| {
        let parts: Vec<String> = cells
            .iter()
            .zip(&widths)
            .map(|(c, w)| format!("{c:<w$}"))
            .collect();
        println!("{}", parts.join("  ").trim_end());
    };
    line(header.to_vec());
    for row in rows {
        line(row.iter().map(String::as_str).collect());
    }
}

/// Expand a leading `~` and make the path absolute, so what is stored does
/// not depend on the folder mcli was run from.
pub fn absolute_path(text: &str) -> Result<PathBuf> {
    let expanded = match text.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with(['/', '\\']) => {
            let home = dirs::home_dir().ok_or("Cannot find the home folder")?;
            home.join(rest.trim_start_matches(['/', '\\']))
        }
        _ => PathBuf::from(text),
    };
    Ok(std::path::absolute(expanded)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explains_missing_profiles() {
        let mut profiles = HashMap::new();
        assert!(missing_profile(&profiles, "X").contains("mcli profile create X"));
        profiles.insert("Survival".to_string(), Profile::default());
        profiles.insert("Pack".to_string(), Profile::default());
        assert!(missing_profile(&profiles, "survival").contains("Did you mean 'Survival'"));
        let msg = missing_profile(&profiles, "My World");
        assert!(msg.contains("Pack, Survival"), "{msg}");
        assert!(msg.contains("'My World'"), "{msg}");
    }

    #[test]
    fn makes_paths_absolute() {
        let home = dirs::home_dir().unwrap();
        assert_eq!(absolute_path("~/games").unwrap(), home.join("games"));
        assert!(absolute_path("rel/dir").unwrap().is_absolute());
        assert_eq!(absolute_path("/abs").unwrap(), PathBuf::from("/abs"));
    }
}
