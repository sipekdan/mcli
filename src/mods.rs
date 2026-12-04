//! A profile's mods folder: list the mod files with the metadata inside
//! them, turn mods off and on, and delete them.
//!
//! A mod is turned off by renaming `name.jar` to `name.jar.disabled`, the
//! convention Prism Launcher and MultiMC use: no loader picks those files up.

use crate::core::loader::Loader;
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

const DISABLED: &str = ".disabled";
/// Metadata files are small; anything bigger is not read.
const MAX_META_BYTES: u64 = 1 << 20;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ModKind {
    Fabric,
    Quilt,
    Forge,
    NeoForge,
    /// `mcmod.info`: Forge for Minecraft 1.12 and older.
    LegacyForge,
    #[default]
    Unknown,
}

impl ModKind {
    pub fn label(self) -> &'static str {
        match self {
            ModKind::Fabric => "Fabric",
            ModKind::Quilt => "Quilt",
            ModKind::Forge => "Forge",
            ModKind::NeoForge => "NeoForge",
            ModKind::LegacyForge => "Forge",
            ModKind::Unknown => "",
        }
    }

    /// Whether `loader` can load mods of this kind. Unknown files are not
    /// judged.
    pub fn works_with(self, loader: Loader) -> bool {
        match self {
            ModKind::Unknown => true,
            ModKind::Fabric => matches!(loader, Loader::Fabric | Loader::Quilt),
            ModKind::Quilt => loader == Loader::Quilt,
            ModKind::Forge | ModKind::LegacyForge => {
                matches!(loader, Loader::Forge | Loader::Neoforge)
            }
            ModKind::NeoForge => loader == Loader::Neoforge,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ModMeta {
    pub id: String,
    /// Falls back to the file name when the jar has no metadata.
    pub name: String,
    pub version: String,
    pub description: String,
    pub authors: Vec<String>,
    /// Every loader the jar declares itself for (some jars support several).
    pub kinds: Vec<ModKind>,
}

impl ModMeta {
    pub fn works_with(&self, loader: Loader) -> bool {
        self.kinds.is_empty() || self.kinds.iter().any(|k| k.works_with(loader))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ModFile {
    pub path: PathBuf,
    /// The file name without `.disabled`.
    pub file_name: String,
    pub enabled: bool,
    pub size: u64,
    pub meta: ModMeta,
}

/// Parsed metadata by (file name without `.disabled`, size, modified time),
/// so a rename does not re-read the jar.
pub type Cache = HashMap<(String, u64, Option<SystemTime>), ModMeta>;

fn is_mod_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".jar") || lower.ends_with(".zip")
}

/// The mod files in `dir`, sorted by name. A missing folder is empty.
pub fn list_mods(dir: &Path, cache: &mut Cache) -> Vec<ModFile> {
    let mut mods: Vec<ModFile> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let (file_name, enabled) = match name.strip_suffix(DISABLED) {
                Some(base) => (base.to_string(), false),
                None => (name.clone(), true),
            };
            if !is_mod_name(&file_name) {
                return None;
            }
            let md = entry.metadata().ok().filter(|m| m.is_file())?;
            let key = (file_name.clone(), md.len(), md.modified().ok());
            let path = entry.path();
            let meta = cache
                .entry(key)
                .or_insert_with(|| read_meta(&path, &file_name))
                .clone();
            Some(ModFile {
                path,
                file_name,
                enabled,
                size: md.len(),
                meta,
            })
        })
        .collect();
    mods.sort_by(|a, b| {
        a.meta
            .name
            .to_lowercase()
            .cmp(&b.meta.name.to_lowercase())
            .then_with(|| a.file_name.cmp(&b.file_name))
    });
    mods
}

/// Turn a mod on or off. Returns its new path.
pub fn set_enabled(m: &ModFile, enabled: bool) -> Result<PathBuf, String> {
    let dir = m.path.parent().ok_or("The mod has no folder.")?;
    let target = if enabled {
        dir.join(&m.file_name)
    } else {
        dir.join(format!("{}{DISABLED}", m.file_name))
    };
    if target == m.path {
        return Ok(target);
    }
    if target.exists() {
        return Err(format!(
            "Cannot rename {}: {} already exists.",
            m.file_name,
            target.file_name().unwrap_or_default().to_string_lossy()
        ));
    }
    fs::rename(&m.path, &target).map_err(|e| format!("Cannot rename {}: {e}", m.file_name))?;
    Ok(target)
}

pub fn delete(m: &ModFile) -> Result<(), String> {
    fs::remove_file(&m.path).map_err(|e| format!("Cannot delete {}: {e}", m.file_name))
}

