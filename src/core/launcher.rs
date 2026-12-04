//! The launch pipeline: resolve a version, fetch its files, assemble Java
//! arguments, and start the game process.

use crate::core::arguments::{self, LaunchInputs, QuickPlay, declares_feature};
use crate::core::assets::sync_assets;
use crate::core::auth::get_auth;
use crate::core::config::{CLASSPATH_SEP, DEFAULT_JVM_ARGS, Paths, Result};
use crate::core::files::{
    GamePlan, Kind, fetch_missing, is_own_launch_jar, launch_jar_marker, plan_game_files, same_file,
};
use crate::core::http::{extract_natives, file_sha1};
use crate::core::profile::load_profiles_checked;
use crate::core::report::say;
use crate::core::runtime::ensure_java;
use crate::core::version::{resolve_alias, resolve_blueprint};
use reqwest::Client;
use serde_json::Value;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

pub struct GameFiles {
    pub classpath: String,
    pub natives_dir: PathBuf,
    pub game_assets: PathBuf,
    pub log_argument: Option<String>,
}

/// Give a child version its own client jar (see `files::plan_game_files`).
/// A hard link costs no disk space; fall back to copying across devices.
///
/// A jar mcli made is marked (`files::launch_jar_marker`) and replaced
/// once it no longer matches the parent (a repaired parent jar is a new
/// file, so an old link keeps the old bytes). An unmarked jar is the
/// version's own and is never touched.
fn link_launch_jar(plan: &GamePlan) -> Result<()> {
    let (launch, parent) = (&plan.launch_jar, &plan.parent_jar);
    if launch == parent {
        return Ok(());
    }
    let marker = launch_jar_marker(launch);
    if launch.exists() {
        // Without a parent jar there is nothing to compare with or link to.
        if !parent.exists() || !is_own_launch_jar(launch, parent)? {
            return Ok(());
        }
        if same_file(launch, parent) || same_bytes(launch, parent)? {
            return Ok(());
        }
        fs::remove_file(launch)?;
    }
    if let Some(dir) = launch.parent() {
        fs::create_dir_all(dir)?;
    }
    if fs::hard_link(parent, launch).is_err() {
        fs::copy(parent, launch)?;
    }
    fs::write(&marker, "")?;
    Ok(())
}

fn same_bytes(a: &Path, b: &Path) -> Result<bool> {
    Ok(fs::metadata(a)?.len() == fs::metadata(b)?.len() && file_sha1(a)? == file_sha1(b)?)
}

/// Download whatever is missing or the wrong size, extract natives, and
/// return what the launch needs.
pub async fn download_game_files(
    client: &Client,
    paths: &Paths,
    blueprint: &Value,
    game_dir: Option<&Path>,
) -> Result<GameFiles> {
    let plan = plan_game_files(paths, blueprint)?;
    fetch_missing(client, &plan.files, "libraries").await?;
    link_launch_jar(&plan)?;

    // Pre-1.19 natives come as archives. Re-extracting the few small files
    // each launch keeps the directory in sync with the verified archives.
    let archives: Vec<&Path> = plan
        .files
        .iter()
        .filter(|e| e.kind == Kind::Native)
        .map(|e| e.path.as_path())
        .collect();
    extract_natives(&archives, &plan.natives_dir)?;

    let mut classpath: Vec<String> = plan
        .classpath
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    classpath.push(plan.launch_jar.to_string_lossy().into_owned());

    let game_assets = sync_assets(client, paths, blueprint, game_dir).await?;
    Ok(GameFiles {
        classpath: classpath.join(CLASSPATH_SEP),
        natives_dir: plan.natives_dir,
        game_assets,
        log_argument: plan.log_argument,
    })
}

