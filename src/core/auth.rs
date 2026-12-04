//! Microsoft device-code login, token refresh, and local account storage.

use crate::core::config::{MSA_SCOPE, Paths, Result, msa_client_id};
use crate::core::http::{get_json, post_form, post_json};
use crate::core::report::say;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::HashMap;
use std::fs;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct AuthData {
    pub username: String,
    pub uuid: String,
    pub access_token: String,
    pub refresh_token: String,
    pub expires_at: u64,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct AuthStore {
    pub active_account: Option<String>,
    pub accounts: HashMap<String, AuthData>,
}

fn now_epoch() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

/// The saved accounts for display; a damaged file shows as none. Changes
/// go through [`update_auth_store`].
pub fn load_auth_store(paths: &Paths) -> AuthStore {
    load_auth_store_checked(paths).unwrap_or_default()
}

/// The saved accounts, or an error when `auth.json` exists but cannot be
/// read (so saving never replaces it with an empty store).
fn load_auth_store_checked(paths: &Paths) -> Result<AuthStore> {
    let content = match fs::read_to_string(&paths.auth_file) {
        Ok(content) => content,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(AuthStore::default()),
        Err(e) => return Err(format!("Cannot read {}: {e}", paths.auth_file.display()).into()),
    };
    if let Ok(store) = serde_json::from_str::<AuthStore>(&content) {
        return Ok(store);
    }
    if let Ok(old_auth) = serde_json::from_str::<AuthData>(&content) {
        let mut store = AuthStore {
            active_account: Some(old_auth.username.clone()),
            ..AuthStore::default()
        };
        store.accounts.insert(old_auth.username.clone(), old_auth);
        return Ok(store);
    }
    Err(format!(
        "{} is damaged. Fix or move that file; accounts are not changed until then.",
        paths.auth_file.display()
    )
    .into())
}

pub fn save_auth_store(paths: &Paths, store: &AuthStore) -> Result<()> {
    // The file holds access and refresh tokens: private from the start.
    let text = serde_json::to_string_pretty(store)?;
    crate::core::files::write_atomic(&paths.auth_file, text.as_bytes(), true)?;
    Ok(())
}

/// Change the saved accounts: re-read the file, apply `change`, save. One
/// change at a time, so a slow token refresh cannot overwrite an account
/// added or removed meanwhile. No accounts left: the file is removed (like
/// `mcli account logout --all`).
pub fn update_auth_store<T>(paths: &Paths, change: impl FnOnce(&mut AuthStore) -> T) -> Result<T> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut store = load_auth_store_checked(paths)?;
    let out = change(&mut store);
    if store.accounts.is_empty() {
        if paths.auth_file.exists() {
            fs::remove_file(&paths.auth_file)?;
        }
    } else {
        save_auth_store(paths, &store)?;
    }
    Ok(out)
}

async fn authenticate_tokens(
    client: &Client,
    msa_token: &str,
    refresh_token: &str,
) -> Result<AuthData> {
    // Microsoft access token -> Xbox Live -> XSTS -> Minecraft access token.
    // Minecraft itself receives only the final Minecraft services token.
    say!("  -> Authenticating with Xbox Live...");
    let rps = if msa_token.starts_with("t=") {
        msa_token.to_string()
    } else {
        format!("t={}", msa_token)
    };
    let xbl_res = post_json(
        client,
        "https://user.auth.xboxlive.com/user/authenticate",
        &json!({
            "Properties": { "AuthMethod": "RPS", "SiteName": "user.auth.xboxlive.com", "RpsTicket": rps },
            "RelyingParty": "http://auth.xboxlive.com",
            "TokenType": "JWT"
        }),
    )
    .await?;

    let xbl_token = xbl_res["Token"].as_str().ok_or("Xbox Live Auth failed")?;
    let user_hash = xbl_res["DisplayClaims"]["xui"][0]["uhs"]
        .as_str()
        .ok_or("Missing uhs")?;

    say!("  -> Requesting XSTS Token...");
    let xsts_res = post_json(
        client,
        "https://xsts.auth.xboxlive.com/xsts/authorize",
        &json!({
            "Properties": { "SandboxId": "RETAIL", "UserTokens": [xbl_token] },
            "RelyingParty": "rp://api.minecraftservices.com/",
            "TokenType": "JWT"
        }),
    )
    .await?;

    let xsts_token = xsts_res["Token"].as_str().ok_or("XSTS Auth failed")?;

    say!("  -> Logging into Minecraft Services...");
    let mc_res = post_json(
        client,
        "https://api.minecraftservices.com/authentication/login_with_xbox",
        &json!({
            "identityToken": format!("XBL3.0 x={};{}", user_hash, xsts_token)
        }),
    )
    .await?;

    let mc_token = mc_res["access_token"]
        .as_str()
        .ok_or("Minecraft Auth failed")?;
    let expires_in = mc_res["expires_in"].as_u64().unwrap_or(86400);

    say!("  -> Fetching Minecraft Profile...");
    let profile_res = get_json(
        client,
        "https://api.minecraftservices.com/minecraft/profile",
        Some(mc_token),
    )
    .await?;

    Ok(AuthData {
        username: profile_res["name"]
            .as_str()
            .ok_or("Missing username")?
            .to_string(),
        uuid: profile_res["id"]
            .as_str()
            .ok_or("Account does not own Minecraft!")?
            .to_string(),
        access_token: mc_token.to_string(),
        refresh_token: refresh_token.to_string(),
        expires_at: now_epoch() + expires_in.saturating_sub(60),
    })
}