// ---------- metadata ----------

/// Read the metadata of the jar at `path`. Never fails: a jar without
/// readable metadata is described by its file name.
pub fn read_meta(path: &Path, file_name: &str) -> ModMeta {
    let mut meta = fs::File::open(path)
        .ok()
        .and_then(|f| zip::ZipArchive::new(f).ok())
        .map(|mut zip| meta_from_zip(&mut zip))
        .unwrap_or_default();
    if meta.name.trim().is_empty() {
        meta.name = file_stem(file_name);
    }
    meta
}

fn file_stem(file_name: &str) -> String {
    Path::new(file_name)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| file_name.to_string())
}

fn zip_text<R: Read + std::io::Seek>(zip: &mut zip::ZipArchive<R>, name: &str) -> Option<String> {
    let entry = zip.by_name(name).ok()?;
    if entry.size() > MAX_META_BYTES {
        return None;
    }
    let mut bytes = Vec::new();
    entry.take(MAX_META_BYTES).read_to_end(&mut bytes).ok()?;
    let text = String::from_utf8_lossy(&bytes).into_owned();
    Some(text.trim_start_matches('\u{feff}').to_string())
}

fn meta_from_zip<R: Read + std::io::Seek>(zip: &mut zip::ZipArchive<R>) -> ModMeta {
    let mut found: Vec<ModMeta> = Vec::new();
    if let Some(m) = zip_text(zip, "fabric.mod.json").and_then(|t| fabric_meta(&t)) {
        found.push(m);
    }
    if let Some(m) = zip_text(zip, "quilt.mod.json").and_then(|t| quilt_meta(&t)) {
        found.push(m);
    }
    for (file, kind) in [
        ("META-INF/neoforge.mods.toml", ModKind::NeoForge),
        ("META-INF/mods.toml", ModKind::Forge),
    ] {
        if let Some(mut m) = zip_text(zip, file).and_then(|t| forge_meta(&t, kind)) {
            if m.version.contains("${") {
                // Filled in from the jar manifest at runtime.
                m.version = zip_text(zip, "META-INF/MANIFEST.MF")
                    .and_then(|t| manifest_value(&t, "Implementation-Version"))
                    .unwrap_or_default();
            }
            found.push(m);
        }
    }
    if let Some(m) = zip_text(zip, "mcmod.info").and_then(|t| mcmod_meta(&t)) {
        found.push(m);
    }

    let mut iter = found.into_iter();
    let Some(mut meta) = iter.next() else {
        return ModMeta::default();
    };
    for other in iter {
        meta.kinds.extend(other.kinds);
        if meta.version.is_empty() {
            meta.version = other.version;
        }
        if meta.description.is_empty() {
            meta.description = other.description;
        }
    }
    meta
}

/// JSON as mods write it: some contain raw line breaks inside strings,
/// which strict JSON forbids.
fn lenient_json(text: &str) -> Option<Value> {
    serde_json::from_str(text).ok().or_else(|| {
        let cleaned: String = text
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        serde_json::from_str(&cleaned).ok()
    })
}

fn string(v: &Value) -> String {
    v.as_str().unwrap_or_default().trim().to_string()
}

/// Author lists: strings, or objects with a `name`.
fn names(v: &Value) -> Vec<String> {
    match v {
        Value::Array(items) => items
            .iter()
            .filter_map(|a| a.as_str().or_else(|| a["name"].as_str()))
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect(),
        Value::String(s) => s
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect(),
        Value::Object(map) => map.keys().cloned().collect(),
        _ => Vec::new(),
    }
}

fn fabric_meta(text: &str) -> Option<ModMeta> {
    let v = lenient_json(text)?;
    Some(ModMeta {
        id: string(&v["id"]),
        name: string(&v["name"]),
        version: string(&v["version"]),
        description: string(&v["description"]),
        authors: names(&v["authors"]),
        kinds: vec![ModKind::Fabric],
    })
}

fn quilt_meta(text: &str) -> Option<ModMeta> {
    let v = lenient_json(text)?;
    let ql = &v["quilt_loader"];
    let md = &ql["metadata"];
    Some(ModMeta {
        id: string(&ql["id"]),
        name: string(&md["name"]),
        version: string(&ql["version"]),
        description: string(&md["description"]),
        authors: names(&md["contributors"]),
        kinds: vec![ModKind::Quilt],
    })
}

