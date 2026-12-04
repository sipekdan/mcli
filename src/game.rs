//! A running game: stream its console output to the terminal, stop it on
//! Ctrl+C, and clean up after a crash.

use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Child, ExitStatus};
use std::time::Duration;

/// How a watched game ended.
pub enum Ended {
    Exited(ExitStatus),
    /// Stopped with Ctrl+C.
    Stopped,
}

/// Wait for `child` to exit, printing what it writes to `console_log`.
/// Ctrl+C stops the game and everything it started (e.g. a wrapper).
pub async fn watch(child: &mut Child, console_log: PathBuf) -> std::io::Result<Ended> {
    let mut tail = ConsoleTail::new(console_log);
    let mut tick = tokio::time::interval(Duration::from_millis(200));
    let ctrl_c = tokio::signal::ctrl_c();
    tokio::pin!(ctrl_c);
    let mut stopping = false;
    loop {
        tokio::select! {
            _ = tick.tick() => {}
            _ = &mut ctrl_c, if !stopping => {
                stopping = true;
                println!("\n[!] Stopping the game...");
                kill_game(child);
            }
        }
        for line in tail.read_new() {
            println!("{line}");
        }
        if let Some(status) = child.try_wait()? {
            for line in tail.read_new() {
                println!("{line}");
            }
            return Ok(if stopping {
                Ended::Stopped
            } else {
                Ended::Exited(status)
            });
        }
    }
}

/// Stop the game and everything it started: a wrapper such as gamescope runs
/// Java as its own child. The game has a process group of its own
/// (`Prepared::spawn`), whose id is the child's pid.
pub fn kill_game(child: &mut Child) {
    #[cfg(unix)]
    if let Ok(group) = libc::pid_t::try_from(child.id()) {
        // SAFETY: a plain kill(2). The child is not reaped yet, so its pid
        // (the group id) cannot have been reused.
        unsafe {
            libc::kill(-group, libc::SIGKILL);
        }
    }
    let _ = child.kill();
}

/// Old Minecraft (before 1.6) writes `music:0.0` and `sound:0.0` to
/// `options.txt` while it starts its sound system, and saves the real volumes
/// again only once that succeeds. A game killed or crashed in between stays
/// silent for good: with both volumes at 0 it never starts sound again. So
/// the volumes are noted before launch and put back after an unclean exit.
pub struct SavedVolumes {
    path: PathBuf,
    music: String,
    sound: String,
}

impl SavedVolumes {
    /// `None` when there is nothing to protect (no file, a newer options
    /// format, or both volumes already muted).
    pub fn read(game_dir: &Path) -> Option<Self> {
        let path = game_dir.join("options.txt");
        let (music, sound) = old_volumes(&std::fs::read_to_string(&path).ok()?)?;
        if is_zero(&music) && is_zero(&sound) {
            return None;
        }
        Some(Self { path, music, sound })
    }

    /// Writes the noted volumes back if both are 0 now; `Ok(true)` if it did.
    pub fn restore_if_zeroed(&self) -> std::io::Result<bool> {
        let text = std::fs::read_to_string(&self.path)?;
        match old_volumes(&text) {
            Some((music, sound)) if is_zero(&music) && is_zero(&sound) => {}
            _ => return Ok(false),
        }
        let fixed: String = text
            .split_inclusive('\n')
            .map(|line| {
                let body = line.trim_end_matches(['\r', '\n']);
                let eol = &line[body.len()..];
                if body.starts_with("music:") {
                    format!("music:{}{eol}", self.music)
                } else if body.starts_with("sound:") {
                    format!("sound:{}{eol}", self.sound)
                } else {
                    line.to_string()
                }
            })
            .collect();
        std::fs::write(&self.path, fixed)?;
        Ok(true)
    }
}

/// The `music:` and `sound:` values of a pre-1.6 `options.txt`.
fn old_volumes(text: &str) -> Option<(String, String)> {
    let (mut music, mut sound) = (None, None);
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if let Some(v) = line.strip_prefix("music:") {
            music = Some(v.to_string());
        } else if let Some(v) = line.strip_prefix("sound:") {
            sound = Some(v.to_string());
        }
    }
    Some((music?, sound?))
}

fn is_zero(value: &str) -> bool {
    value.trim().parse::<f32>().is_ok_and(|v| v == 0.0)
}

/// Reads lines appended to the game's console file.
struct ConsoleTail {
    path: PathBuf,
    offset: u64,
    partial: String,
}