/// A pending Microsoft sign-in: the user enters `user_code` at
/// `verification_uri` while [`finish_login`] polls for the result.
#[derive(Clone, Debug)]
pub struct DeviceCode {
    pub user_code: String,
    pub verification_uri: String,
    device_code: String,
    interval: u64,
    expires_in: u64,
}

/// Step 1 of the device-code login: ask Microsoft for a code to show.
pub async fn start_login(client: &Client) -> Result<DeviceCode> {
    let client_id = msa_client_id();
    let code_res = post_form(
        client,
        "https://login.live.com/oauth20_connect.srf",
        &[
            ("client_id", client_id.as_str()),
            ("scope", MSA_SCOPE),
            ("response_type", "device_code"),
        ],
    )
    .await?;

    Ok(DeviceCode {
        device_code: code_res["device_code"]
            .as_str()
            .ok_or("Failed to get device_code")?
            .to_string(),
        user_code: code_res["user_code"]
            .as_str()
            .ok_or("Failed to get user_code")?
            .to_string(),
        verification_uri: code_res["verification_uri"]
            .as_str()
            .unwrap_or("https://microsoft.com/link")
            .to_string(),
        interval: code_res["interval"].as_u64().unwrap_or(5),
        expires_in: code_res["expires_in"].as_u64().unwrap_or(900),
    })
}

/// Step 2: wait until the user has signed in, then save the account and
/// make it the active one. Returns the Minecraft username.
pub async fn finish_login(client: &Client, paths: &Paths, code: &DeviceCode) -> Result<String> {
    let client_id = msa_client_id();
    let mut interval = code.interval.max(1);
    let deadline = now_epoch() + code.expires_in;
    say!("Waiting for you to sign in...");
    loop {
        tokio::time::sleep(Duration::from_secs(interval)).await;
        if now_epoch() > deadline {
            return Err("The sign-in code expired. Start the login again.".into());
        }
        let token_res = post_form(
            client,
            "https://login.live.com/oauth20_token.srf",
            &[
                ("client_id", client_id.as_str()),
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
                ("device_code", code.device_code.as_str()),
            ],
        )
        .await?;

        if let Some(access_token) = token_res["access_token"].as_str() {
            let refresh = token_res["refresh_token"].as_str().unwrap_or("");
            let auth_data = authenticate_tokens(client, access_token, refresh).await?;

            let user = auth_data.username.clone();
            update_auth_store(paths, |store| {
                store.active_account = Some(user.clone());
                store.accounts.insert(user.clone(), auth_data);
            })?;

            say!("[+] Successfully logged in as {}!", user);
            return Ok(user);
        }
        match token_res["error"].as_str() {
            Some("authorization_pending") => continue,
            Some("slow_down") => interval += 5,
            Some("expired_token") => {
                return Err("The sign-in code expired. Start the login again.".into());
            }
            Some("authorization_declined") => return Err("Sign-in was declined.".into()),
            _ => return Err(format!("Login failed: {}", token_res).into()),
        }
    }
}