fn mcmod_meta(text: &str) -> Option<ModMeta> {
    let v = lenient_json(text)?;
    let first = match &v {
        Value::Array(list) => list.first()?.clone(),
        _ => v["modList"].as_array()?.first()?.clone(),
    };
    let mut authors = names(&first["authorList"]);
    if authors.is_empty() {
        authors = names(&first["authors"]);
    }
    Some(ModMeta {
        id: string(&first["modid"]),
        name: string(&first["name"]),
        version: string(&first["version"]),
        description: string(&first["description"]),
        authors,
        kinds: vec![ModKind::LegacyForge],
    })
}

fn forge_meta(text: &str, kind: ModKind) -> Option<ModMeta> {
    let (top, first) = mods_toml(text);
    let m = first?;
    let get = |k: &str| m.get(k).cloned().unwrap_or_default();
    let authors = m
        .get("authors")
        .or_else(|| top.get("authors"))
        .map(|a| names(&Value::String(a.clone())))
        .unwrap_or_default();
    Some(ModMeta {
        id: get("modId"),
        name: get("displayName"),
        version: get("version"),
        description: get("description").trim().to_string(),
        authors,
        kinds: vec![kind],
    })
}

fn manifest_value(text: &str, key: &str) -> Option<String> {
    text.lines()
        .find_map(|l| {
            l.strip_prefix(key)?
                .strip_prefix(':')
                .map(|v| v.trim().to_string())
        })
        .filter(|v| !v.is_empty())
}

type Table = HashMap<String, String>;

/// The string values of a `mods.toml`: the top-level keys and the first
/// `[[mods]]` table. Only what the mod list shows is needed, so this reads
/// strings and skips everything else instead of being a full TOML parser
/// (real-world files are often not quite valid TOML anyway).
fn mods_toml(text: &str) -> (Table, Option<Table>) {
    enum At {
        Top,
        FirstMod,
        Elsewhere,
    }
    let mut top = Table::new();
    let mut first: Option<Table> = None;
    let mut at = At::Top;
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            // Headers may carry a comment: `[[mods]] #mandatory`.
            let header = trimmed
                .split('#')
                .next()
                .unwrap_or_default()
                .replace(' ', "");
            at = if header == "[[mods]]" && first.is_none() {
                first = Some(Table::new());
                At::FirstMod
            } else {
                At::Elsewhere
            };
            continue;
        }
        let Some((key, rest)) = trimmed.split_once('=') else {
            continue;
        };
        let key = key.trim().trim_matches('"').trim_matches('\'').to_string();
        if key.is_empty() || key.starts_with('#') {
            continue;
        }
        let Some(value) = toml_string(rest.trim(), &mut lines) else {
            continue;
        };
        match at {
            At::Top => {
                top.insert(key, value);
            }
            At::FirstMod => {
                if let Some(t) = first.as_mut() {
                    t.insert(key, value);
                }
            }
            At::Elsewhere => {}
        }
    }
    (top, first)
}

/// A TOML string starting at `value`; multi-line strings continue on the
/// following lines. Non-string values give None.
fn toml_string<'a>(value: &str, lines: &mut impl Iterator<Item = &'a str>) -> Option<String> {
    for delim in ["'''", "\"\"\""] {
        if let Some(rest) = value.strip_prefix(delim) {
            let mut text = String::new();
            let mut current = rest.to_string();
            loop {
                if let Some(end) = current.find(delim) {
                    text.push_str(&current[..end]);
                    break;
                }
                text.push_str(&current);
                text.push('\n');
                match lines.next() {
                    Some(next) => current = next.to_string(),
                    None => break,
                }
            }
            let text = text.strip_prefix('\n').unwrap_or(&text).to_string();
            return Some(if delim == "\"\"\"" {
                unescape(&text)
            } else {
                text
            });
        }
    }
    if let Some(rest) = value.strip_prefix('\'') {
        return rest.find('\'').map(|end| rest[..end].to_string());
    }
    let rest = value.strip_prefix('"')?;
    let mut out = String::new();
    let mut chars = rest.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => return Some(out),
            '\\' => match chars.next()? {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                other => out.push(other),
            },
            c => out.push(c),
        }
    }
    Some(out)
}

