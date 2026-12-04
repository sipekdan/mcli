//! `mcli mods ...`: the mods folder of a profile.

use super::{get_profile, print_table, shell_word, show_path};
use crate::cli::ModsAction;
use crate::core::config::{Paths, Result};
use crate::core::loader::{self, Loader};
use crate::mods::{self, ModFile};
use std::path::{Path, PathBuf};

pub fn handle(action: ModsAction, paths: &Paths) -> Result<()> {
    match action {
        ModsAction::List { profile } => list(paths, &profile),
        ModsAction::Add { profile, files } => add(paths, &profile, &files),
        ModsAction::Enable { profile, mods, all } => toggle(paths, &profile, &mods, all, true),
        ModsAction::Disable { profile, mods, all } => toggle(paths, &profile, &mods, all, false),
        ModsAction::Remove { profile, mods } => remove(paths, &profile, &mods),
    }
}

struct ModsFolder {
    dir: PathBuf,
    loader: Loader,
}

fn folder(paths: &Paths, profile: &str) -> Result<ModsFolder> {
    let p = get_profile(paths, profile)?;
    Ok(ModsFolder {
        dir: Path::new(&p.game_dir).join("mods"),
        loader: loader::describe(paths, &p.version).loader,
    })
}

fn list_files(dir: &Path) -> Vec<ModFile> {
    mods::list_mods(dir, &mut mods::Cache::new())
}

/// What is wrong with running `m` on `loader`, if anything.
fn problem(m: &ModFile, loader: Loader) -> String {
    if m.meta.works_with(loader) {
        return String::new();
    }
    let kinds: Vec<&str> = m.meta.kinds.iter().map(|k| k.label()).collect();
    format!("needs {}", kinds.join("/"))
}

fn list(paths: &Paths, profile: &str) -> Result<()> {
    let f = folder(paths, profile)?;
    let files = list_files(&f.dir);
    let loader_note = match f.loader {
        Loader::Vanilla => "no mod loader: mods are not loaded".to_string(),
        l => l.to_string(),
    };
    println!(
        "Mods of '{profile}' ({loader_note}) in {}",
        show_path(&f.dir)
    );
    if files.is_empty() {
        println!(
            "\nNo mods yet. Add some: mcli mods add {} <file.jar>...",
            shell_word(profile)
        );
        return Ok(());
    }
    let rows: Vec<Vec<String>> = files
        .iter()
        .map(|m| {
            let kinds: Vec<&str> = m.meta.kinds.iter().map(|k| k.label()).collect();
            vec![
                if m.enabled { "on" } else { "off" }.to_string(),
                m.meta.name.clone(),
                m.meta.version.clone(),
                kinds.join("/"),
                m.file_name.clone(),
                if f.loader == Loader::Vanilla {
                    String::new()
                } else {
                    problem(m, f.loader)
                },
            ]
        })
        .collect();
    println!();
    print_table(&["", "NAME", "VERSION", "LOADER", "FILE", "NOTE"], &rows);
    let off = files.iter().filter(|m| !m.enabled).count();
    let total = files.len();
    let noun = if total == 1 { "mod" } else { "mods" };
    println!("\n{total} {noun}, {} on, {off} off.", total - off);
    Ok(())
}

/// The mods each query names: a file name (with or without `.jar`), a mod
/// id, or a mod name, ignoring case. A query must name exactly one mod.
fn find<'a>(files: &'a [ModFile], queries: &[String], profile: &str) -> Result<Vec<&'a ModFile>> {
    let mut found: Vec<&ModFile> = Vec::new();
    for query in queries {
        let q = query.trim().to_lowercase();
        let q = q.strip_suffix(".disabled").unwrap_or(&q);
        let matches = |m: &&ModFile| {
            let file = m.file_name.to_lowercase();
            let stem = Path::new(&file)
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            file == q
                || stem == q
                || m.meta.id.to_lowercase() == q
                || m.meta.name.to_lowercase() == q
        };
        let hits: Vec<&ModFile> = files.iter().filter(matches).collect();
        match hits.as_slice() {
            [one] => {
                if !found.iter().any(|f| f.path == one.path) {
                    found.push(one);
                }
            }
            [] => {
                return Err(format!(
                    "No mod matches \"{query}\". See: mcli mods list {}",
                    shell_word(profile)
                )
                .into());
            }
            many => {
                let names: Vec<&str> = many.iter().map(|m| m.file_name.as_str()).collect();
                return Err(format!(
                    "\"{query}\" matches several mods; use the file name: {}",
                    names.join(", ")
                )
                .into());
            }
        }
    }
    Ok(found)
}