impl ConsoleTail {
    fn new(path: PathBuf) -> Self {
        Self {
            path,
            offset: 0,
            partial: String::new(),
        }
    }

    fn read_new(&mut self) -> Vec<String> {
        let Ok(mut file) = std::fs::File::open(&self.path) else {
            return Vec::new();
        };
        if file.seek(SeekFrom::Start(self.offset)).is_err() {
            return Vec::new();
        }
        let mut bytes = Vec::new();
        if file.read_to_end(&mut bytes).is_err() {
            return Vec::new();
        }
        self.offset += bytes.len() as u64;
        self.partial.push_str(&String::from_utf8_lossy(&bytes));
        let mut lines: Vec<String> = Vec::new();
        while let Some(pos) = self.partial.find('\n') {
            let line: String = self.partial.drain(..=pos).collect();
            lines.push(line.trim_end().to_string());
        }
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn console_tail_returns_complete_new_lines() {
        let path = std::env::temp_dir().join(format!("mcli-tail-{}.log", std::process::id()));
        std::fs::write(&path, "one\ntw").unwrap();
        let mut tail = ConsoleTail::new(path.clone());
        assert_eq!(tail.read_new(), ["one"]);
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        write!(f, "o\nthree\n").unwrap();
        assert_eq!(tail.read_new(), ["two", "three"]);
        assert!(tail.read_new().is_empty());
        std::fs::remove_file(path).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn watches_a_game_until_it_exits() {
        use crate::core::launcher::Prepared;
        let dir = std::env::temp_dir().join(format!("mcli-game-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut prepared = Prepared::for_test("sh", &["-c", "echo started; exit 3"], &dir);
        let mut child = prepared.spawn().unwrap();
        match watch(&mut child, prepared.console_log()).await.unwrap() {
            Ended::Exited(status) => assert_eq!(status.code(), Some(3)),
            Ended::Stopped => panic!("not stopped"),
        }
        assert_eq!(
            std::fs::read_to_string(prepared.console_log()).unwrap(),
            "started\n"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn stopping_a_wrapped_game_stops_the_game_too() {
        use crate::core::launcher::Prepared;
        use std::time::Instant;
        let dir = std::env::temp_dir().join(format!("mcli-wrapstop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // Like gamescope: the wrapper runs "java" (here `sleep`) as a child.
        let mut prepared = Prepared::for_test("sleep", &["30"], &dir);
        prepared.set_wrapper(
            ["sh", "-c", r#""$@" & echo $! > game.pid; wait"#, "sh"]
                .map(String::from)
                .to_vec(),
        );
        let mut child = prepared.spawn().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let pid_file = dir.join("game.pid");
        let pid = loop {
            if let Ok(pid) = std::fs::read_to_string(&pid_file)
                && let Ok(pid) = pid.trim().parse::<u32>()
            {
                break pid;
            }
            assert!(Instant::now() < deadline, "the wrapped game did not start");
            std::thread::sleep(Duration::from_millis(20));
        };
        kill_game(&mut child);
        let _ = child.wait();
        // Gone, or a zombie waiting for init to reap it.
        let alive = || {
            std::fs::read_to_string(format!("/proc/{pid}/stat"))
                .is_ok_and(|stat| !stat.contains(") Z "))
        };
        while alive() {
            assert!(Instant::now() < deadline, "the game outlived its wrapper");
            std::thread::sleep(Duration::from_millis(20));
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn restores_volumes_zeroed_by_an_old_game() {
        let dir = std::env::temp_dir().join(format!("mcli-volumes-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let options = dir.join("options.txt");
        std::fs::write(&options, "music:0.5\r\nsound:1.0\r\nfov:0.0\r\n").unwrap();
        let saved = SavedVolumes::read(&dir).unwrap();
        std::fs::write(&options, "music:0.0\r\nsound:0.0\r\nfov:0.0\r\n").unwrap();
        assert!(saved.restore_if_zeroed().unwrap());
        assert_eq!(
            std::fs::read_to_string(&options).unwrap(),
            "music:0.5\r\nsound:1.0\r\nfov:0.0\r\n"
        );
        std::fs::write(&options, "music:0.0\nsound:0.3\n").unwrap();
        assert!(!saved.restore_if_zeroed().unwrap());
        std::fs::write(&options, "soundCategory_master:1.0\n").unwrap();
        assert!(SavedVolumes::read(&dir).is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