/// The UUID vanilla Minecraft derives for offline players:
/// a version-3 UUID of `OfflinePlayer:<name>`.
pub fn offline_uuid(username: &str) -> String {
    let mut bytes = md5::compute(format!("OfflinePlayer:{username}")).0;
    bytes[6] = (bytes[6] & 0x0f) | 0x30;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Split `host:port`, `[ipv6]:port` (or a bare host + the separate
/// `--port`). The host comes back without brackets.
fn server_address(server: &str, port: &str) -> (String, String) {
    if let Some(rest) = server.strip_prefix('[')
        && let Some((host, tail)) = rest.split_once(']')
    {
        let p = tail
            .strip_prefix(':')
            .filter(|p| p.parse::<u16>().is_ok())
            .unwrap_or(port);
        return (host.to_string(), p.to_string());
    }
    match server.rsplit_once(':') {
        Some((host, p)) if !host.contains(':') && p.parse::<u16>().is_ok() => {
            (host.to_string(), p.to_string())
        }
        _ => (server.to_string(), port.to_string()),
    }
}

/// JVM options chosen by the user, or the version's recommended defaults
/// when the profile still uses mcli's stock arguments.
fn user_jvm_args(
    profile_args: &str,
    blueprint: &Value,
    inputs: &LaunchInputs,
) -> Result<Vec<String>> {
    if profile_args.trim() == DEFAULT_JVM_ARGS.trim()
        && let Some(defaults) = blueprint["arguments"].get("default-user-jvm")
    {
        let mut missing = BTreeSet::new();
        let mut args = arguments::collect(
            defaults,
            &inputs.placeholder_values(),
            &inputs.features(),
            &mut missing,
        );
        arguments::check_missing(&missing)?;
        args.extend(
            [
                "-Dfile.encoding=UTF-8",
                "-Dsun.stdout.encoding=UTF-8",
                "-Dsun.stderr.encoding=UTF-8",
            ]
            .map(String::from),
        );
        return Ok(args);
    }
    Ok(profile_args.split_whitespace().map(String::from).collect())
}

/// Split a command line into words like a shell does, without running one:
/// whitespace separates words, `'…'` is literal, `"…"` allows `\"` and
/// `\\`, and a backslash outside quotes escapes the next character.
pub fn split_command(line: &str) -> std::result::Result<Vec<String>, String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut in_word = false;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            c if c.is_whitespace() => {
                if in_word {
                    words.push(std::mem::take(&mut word));
                    in_word = false;
                }
            }
            '\'' => {
                in_word = true;
                loop {
                    match chars.next() {
                        Some('\'') => break,
                        Some(c) => word.push(c),
                        None => return Err("A ' quote is not closed.".into()),
                    }
                }
            }
            '"' => {
                in_word = true;
                loop {
                    match chars.next() {
                        Some('"') => break,
                        Some('\\') => match chars.next() {
                            Some(c @ ('"' | '\\')) => word.push(c),
                            Some(c) => {
                                word.push('\\');
                                word.push(c);
                            }
                            None => return Err("A \" quote is not closed.".into()),
                        },
                        Some(c) => word.push(c),
                        None => return Err("A \" quote is not closed.".into()),
                    }
                }
            }
            '\\' => {
                in_word = true;
                match chars.next() {
                    Some(c) => word.push(c),
                    None => word.push('\\'),
                }
            }
            c => {
                in_word = true;
                word.push(c);
            }
        }
    }
    if in_word {
        words.push(word);
    }
    Ok(words)
}

fn shell_quote(arg: &str) -> String {
    if !arg.is_empty()
        && arg
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./:=+,@%".contains(c))
    {
        arg.to_string()
    } else {
        format!("'{}'", arg.replace('\'', r"'\''"))
    }
}

/// Who the game is launched as.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Identity {
    /// A saved Microsoft account (by Minecraft username); its session is
    /// refreshed if needed.
    Microsoft(String),
    /// Offline play: no authentication. An empty or `0` UUID means the one
    /// vanilla derives from the name.
    Offline { username: String, uuid: String },
}

#[derive(Clone, Debug, Default)]
pub struct LaunchOptions {
    /// Auto-connect to a server (`host` or `host:port`).
    pub server: Option<String>,
    pub world: Option<String>,
}