fn unescape(text: &str) -> String {
    text.replace("\\n", "\n")
        .replace("\\t", "\t")
        .replace("\\\"", "\"")
        .replace("\\\\", "\\")
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::io::Write;

    /// Write a jar containing `files` (name, contents).
    pub fn write_jar(path: &Path, files: &[(&str, &str)]) {
        let mut zip = zip::ZipWriter::new(fs::File::create(path).unwrap());
        for (name, body) in files {
            zip.start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(body.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("mcli-mods-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    const FABRIC: &str = r#"{
        "schemaVersion": 1, "id": "sodium", "version": "0.5.8+mc1.20.1",
        "name": "Sodium", "description": "A modern rendering engine
with a line break",
        "authors": ["JellySquid", {"name": "IMS"}]
    }"#;

    const MODS_TOML: &str = r#"
modLoader="javafml" # the loader
loaderVersion="[47,)"
license="MIT"
authors="Top Author"
#credits="commented out" #optional
[[mods]] #mandatory
modId="jei"
version="${file.jarVersion}"
displayName="Just Enough Items"
description='''
Item and recipe viewing.
Second line.
'''
[[dependencies.jei]]
    modId="forge"
    version="[47,)"
[[mods]]
modId="second"
displayName="Not shown"
"#;

    #[test]
    fn reads_metadata_of_every_loader() {
        let dir = temp_dir("meta");
        let fabric = dir.join("sodium.jar");
        write_jar(&fabric, &[("fabric.mod.json", FABRIC)]);
        let m = read_meta(&fabric, "sodium.jar");
        assert_eq!(
            (m.id.as_str(), m.name.as_str(), m.version.as_str()),
            ("sodium", "Sodium", "0.5.8+mc1.20.1")
        );
        assert!(m.description.starts_with("A modern rendering engine"));
        assert_eq!(m.authors, ["JellySquid", "IMS"]);
        assert_eq!(m.kinds, [ModKind::Fabric]);

        let forge = dir.join("jei.jar");
        write_jar(
            &forge,
            &[
                ("META-INF/mods.toml", MODS_TOML),
                (
                    "META-INF/MANIFEST.MF",
                    "Manifest-Version: 1.0\r\nImplementation-Version: 15.2.0.27\r\n",
                ),
            ],
        );
        let m = read_meta(&forge, "jei.jar");
        assert_eq!(
            (m.id.as_str(), m.name.as_str(), m.version.as_str()),
            ("jei", "Just Enough Items", "15.2.0.27")
        );
        assert_eq!(m.description, "Item and recipe viewing.\nSecond line.");
        assert_eq!(m.authors, ["Top Author"]);
        assert_eq!(m.kinds[0], ModKind::Forge);

        let neo = dir.join("neo.jar");
        write_jar(
            &neo,
            &[(
                "META-INF/neoforge.mods.toml",
                "[[mods]]\nmodId = \"neo\"\nversion = \"1.0\"\ndisplayName = \"Neo \\\"Mod\\\"\"\n",
            )],
        );
        let m = read_meta(&neo, "neo.jar");
        assert_eq!(
            (m.name.as_str(), m.version.as_str()),
            ("Neo \"Mod\"", "1.0")
        );
        assert_eq!(m.kinds[0], ModKind::NeoForge);

        let quilt = dir.join("q.jar");
        write_jar(
            &quilt,
            &[(
                "quilt.mod.json",
                r#"{"quilt_loader": {"id": "qsl", "version": "6.1.0",
                   "metadata": {"name": "Quilt Standard Libraries", "contributors": {"Quilt": "Owner"}}}}"#,
            )],
        );
        let m = read_meta(&quilt, "q.jar");
        assert_eq!(
            (m.name.as_str(), m.version.as_str()),
            ("Quilt Standard Libraries", "6.1.0")
        );
        assert_eq!(m.authors, ["Quilt"]);
        assert_eq!(m.kinds[0], ModKind::Quilt);

        let legacy = dir.join("old.jar");
        write_jar(
            &legacy,
            &[(
                "mcmod.info",
                r#"{"modListVersion": 2, "modList": [{"modid": "jm", "name": "JourneyMap", "version": "5.7.1", "authorList": ["techbrew"]}]}"#,
            )],
        );
        let m = read_meta(&legacy, "old.jar");
        assert_eq!(
            (m.name.as_str(), m.version.as_str()),
            ("JourneyMap", "5.7.1")
        );
        assert_eq!(m.kinds[0], ModKind::LegacyForge);
        let legacy2 = dir.join("old2.jar");
        write_jar(
            &legacy2,
            &[(
                "mcmod.info",
                r#"[{"modid": "x", "name": "Array Form", "version": "2"}]"#,
            )],
        );
        assert_eq!(read_meta(&legacy2, "old2.jar").name, "Array Form");

        // One jar for two loaders.
        let multi = dir.join("multi.jar");
        write_jar(
            &multi,
            &[
                ("fabric.mod.json", FABRIC),
                ("META-INF/mods.toml", MODS_TOML),
            ],
        );
        let m = read_meta(&multi, "multi.jar");
        assert_eq!(m.kinds, [ModKind::Fabric, ModKind::Forge]);
        assert!(m.works_with(Loader::Forge) && m.works_with(Loader::Fabric));
        assert!(!m.works_with(Loader::Vanilla));

        // No metadata, or not a zip at all: the file name.
        let plain = dir.join("Some-Library-1.2.jar");
        write_jar(&plain, &[("a/B.class", "x")]);
        assert_eq!(
            read_meta(&plain, "Some-Library-1.2.jar").name,
            "Some-Library-1.2"
        );
        let broken = dir.join("broken.jar");
        fs::write(&broken, "not a zip").unwrap();
        let m = read_meta(&broken, "broken.jar");
        assert_eq!(m.name, "broken");
        assert!(m.kinds.is_empty() && m.works_with(Loader::Forge));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn loaders_accept_the_right_mods() {
        assert!(ModKind::Fabric.works_with(Loader::Quilt));
        assert!(!ModKind::Quilt.works_with(Loader::Fabric));
        assert!(!ModKind::Fabric.works_with(Loader::Forge));
        assert!(ModKind::Forge.works_with(Loader::Neoforge));
        assert!(!ModKind::NeoForge.works_with(Loader::Forge));
        assert!(!ModKind::LegacyForge.works_with(Loader::Fabric));
    }

    #[test]
    fn lists_toggles_and_deletes_mods() {
        let dir = temp_dir("list");
        write_jar(&dir.join("sodium.jar"), &[("fabric.mod.json", FABRIC)]);
        write_jar(
            &dir.join("zzz.jar.disabled"),
            &[(
                "fabric.mod.json",
                r#"{"id":"a","name":"Alpha","version":"1"}"#,
            )],
        );
        fs::write(dir.join("notes.txt"), "not a mod").unwrap();
        fs::create_dir(dir.join("folder.jar")).unwrap();
        let mut cache = Cache::new();

        let mods = list_mods(&dir, &mut cache);
        let names: Vec<_> = mods
            .iter()
            .map(|m| (m.meta.name.as_str(), m.enabled))
            .collect();
        assert_eq!(names, [("Alpha", false), ("Sodium", true)]);
        assert_eq!(mods[0].file_name, "zzz.jar");
        assert_eq!(cache.len(), 2);

        // Turn Alpha on, Sodium off; renaming keeps the cached metadata.
        let new = set_enabled(&mods[0], true).unwrap();
        assert_eq!(new, dir.join("zzz.jar"));
        set_enabled(&mods[1], false).unwrap();
        assert!(dir.join("sodium.jar.disabled").is_file() && !dir.join("sodium.jar").exists());
        let mods = list_mods(&dir, &mut cache);
        assert_eq!(
            mods.iter().map(|m| m.enabled).collect::<Vec<_>>(),
            [true, false]
        );
        assert_eq!(mods[1].meta.version, "0.5.8+mc1.20.1");
        assert_eq!(cache.len(), 2);

        // Both names present: refuse instead of overwriting.
        write_jar(&dir.join("sodium.jar"), &[("fabric.mod.json", FABRIC)]);
        let mods = list_mods(&dir, &mut cache);
        let disabled = mods.iter().find(|m| !m.enabled).unwrap();
        assert!(
            set_enabled(disabled, true)
                .unwrap_err()
                .contains("already exists")
        );

        delete(disabled).unwrap();
        assert!(!dir.join("sodium.jar.disabled").exists());
        assert_eq!(list_mods(&dir, &mut cache).len(), 2);
        assert!(list_mods(&dir.join("missing"), &mut cache).is_empty());
        fs::remove_dir_all(dir).unwrap();
    }
}

/// Prints what the mod list shows for a real folder:
/// `MCLI_MODS_DIR=/path/to/mods cargo test it_list_real_mods -- --ignored --nocapture`
#[cfg(test)]
#[test]
#[ignore = "reads the folder named by MCLI_MODS_DIR"]
fn it_list_real_mods() {
    let dir = std::env::var("MCLI_MODS_DIR").expect("set MCLI_MODS_DIR");
    let mut cache = Cache::new();
    for m in list_mods(Path::new(&dir), &mut cache) {
        let kinds: Vec<_> = m.meta.kinds.iter().map(|k| k.label()).collect();
        println!(
            "{:<5} {:<30} {:<18} {:<10} {} | {}",
            if m.enabled { "on" } else { "off" },
            m.meta.name,
            m.meta.version,
            kinds.join("+"),
            m.file_name,
            m.meta.authors.join(", ")
        );
    }
}