pub async fn get_auth(
    client: &Client,
    paths: &Paths,
    target_account: Option<&str>,
) -> Option<AuthData> {
    let store = load_auth_store(paths);
    let target = target_account
        .map(|s| s.to_string())
        .or_else(|| store.active_account.clone())?;
    let auth = store.accounts.get(&target)?.clone();

    // Avoid a network request while the cached Minecraft token is still valid.
    if now_epoch() < auth.expires_at {
        return Some(auth);
    }

    if !auth.refresh_token.is_empty() {
        let client_id = msa_client_id();
        say!("[!] Refreshing Microsoft session for {}...", target);
        match post_form(
            client,
            "https://login.live.com/oauth20_token.srf",
            &[
                ("client_id", client_id.as_str()),
                ("scope", MSA_SCOPE),
                ("grant_type", "refresh_token"),
                ("refresh_token", &auth.refresh_token),
            ],
        )
        .await
        {
            // Only delete credentials when Microsoft conclusively says the
            // refresh token is invalid; transient network failures are retained.
            Ok(token_res) if token_res["error"].as_str() == Some("invalid_grant") => {
                let removed = update_auth_store(paths, |store| {
                    // Only if nobody logged in again meanwhile.
                    let stale = store
                        .accounts
                        .get(&target)
                        .is_some_and(|a| a.refresh_token == auth.refresh_token);
                    if stale {
                        store.accounts.remove(&target);
                        if store.active_account.as_deref() == Some(&target) {
                            store.active_account = first_account(store);
                        }
                    }
                });
                if let Err(error) = removed {
                    say!("[!] Could not remove expired account '{target}': {error}");
                }
                say!("[!] Session for {target} expired. Sign in again: mcli account login");
            }
            Ok(token_res) => {
                if let Some(access_token) = token_res["access_token"].as_str() {
                    let new_refresh = token_res["refresh_token"]
                        .as_str()
                        .unwrap_or(&auth.refresh_token);
                    if let Ok(new_auth) =
                        authenticate_tokens(client, access_token, new_refresh).await
                    {
                        let saved = update_auth_store(paths, |store| {
                            // An account removed during the refresh stays removed.
                            if let Some(entry) = store.accounts.get_mut(&target) {
                                *entry = new_auth.clone();
                            }
                        });
                        if let Err(error) = saved {
                            say!("[!] Could not save the refreshed session: {error}");
                        }
                        return Some(new_auth);
                    }
                }
            }
            Err(error) => say!("[!] Could not refresh session for {target}: {error}"),
        }
        say!(
            "[!] Warning: Could not refresh token for {}. Sign in again: mcli account login",
            target
        );
    }
    None
}

/// Make a saved Microsoft account the active one (`mcli account switch`).
pub fn set_active(paths: &Paths, name: &str) -> Result<()> {
    let found = update_auth_store(paths, |store| {
        let found = store.accounts.contains_key(name);
        if found {
            store.active_account = Some(name.to_string());
        }
        found
    })?;
    if !found {
        return Err(format!("Microsoft account '{name}' is not saved.").into());
    }
    Ok(())
}

/// The alphabetically first saved account.
fn first_account(store: &AuthStore) -> Option<String> {
    store.accounts.keys().min().cloned()
}

/// Forget a saved Microsoft account and its tokens.
pub fn remove_account(paths: &Paths, name: &str) -> Result<()> {
    update_auth_store(paths, |store| {
        if store.accounts.remove(name).is_some() && store.active_account.as_deref() == Some(name) {
            store.active_account = first_account(store);
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account(name: &str) -> AuthData {
        AuthData {
            username: name.into(),
            uuid: format!("{name}-uuid"),
            access_token: "a".into(),
            refresh_token: "r".into(),
            expires_at: 0,
        }
    }

    #[test]
    fn switches_and_removes_microsoft_accounts() {
        let base = std::env::temp_dir().join(format!("mcli-auth-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let paths = Paths::with_base(base.clone());
        let mut store = AuthStore::default();
        store.accounts.insert("Alex".into(), account("Alex"));
        store.accounts.insert("Steve".into(), account("Steve"));
        store.active_account = Some("Steve".into());
        save_auth_store(&paths, &store).unwrap();

        set_active(&paths, "Alex").unwrap();
        assert_eq!(
            load_auth_store(&paths).active_account.as_deref(),
            Some("Alex")
        );
        assert!(set_active(&paths, "Nobody").is_err());

        remove_account(&paths, "Alex").unwrap();
        let store = load_auth_store(&paths);
        assert_eq!(store.active_account.as_deref(), Some("Steve"));
        assert_eq!(store.accounts.len(), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&paths.auth_file).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        remove_account(&paths, "Steve").unwrap();
        assert!(!paths.auth_file.exists());
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn account_changes_reread_the_file_and_keep_a_damaged_one() {
        let base = std::env::temp_dir().join(format!("mcli-auth-upd-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let paths = Paths::with_base(base.clone());
        let mut store = AuthStore::default();
        store.accounts.insert("Alex".into(), account("Alex"));
        store.accounts.insert("Steve".into(), account("Steve"));
        save_auth_store(&paths, &store).unwrap();

        // A refresh that loaded the store before Alex was removed.
        remove_account(&paths, "Alex").unwrap();
        update_auth_store(&paths, |store| {
            if let Some(entry) = store.accounts.get_mut("Alex") {
                entry.access_token = "new".into();
            }
        })
        .unwrap();
        let store = load_auth_store(&paths);
        assert!(!store.accounts.contains_key("Alex"));
        assert!(store.accounts.contains_key("Steve"));

        fs::write(&paths.auth_file, "{oops").unwrap();
        assert!(set_active(&paths, "Steve").is_err());
        assert!(remove_account(&paths, "Steve").is_err());
        assert_eq!(fs::read_to_string(&paths.auth_file).unwrap(), "{oops");
        fs::remove_dir_all(base).unwrap();
    }
}