/// A fully prepared launch: every file is present and the command is built.
#[derive(Clone, Debug)]
pub struct Prepared {
    pub java: String,
    pub args: Vec<String>,
    pub game_dir: PathBuf,
    pub version: String,
    pub username: String,
    /// Kept out of [`Prepared::command_line`].
    access_token: String,
    /// Chosen by [`Prepared::spawn`].
    console_log: PathBuf,
    /// A program (with its arguments) the game is started through, e.g.
    /// `gamescope -f --`; empty: Java is started directly.
    wrapper: Vec<String>,
}

impl Prepared {
    /// Start the game through `wrapper` (see [`split_command`]).
    pub fn set_wrapper(&mut self, wrapper: Vec<String>) {
        self.wrapper = wrapper;
    }

    /// The command as a shell line, with the access token redacted.
    pub fn command_line(&self) -> String {
        self.wrapper
            .iter()
            .map(String::as_str)
            .chain(std::iter::once(self.java.as_str()))
            .chain(self.args.iter().map(String::as_str))
            .map(|a| {
                // Old versions pass the token inside `token:<token>:<uuid>`.
                let hidden = self.access_token.len() > 1 && a.contains(&self.access_token);
                if hidden && a == self.access_token {
                    "<access-token>".to_string()
                } else if hidden {
                    shell_quote(&a.replace(&self.access_token, "<access-token>"))
                } else {
                    shell_quote(a)
                }
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// Where the game's console output goes.
    pub fn console_log(&self) -> PathBuf {
        self.console_log.clone()
    }

    /// Start the game. Its output goes to [`Prepared::console_log`] and it
    /// runs in its own process group, so it keeps running if the launcher
    /// closes (`mcli run` tails the file to the terminal).
    ///
    /// Each running game keeps a lock on its console file (the game holds an
    /// inherited handle), so a second game in the same folder picks
    /// `mcli-console-2.log` and so on instead of truncating the first one's.
    pub fn spawn(&mut self) -> Result<std::process::Child> {
        let dir = self.game_dir.join("logs");
        fs::create_dir_all(&dir)?;
        let mut chosen = None;
        for n in 1..=16 {
            let path = if n == 1 {
                dir.join("mcli-console.log")
            } else {
                dir.join(format!("mcli-console-{n}.log"))
            };
            let file = fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(false)
                .open(&path)?;
            if file.try_lock().is_ok() {
                // Readers (the console tail) must still get in on Windows.
                file.unlock()?;
                if file.try_lock_shared().is_ok() {
                    file.set_len(0)?;
                    chosen = Some((path, file));
                    break;
                }
            }
        }
        let (log_path, log) = chosen.ok_or("Too many games are running in this folder")?;
        self.console_log = log_path;
        let mut cmd = match self.wrapper.split_first() {
            Some((program, wrapper_args)) => {
                let mut cmd = Command::new(program);
                cmd.args(wrapper_args).arg(&self.java);
                cmd
            }
            None => Command::new(&self.java),
        };
        cmd.args(&self.args)
            .current_dir(&self.game_dir)
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log);
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const DETACHED_PROCESS: u32 = 0x0000_0008;
            const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
            cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
        }
        cmd.spawn().map_err(|e| match self.wrapper.first() {
            Some(program) => format!("Could not start the wrapper command ({program}): {e}").into(),
            None => format!("Could not start Java ({}): {e}", self.java).into(),
        })
    }
}

#[cfg(test)]
impl Prepared {
    pub fn for_test(program: &str, args: &[&str], game_dir: &Path) -> Self {
        Self {
            java: program.into(),
            args: args.iter().map(|a| a.to_string()).collect(),
            game_dir: game_dir.to_path_buf(),
            version: "test".into(),
            username: "Tester".into(),
            access_token: "secret-token".into(),
            console_log: game_dir.join("logs").join("mcli-console.log"),
            wrapper: Vec::new(),
        }
    }
}

/// Everything `mcli run` does before starting Java: resolve the version,
/// authenticate, download missing files and Java, and build the arguments.
pub async fn prepare(
    client: &Client,
    paths: &Paths,
    profile_name: &str,
    identity: &Identity,
    options: &LaunchOptions,
) -> Result<Prepared> {
    let started = Instant::now();
    crate::core::config::validate_id(profile_name)?;
    let profiles = load_profiles_checked(paths)?;
    let current_profile = profiles
        .get(profile_name)
        .cloned()
        .ok_or_else(|| format!("Profile '{profile_name}' does not exist"))?;

    let target_version = resolve_alias(client, paths, &current_profile.version).await?;
    let bp = resolve_blueprint(client, paths, &target_version).await?;

    let (username, uuid, access_token, user_type) = match identity {
        Identity::Microsoft(account) => {
            let auth = get_auth(client, paths, Some(account))
                .await
                .ok_or_else(|| {
                    format!(
                        "No valid Minecraft session for '{account}'. Sign in again with \
                     'mcli account login', or play offline with --offline."
                    )
                })?;
            (auth.username, auth.uuid, auth.access_token, "msa")
        }
        Identity::Offline { username, uuid } => {
            let uuid = if uuid.is_empty() || uuid == "0" {
                offline_uuid(username)
            } else {
                uuid.clone()
            };
            (username.clone(), uuid, "0".to_string(), "legacy")
        }
    };
    let online = matches!(identity, Identity::Microsoft(_));

    say!(
        "Profile: {} | Version: {} | User: {} ({})",
        profile_name,
        target_version,
        username,
        if online { "Microsoft" } else { "Offline" }
    );

    let game_dir = PathBuf::from(&current_profile.game_dir);
    fs::create_dir_all(&game_dir)?;

    let game_files = download_game_files(client, paths, &bp, Some(&game_dir)).await?;
    fs::create_dir_all(&game_files.natives_dir)?;
    let java_exe = ensure_java(client, paths, &bp, Some(&current_profile.java_bin)).await?;

    let fullscreen = current_profile.fullscreen;
    let resolution = (!fullscreen
        && current_profile.width != "auto"
        && current_profile.height != "auto")
        .then(|| {
            (
                current_profile.width.clone(),
                current_profile.height.clone(),
            )
        });

    // Prefer the version's own quick-play arguments (1.20+); older versions
    // only understand the legacy `--server`/`--port` pair.
    let mut extra_game_args: Vec<String> = Vec::new();
    let quick_play = if let Some(world) = &options.world {
        if !declares_feature(&bp, "is_quick_play_singleplayer") {
            return Err(format!(
                "Opening a world directly needs Minecraft 1.20 or newer ({target_version} has no quick play)"
            )
            .into());
        }
        Some(QuickPlay::Singleplayer(world.clone()))
    } else if let Some(server) = &options.server {
        let (host, port) = server_address(server, "25565");
        if declares_feature(&bp, "is_quick_play_multiplayer") {
            // An IPv6 host needs brackets before the port.
            let host = if host.contains(':') {
                format!("[{host}]")
            } else {
                host
            };
            Some(QuickPlay::Multiplayer(format!("{host}:{port}")))
        } else {
            extra_game_args.extend(["--server".into(), host, "--port".into(), port]);
            None
        }
    } else {
        None
    };
    if let Some((w, h)) = &resolution
        && !declares_feature(&bp, "has_custom_resolution")
    {
        extra_game_args.extend(["--width".into(), w.clone(), "--height".into(), h.clone()]);
    }
    if fullscreen {
        extra_game_args.push("--fullscreen".into());
    }

    let asset_index = bp["assetIndex"]["id"]
        .as_str()
        .or_else(|| bp["assets"].as_str())
        .unwrap_or("legacy")
        .to_string();
    let inputs = LaunchInputs {
        username: username.clone(),
        uuid,
        access_token: access_token.clone(),
        user_type: user_type.to_string(),
        // Only used for telemetry by the game; mcli deliberately sends none.
        xuid: "0".to_string(),
        client_id: "0".to_string(),
        version_name: target_version.clone(),
        version_type: bp["type"].as_str().unwrap_or("release").to_string(),
        game_dir: game_dir.clone(),
        assets_root: paths.assets.clone(),
        game_assets: game_files.game_assets,
        asset_index,
        natives_dir: game_files.natives_dir,
        library_dir: paths.libraries.clone(),
        classpath: game_files.classpath,
        resolution,
        quick_play,
        demo: false,
    };
    let launch_args = arguments::build(&bp, &inputs)?;

    let mut all_args: Vec<String> = user_jvm_args(&current_profile.jvm_args, &bp, &inputs)?;
    // Mojang's log4j configuration (includes security fixes for old versions).
    all_args.extend(game_files.log_argument);
    all_args.extend(launch_args.jvm);
    all_args.push(
        bp["mainClass"]
            .as_str()
            .ok_or("Version metadata has no mainClass")?
            .to_string(),
    );
    all_args.extend(launch_args.game);
    all_args.extend(extra_game_args);

    say!(
        "Ready to launch Minecraft {} ({:.2}s)",
        target_version,
        started.elapsed().as_secs_f64()
    );
    Ok(Prepared {
        java: java_exe,
        args: all_args,
        console_log: game_dir.join("logs").join("mcli-console.log"),
        wrapper: Vec::new(),
        game_dir,
        version: target_version,
        username,
        access_token,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offline_uuid_matches_vanilla() {
        // Java: UUID.nameUUIDFromBytes("OfflinePlayer:Notch".getBytes(UTF_8))
        assert_eq!(offline_uuid("Notch"), "b50ad385829d3141a2167e7d7539ba7f");
    }

    #[test]
    fn relinks_a_launch_jar_after_the_parent_is_replaced() {
        let dir = std::env::temp_dir().join(format!("mcli-link-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let plan = GamePlan {
            files: Vec::new(),
            classpath: Vec::new(),
            parent_jar: dir.join("parent.jar"),
            launch_jar: dir.join("child/child.jar"),
            natives_dir: dir.join("natives"),
            log_argument: None,
        };
        fs::write(&plan.parent_jar, "broken").unwrap();
        link_launch_jar(&plan).unwrap();
        // Repaired the way downloads do it: a new file renamed over the old.
        fs::write(dir.join("parent.part"), "good jar").unwrap();
        fs::rename(dir.join("parent.part"), &plan.parent_jar).unwrap();
        link_launch_jar(&plan).unwrap();
        assert_eq!(fs::read_to_string(&plan.launch_jar).unwrap(), "good jar");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn keeps_a_jar_the_version_brought_itself() {
        let dir = std::env::temp_dir().join(format!("mcli-ownjar-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("child")).unwrap();
        let plan = GamePlan {
            files: Vec::new(),
            classpath: Vec::new(),
            parent_jar: dir.join("parent.jar"),
            launch_jar: dir.join("child/child.jar"),
            natives_dir: dir.join("natives"),
            log_argument: None,
        };
        fs::write(&plan.parent_jar, "vanilla").unwrap();
        fs::write(&plan.launch_jar, "jar mod").unwrap();
        link_launch_jar(&plan).unwrap();
        assert_eq!(fs::read_to_string(&plan.launch_jar).unwrap(), "jar mod");
        assert!(!launch_jar_marker(&plan.launch_jar).exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn natives_already_in_place_are_not_rewritten() {
        use std::io::Write;
        let dir = std::env::temp_dir().join(format!("mcli-natives-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let archive = dir.join("natives.jar");
        let mut zip = zip::ZipWriter::new(fs::File::create(&archive).unwrap());
        let name = format!("liblwjgl{}", crate::core::config::NATIVE_EXTS[0]);
        zip.start_file(name.as_str(), zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"native code").unwrap();
        zip.finish().unwrap();

        let natives = dir.join("natives");
        extract_natives(&[archive.as_path()], &natives).unwrap();
        let out = natives.join(&name);
        // A running game holds this file open: it must stay the same file.
        let open = fs::File::open(&out).unwrap();
        let before = fs::metadata(&out).unwrap().modified().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        extract_natives(&[archive.as_path()], &natives).unwrap();
        assert_eq!(fs::metadata(&out).unwrap().modified().unwrap(), before);
        assert_eq!(fs::read_to_string(&out).unwrap(), "native code");
        drop(open);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn games_sharing_a_folder_get_their_own_console_log() {
        let dir = std::env::temp_dir().join(format!("mcli-console-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let mut first = Prepared::for_test("sh", &["-c", "echo one; sleep 5"], &dir);
        let mut second = Prepared::for_test("sh", &["-c", "echo two; sleep 5"], &dir);
        let mut a = first.spawn().unwrap();
        let mut b = second.spawn().unwrap();
        assert_ne!(first.console_log(), second.console_log());
        let deadline = Instant::now() + std::time::Duration::from_secs(5);
        while [&first, &second]
            .iter()
            .any(|p| fs::metadata(p.console_log()).map_or(0, |m| m.len()) == 0)
            && Instant::now() < deadline
        {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let _ = (a.kill(), b.kill(), a.wait(), b.wait());
        assert_eq!(fs::read_to_string(first.console_log()).unwrap(), "one\n");
        assert_eq!(fs::read_to_string(second.console_log()).unwrap(), "two\n");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn splits_wrapper_commands_like_a_shell() {
        assert_eq!(
            split_command("gamescope -w 1440 -h 1080 -S stretch -f --").unwrap(),
            [
                "gamescope",
                "-w",
                "1440",
                "-h",
                "1080",
                "-S",
                "stretch",
                "-f",
                "--"
            ]
        );
        assert_eq!(
            split_command(r#"env 'A B=1' "C=\"x\"" D\ E ''"#).unwrap(),
            ["env", "A B=1", "C=\"x\"", "D E", ""]
        );
        assert!(split_command("  ").unwrap().is_empty());
        assert!(split_command("prime-run 'oops").is_err());
    }

    #[test]
    fn a_wrapper_starts_the_game_and_shows_in_the_command() {
        let dir = std::env::temp_dir().join(format!("mcli-wrap-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let mut p = Prepared::for_test("echo", &["game"], &dir);
        p.set_wrapper(vec![
            "sh".into(),
            "-c".into(),
            r#"echo wrapped "$@""#.into(),
            "sh".into(),
        ]);
        assert!(
            p.command_line().starts_with("sh -c "),
            "{}",
            p.command_line()
        );
        let mut child = p.spawn().unwrap();
        child.wait().unwrap();
        assert_eq!(
            fs::read_to_string(p.console_log()).unwrap(),
            "wrapped echo game\n"
        );
        p.set_wrapper(vec!["no-such-wrapper".into()]);
        let error = p.spawn().unwrap_err().to_string();
        assert!(
            error.contains("wrapper command (no-such-wrapper)"),
            "{error}"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn parses_server_addresses() {
        assert_eq!(
            server_address("example.org", "25565"),
            ("example.org".into(), "25565".into())
        );
        assert_eq!(
            server_address("example.org:1234", "25565"),
            ("example.org".into(), "1234".into())
        );
        // A bare IPv6 address is not mistaken for host:port.
        assert_eq!(
            server_address("::1", "25565"),
            ("::1".into(), "25565".into())
        );
        assert_eq!(
            server_address("[2001:db8::1]:25566", "25565"),
            ("2001:db8::1".into(), "25566".into())
        );
        assert_eq!(
            server_address("[::1]", "25565"),
            ("::1".into(), "25565".into())
        );
    }

    #[test]
    fn command_line_hides_the_access_token() {
        let p = Prepared::for_test(
            "java",
            &["--accessToken", "secret-token", "-Xmx2G"],
            Path::new("."),
        );
        assert_eq!(p.command_line(), "java --accessToken <access-token> -Xmx2G");
        // Pre-1.6 versions pass `${auth_session}` = token:<token>:<uuid>.
        let old = Prepared::for_test("java", &["Alex", "token:secret-token:abc"], Path::new("."));
        assert_eq!(old.command_line(), "java Alex 'token:<access-token>:abc'");
    }

    #[test]
    fn quotes_only_when_needed() {
        assert_eq!(shell_quote("-Xmx2G"), "-Xmx2G");
        assert_eq!(
            shell_quote("-DFabricMcEmu= net.minecraft.client.main.Main "),
            "'-DFabricMcEmu= net.minecraft.client.main.Main '"
        );
        assert_eq!(shell_quote("it's"), r"'it'\''s'");
    }
}