fn toggle(
    paths: &Paths,
    profile: &str,
    queries: &[String],
    all: bool,
    enabled: bool,
) -> Result<()> {
    let f = folder(paths, profile)?;
    let files = list_files(&f.dir);
    let chosen: Vec<&ModFile> = if all {
        files.iter().collect()
    } else {
        find(&files, queries, profile)?
    };
    let word = if enabled { "on" } else { "off" };
    let mut changed = 0;
    for m in chosen {
        if m.enabled == enabled {
            if !all {
                println!("    {} is already {word}.", m.meta.name);
            }
            continue;
        }
        mods::set_enabled(m, enabled)?;
        println!("[+] Turned {word} {} ({})", m.meta.name, m.file_name);
        changed += 1;
    }
    if all && changed == 0 {
        println!("    All mods are already {word}.");
    }
    Ok(())
}

fn remove(paths: &Paths, profile: &str, queries: &[String]) -> Result<()> {
    let f = folder(paths, profile)?;
    let files = list_files(&f.dir);
    for m in find(&files, queries, profile)? {
        mods::delete(m)?;
        println!("[+] Deleted {} ({})", m.meta.name, m.path.display());
    }
    Ok(())
}

fn add(paths: &Paths, profile: &str, sources: &[PathBuf]) -> Result<()> {
    let f = folder(paths, profile)?;
    // Check everything first, so nothing is half copied.
    let mut plan = Vec::new();
    for source in sources {
        if !source.is_file() {
            return Err(format!("{} is not a file.", source.display()).into());
        }
        let name = source
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .ok_or_else(|| format!("{} has no file name.", source.display()))?;
        let lower = name.to_ascii_lowercase();
        if !(lower.ends_with(".jar") || lower.ends_with(".zip")) {
            return Err(format!("{name} is not a mod (.jar or .zip).").into());
        }
        let target = f.dir.join(&name);
        let disabled = f.dir.join(format!("{name}.disabled"));
        if target.exists() || disabled.exists() {
            return Err(format!(
                "{name} is already in the mods folder. Remove it first: mcli mods remove {} {}",
                shell_word(profile),
                shell_word(&name)
            )
            .into());
        }
        plan.push((source, name, target));
    }
    std::fs::create_dir_all(&f.dir)?;
    for (source, name, target) in plan {
        std::fs::copy(source, &target)?;
        let meta = mods::read_meta(&target, &name);
        let version = if meta.version.is_empty() {
            String::new()
        } else {
            format!(" {}", meta.version)
        };
        println!("[+] Added {}{version} ({name})", meta.name);
        if f.loader == Loader::Vanilla {
            println!("    Note: '{profile}' has no mod loader, so mods are not loaded.");
        } else if !meta.works_with(f.loader) {
            let kinds: Vec<&str> = meta.kinds.iter().map(|k| k.label()).collect();
            println!(
                "    Warning: this mod is for {}, but '{profile}' uses {}.",
                kinds.join("/"),
                f.loader
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mods::tests::write_jar;

    #[test]
    fn finds_mods_by_file_id_or_name() {
        let dir = std::env::temp_dir().join(format!("mcli-modfind-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        write_jar(
            &dir.join("sodium-0.5.jar"),
            &[(
                "fabric.mod.json",
                r#"{"id":"sodium","name":"Sodium","version":"0.5"}"#,
            )],
        );
        write_jar(
            &dir.join("lithium.jar.disabled"),
            &[(
                "fabric.mod.json",
                r#"{"id":"lithium","name":"Lithium","version":"1"}"#,
            )],
        );
        write_jar(
            &dir.join("lithium-extra.jar"),
            &[(
                "fabric.mod.json",
                r#"{"id":"lithium","name":"Lithium Extra","version":"1"}"#,
            )],
        );
        let files = list_files(&dir);
        let q = |s: &str| vec![s.to_string()];
        assert_eq!(
            find(&files, &q("SODIUM"), "P").unwrap()[0].file_name,
            "sodium-0.5.jar"
        );
        assert_eq!(find(&files, &q("sodium-0.5"), "P").unwrap().len(), 1);
        assert_eq!(
            find(&files, &q("lithium.jar.disabled"), "P").unwrap()[0].file_name,
            "lithium.jar"
        );
        assert_eq!(find(&files, &q("Lithium Extra"), "P").unwrap().len(), 1);
        // Two jars with the id "lithium".
        assert!(
            find(&files, &q("lithium"), "P")
                .unwrap_err()
                .to_string()
                .contains("several")
        );
        assert!(find(&files, &q("nothing"), "P").is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
