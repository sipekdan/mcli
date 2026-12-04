//! `mcli run <profile>`: launch a saved profile.

use super::{get_profile, shell_word};
use crate::cli::RunArgs;
use crate::core::auth::load_auth_store;
use crate::core::config::{Paths, Result};
use crate::core::launcher::{self, LaunchOptions, split_command};
use crate::core::loader::{self, Loader};
use crate::core::profile::update_profile;
use crate::core::report::say;
use crate::core::version::version_json_path;
use crate::data::{self, AccountRef, LauncherData};
use crate::game::{self, Ended, SavedVolumes};
use reqwest::Client;
use std::time::Instant;

/// A modded profile whose loader version was uninstalled gets it back.
async fn reinstall_missing_loader(client: &Client, paths: &Paths, version: &str) -> Result<()> {
    if version_json_path(paths, version).exists() {
        return Ok(());
    }
    let info = loader::describe(paths, version);
    if info.custom || info.loader == Loader::Vanilla {
        // Vanilla versions are downloaded by the launch itself.
        return Ok(());
    }
    say!("[!] {version} is not installed; installing it again.");
    let id = loader::install(
        client,
        paths,
        info.loader,
        &info.mc,
        info.loader_version.as_deref(),
    )
    .await?;
    if id != version {
        return Err(format!(
            "Installing {} {} gave {id} instead of {version}. Fix the profile with \
             'mcli profile edit <name> --loader ...'.",
            info.loader,
            info.loader_version.unwrap_or_default()
        )
        .into());
    }
    Ok(())
}

pub async fn run(args: RunArgs, client: &Client, paths: &Paths) -> Result<()> {
    let name = &args.profile;
    let profile = get_profile(paths, name)?;
    let data = LauncherData::load_checked(paths)?;
    let store = load_auth_store(paths);

    let account = match &args.account {
        Some(wanted) => data::find_account(&store, &data, wanted)?,
        None => data::active_account(&store, &data).ok_or(
            "No account to play as. Sign in with 'mcli account login', or add an offline \
             account with 'mcli account add <name>'.",
        )?,
    };
    let identity = data::identity(&account, &store, &data, args.offline);

    let wrapper_text = args
        .wrapper
        .clone()
        .unwrap_or_else(|| profile.wrapper.clone());
    let wrapper = split_command(&wrapper_text)
        .map_err(|e| format!("The wrapper command of '{name}' is invalid: {e}"))?;
    if let Some(program) = wrapper.first()
        && !data::program_exists(program)
    {
        return Err(format!("Wrapper command: {program} was not found.").into());
    }

    let server = match (&args.server, args.port) {
        (Some(s), Some(port)) => Some(format!("{s}:{port}")),
        (s, _) => s.clone(),
    };
    let options = LaunchOptions {
        server,
        world: args.world.clone(),
    };
    if let Some(world) = &args.world {
        let worlds = super::profile::worlds(std::path::Path::new(&profile.game_dir));
        if !worlds.iter().any(|w| w == world) {
            let known = if worlds.is_empty() {
                "This profile has no worlds yet.".to_string()
            } else {
                format!("Worlds: {}", worlds.join(", "))
            };
            return Err(format!("No world named '{world}' in this profile. {known}").into());
        }
    }

    let mode = match (&account, args.offline) {
        (AccountRef::Microsoft(_), false) => "Microsoft",
        _ => "offline",
    };
    println!("=== mcli: {name} ===");
    println!("Account:     {} ({mode})", account.name());
    println!("Game folder: {}", profile.game_dir);
    if !wrapper.is_empty() {
        println!("Wrapper:     {wrapper_text}");
    }

    reinstall_missing_loader(client, paths, &profile.version).await?;
    let mut prepared = launcher::prepare(client, paths, name, &identity, &options).await?;
    prepared.set_wrapper(wrapper);

    if args.dry_run {
        println!("\n# working directory: {}", prepared.game_dir.display());
        println!("{}", prepared.command_line());
        return Ok(());
    }

    let volumes = SavedVolumes::read(&prepared.game_dir);
    let mut child = prepared.spawn()?;
    let started = Instant::now();
    if let Err(e) = update_profile(paths, name, |p| p.last_played = data::unix_now()) {
        println!("[!] Could not note the launch time: {e}");
    }
    let console_log = prepared.console_log();

    if args.detach {
        println!(
            "[+] Started Minecraft {} as {} (pid {}).\n    Console output: {}",
            prepared.version,
            prepared.username,
            child.id(),
            console_log.display()
        );
        return Ok(());
    }

    println!(
        "[+] Started Minecraft {} as {} (pid {}). Ctrl+C stops the game.\n",
        prepared.version,
        prepared.username,
        child.id()
    );
    let ended = game::watch(&mut child, console_log.clone()).await;
    let secs = started.elapsed().as_secs();
    if let Err(e) = update_profile(paths, name, |p| {
        p.play_secs = p.play_secs.saturating_add(secs)
    }) {
        println!("[!] Could not save the play time: {e}");
    }
    let clean = matches!(&ended, Ok(Ended::Exited(s)) if s.success());
    if !clean && let Some(volumes) = &volumes {
        match volumes.restore_if_zeroed() {
            Ok(true) => println!("[i] Restored the music and sound volumes the game left at 0."),
            Ok(false) => {}
            Err(e) => println!("[!] Could not restore sound volumes: {e}"),
        }
    }
    let played = data::format_duration(secs);
    match ended? {
        Ended::Stopped => println!("\n[+] Game stopped after {played}."),
        Ended::Exited(status) if status.success() => {
            println!("\n[+] Game closed after {played}.")
        }
        Ended::Exited(status) => {
            return Err(format!(
                "Minecraft exited with {status}. Its output is in {}.\n\
                 If it crashed on startup, damaged game files are a common cause: mcli verify {}",
                console_log.display(),
                shell_word(name)
            )
            .into());
        }
    }
    Ok(())
}
