//! `mcli settings`: defaults for new profiles.

use crate::core::config::{Paths, Result};
use crate::data::{self, LauncherData};

pub fn handle(paths: &Paths, memory: Option<&str>, java: Option<&str>) -> Result<()> {
    if memory.is_some() || java.is_some() {
        let memory = memory.map(data::parse_memory).transpose()?;
        // Stored empty for the bundled Java.
        let java = java
            .map(super::profile::java_setting)
            .transpose()?
            .map(|j| if j == "bundled" { String::new() } else { j });
        LauncherData::update(paths, |d| {
            if let Some(mb) = memory {
                d.settings.default_memory_mb = mb;
            }
            if let Some(java) = java {
                d.settings.default_java_path = java;
            }
        })?;
        println!("[+] Settings saved.\n");
    }
    let s = LauncherData::load(paths).settings;
    println!("Defaults for new profiles:");
    println!("  Memory: {}", data::format_memory(s.default_memory_mb));
    println!(
        "  Java:   {}",
        if s.default_java_path.is_empty() {
            "bundled (downloaded automatically)"
        } else {
            &s.default_java_path
        }
    );
    println!("\nData folder: {}", paths.base.display());
    Ok(())
}
