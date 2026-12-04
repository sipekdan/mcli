//! `mcli account ...`: Microsoft accounts (in `auth.json`) and offline
//! accounts (in `profiles.json`).

use super::print_table;
use crate::cli::AccountAction;
use crate::core::auth::{self, load_auth_store, update_auth_store};
use crate::core::config::{Paths, Result};
use crate::data::{self, AccountRef, LauncherData};
use reqwest::Client;

pub async fn handle(action: AccountAction, client: &Client, paths: &Paths) -> Result<()> {
    match action {
        AccountAction::List => list(paths),
        AccountAction::Login => login(client, paths).await,
        AccountAction::Add { name, uuid } => add(paths, &name, uuid.as_deref().unwrap_or("")),
        AccountAction::Switch { name, offline } => switch(paths, &name, offline),
        AccountAction::Remove { name, offline } => remove(paths, &name, offline),
        AccountAction::Logout { all } => logout(paths, all),
    }
}

/// The account called `name`; with `offline`, only offline accounts count.
fn find(paths: &Paths, name: &str, offline: bool) -> Result<AccountRef> {
    let store = load_auth_store(paths);
    let data = LauncherData::load_checked(paths)?;
    if offline {
        let found = data
            .find_offline(name)
            .or_else(|| {
                data.offline_accounts
                    .iter()
                    .find(|a| a.username.eq_ignore_ascii_case(name))
            })
            .ok_or_else(|| format!("No offline account named \"{name}\"."))?;
        return Ok(AccountRef::Offline(found.username.clone()));
    }
    Ok(data::find_account(&store, &data, name)?)
}

fn list(paths: &Paths) -> Result<()> {
    let store = load_auth_store(paths);
    let data = LauncherData::load(paths);
    let accounts = data::list_accounts(&store, &data);
    if accounts.is_empty() {
        println!("No accounts yet.");
        println!("  mcli account login         sign in with Microsoft");
        println!("  mcli account add <name>    add an offline account");
        return Ok(());
    }
    let active = data::active_account(&store, &data);
    let rows: Vec<Vec<String>> = accounts
        .iter()
        .map(|e| {
            vec![
                if active.as_ref() == Some(&e.account) {
                    "*"
                } else {
                    ""
                }
                .to_string(),
                e.account.name().to_string(),
                e.account.kind().to_string(),
                e.uuid.clone(),
            ]
        })
        .collect();
    print_table(&["", "NAME", "TYPE", "UUID"], &rows);
    println!("\n* = used by 'mcli run' (change with 'mcli account switch <name>')");
    Ok(())
}

async fn login(client: &Client, paths: &Paths) -> Result<()> {
    // Fail before signing in rather than after.
    LauncherData::load_checked(paths)?;
    println!("=== Microsoft Account Login ===");
    let code = auth::start_login(client).await?;
    println!(
        "\n[!] Open this URL in your browser: {}",
        code.verification_uri
    );
    println!("[!] Enter the code: {}\n", code.user_code);
    let name = auth::finish_login(client, paths, &code).await?;
    // A new sign-in is the account to play as, also over an offline one.
    LauncherData::update(paths, |d| {
        d.active = Some(AccountRef::Microsoft(name.clone()))
    })?;
    Ok(())
}

fn add(paths: &Paths, name: &str, uuid: &str) -> Result<()> {
    let name = name.trim();
    let store = load_auth_store(paths);
    if let Some(ms) = store.accounts.keys().find(|k| k.eq_ignore_ascii_case(name)) {
        return Err(format!(
            "\"{ms}\" is a Microsoft account. To play it without signing in: mcli run <profile> --offline"
        )
        .into());
    }
    let account = LauncherData::update(paths, |d| -> std::result::Result<_, String> {
        d.add_offline(name, uuid)?;
        let added = d.find_offline(name).cloned().expect("just added");
        Ok((added, data::active_account(&store, d)))
    })?;
    let (added, active) = account?;
    println!(
        "[+] Added offline account {} (UUID {}).",
        added.username,
        added.effective_uuid()
    );
    match active {
        Some(AccountRef::Offline(n)) if n == added.username => {
            println!("    mcli run will play as {n}.")
        }
        Some(other) => println!(
            "    mcli run still plays as {}; switch with: mcli account switch {}",
            other.name(),
            added.username
        ),
        None => {}
    }
    Ok(())
}

fn switch(paths: &Paths, name: &str, offline: bool) -> Result<()> {
    let account = find(paths, name, offline)?;
    if let AccountRef::Microsoft(n) = &account {
        // Also the active account of older mcli versions.
        auth::set_active(paths, n)?;
    }
    LauncherData::update(paths, |d| d.active = Some(account.clone()))?;
    println!("[+] Playing as {} ({}).", account.name(), account.kind());
    Ok(())
}

fn remove(paths: &Paths, name: &str, offline: bool) -> Result<()> {
    let account = find(paths, name, offline)?;
    match &account {
        AccountRef::Microsoft(n) => {
            auth::remove_account(paths, n)?;
            LauncherData::update(paths, |d| {
                if d.active.as_ref() == Some(&account) {
                    d.active = None;
                }
            })?;
        }
        AccountRef::Offline(n) => LauncherData::update(paths, |d| d.remove_offline(n))?,
    }
    println!("[+] Removed {} account {}.", account.kind(), account.name());
    Ok(())
}

fn logout(paths: &Paths, all: bool) -> Result<()> {
    let removed = update_auth_store(paths, |store| {
        if all {
            let names: Vec<String> = store.accounts.keys().cloned().collect();
            store.accounts.clear();
            store.active_account = None;
            names
        } else if let Some(active) = store.active_account.take() {
            store.accounts.remove(&active);
            store.active_account = store.accounts.keys().min().cloned();
            vec![active]
        } else {
            Vec::new()
        }
    })?;
    LauncherData::update(paths, |d| {
        if matches!(&d.active, Some(AccountRef::Microsoft(n)) if removed.contains(n)) {
            d.active = None;
        }
    })?;
    match removed.as_slice() {
        [] => println!("[!] No Microsoft account is signed in."),
        [one] => println!("[+] Signed out of {one}."),
        many => println!("[+] Signed out of {} Microsoft accounts.", many.len()),
    }
    Ok(())
}
