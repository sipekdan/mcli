//! Command-line interface definitions.
//!
//! This module only describes user input. Command behavior lives in
//! `crate::commands`.

use crate::core::loader::Loader;
use clap::builder::PossibleValue;
use clap::{Args, Parser, Subcommand, ValueEnum};
use std::path::PathBuf;

const AFTER_HELP: &str = "\
Everything is launched through a profile. A profile has a name, a game
version (optionally with a mod loader) and its own game folder, so you
always know where worlds, mods and settings are kept.

Quick start:
  mcli account login                          # Microsoft account
  mcli account add Steve                      # or an offline account
  mcli profile create Survival --version 1.21.1
  mcli run Survival

Modded:
  mcli profile create Pack --version 1.21.1 --loader fabric --memory 6G
  mcli mods add Pack ~/Downloads/sodium.jar
  mcli run Pack";

#[derive(Parser)]
#[command(
    name = "mcli",
    version,
    about = "Minimalist command-line Minecraft launcher",
    after_help = AFTER_HELP
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Subcommand)]
pub enum Commands {
    /// Launch a profile
    Run(RunArgs),
    /// Create, change and list profiles
    #[command(subcommand, alias = "profiles")]
    Profile(ProfileAction),
    /// List, add, turn on/off and remove a profile's mods
    #[command(subcommand, alias = "mod")]
    Mods(ModsAction),
    /// Microsoft and offline accounts
    #[command(subcommand, alias = "accounts")]
    Account(AccountAction),
    /// Game versions and mod loaders (list, install, uninstall)
    #[command(subcommand, alias = "versions")]
    Version(VersionAction),
    /// Re-hash a profile's (or version's) files against the official checksums and repair damaged ones
    Verify {
        /// Profile name or version id
        target: String,
    },
    /// Show or change the defaults for new profiles
    Settings {
        /// Memory for new profiles, e.g. 4G
        #[arg(long, value_name = "SIZE")]
        memory: Option<String>,
        /// Java for new profiles: a path, a command, or `bundled`
        #[arg(long, value_name = "PATH")]
        java: Option<String>,
    },
    /// Download the official server JAR for a version
    Server {
        /// Minecraft version (or `latest` / `snapshot`)
        version: String,
        /// Output file or folder (default: the current folder)
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
}

#[derive(Args)]
pub struct RunArgs {
    /// The profile to launch (see `mcli profile list`)
    pub profile: String,
    /// Play as this account instead of the active one
    #[arg(short, long, value_name = "NAME")]
    pub account: Option<String>,
    /// Play without signing in (a Microsoft account keeps its name and UUID)
    #[arg(long)]
    pub offline: bool,
    /// Join a server right away
    #[arg(short, long, value_name = "HOST[:PORT]")]
    pub server: Option<String>,
    /// Server port (same as HOST:PORT)
    #[arg(long, requires = "server", hide = true)]
    pub port: Option<u16>,
    /// Open a singleplayer world right away (1.20+)
    #[arg(short, long, value_name = "NAME", conflicts_with = "server")]
    pub world: Option<String>,
    /// Start the game through this command just this once, e.g. "gamemoderun" ("" = none)
    #[arg(long, value_name = "COMMAND", allow_hyphen_values = true)]
    pub wrapper: Option<String>,
    /// Prepare everything and print the launch command instead of launching
    #[arg(long)]
    pub dry_run: bool,
    /// Give the terminal back once the game has started (play time is not counted)
    #[arg(short, long)]
    pub detach: bool,
}

#[derive(Subcommand)]
pub enum ProfileAction {
    /// List all profiles
    #[command(alias = "ls")]
    List,
    /// Show everything about a profile
    #[command(alias = "info")]
    Show {
        /// Profile name
        name: String,
    },
    /// Create a profile (needs --version)
    #[command(alias = "new")]
    Create {
        /// Profile name; also the name of its game folder
        name: String,
        #[command(flatten)]
        settings: ProfileSettings,
    },
    /// Change a profile's settings
    Edit {
        /// Profile name
        name: String,
        #[command(flatten)]
        settings: ProfileSettings,
    },
    /// Copy a profile's settings to a new profile (its own, empty game folder)
    #[command(alias = "cp")]
    Copy {
        /// Profile to copy
        name: String,
        /// Default: "<name> (copy)"
        new_name: Option<String>,
    },
    /// Rename a profile (its game folder is renamed too; don't rename a running profile)
    #[command(alias = "mv")]
    Rename {
        /// Current name
        name: String,
        /// New name
        new_name: String,
    },
    /// Remove a profile (--purge also deletes its game folder with worlds and mods)
    #[command(alias = "rm", alias = "delete")]
    Remove {
        /// Profile name
        name: String,
        /// Also delete the profile's game folder (only inside the managed profiles folder)
        #[arg(long)]
        purge: bool,
    },
    /// Print a profile's game folder (e.g. `cd "$(mcli profile dir Survival)"`)
    #[command(alias = "path")]
    Dir {
        /// Profile name
        name: String,
    },
}

/// Settings for `profile create` and `profile edit`. Anything not given
/// stays as it is (or gets the default, for a new profile).
#[derive(Args, Clone, Default)]
pub struct ProfileSettings {
    /// Minecraft version: 1.21.1, `latest` or `snapshot` (a modded profile keeps its loader)
    #[arg(long)]
    pub version: Option<String>,
    /// Mod loader; `vanilla` removes it
    #[arg(long, value_enum)]
    pub loader: Option<Loader>,
    /// Mod loader version (default: the installed one, else recommended/latest stable)
    #[arg(long, value_name = "VERSION")]
    pub loader_version: Option<String>,
    /// Max memory, e.g. 4G or 6144M (changes -Xmx, keeps the other JVM arguments)
    #[arg(long, value_name = "SIZE")]
    pub memory: Option<String>,
    /// All JVM arguments, e.g. "-Xmx4G -XX:+UseG1GC" (replaces them)
    #[arg(long, value_name = "ARGS", allow_hyphen_values = true)]
    pub jvm_args: Option<String>,
    /// Java to run the game with: a path, a command, or `bundled` (downloaded automatically)
    #[arg(long, alias = "java-bin", value_name = "PATH")]
    pub java: Option<String>,
    /// Game folder (worlds, mods, options); `default` = the managed folder named after the profile
    #[arg(long, value_name = "PATH")]
    pub game_dir: Option<String>,
    /// Window width in pixels, or `auto`
    #[arg(long, value_name = "PX")]
    pub width: Option<String>,
    /// Window height in pixels, or `auto`
    #[arg(long, value_name = "PX")]
    pub height: Option<String>,
    /// Start in fullscreen
    #[arg(long, overrides_with = "no_fullscreen")]
    pub fullscreen: bool,
    /// Start in a window
    #[arg(long, overrides_with = "fullscreen")]
    pub no_fullscreen: bool,
    /// Command to start the game through, e.g. "gamescope -f --" or "prime-run" ("" = none)
    #[arg(long, value_name = "COMMAND", allow_hyphen_values = true)]
    pub wrapper: Option<String>,
    /// Group shown in the profile list; "" = none
    #[arg(long, value_name = "NAME")]
    pub group: Option<String>,
}

#[derive(Subcommand)]
pub enum ModsAction {
    /// List the mods in a profile's mods folder
    #[command(alias = "ls")]
    List { profile: String },
    /// Copy mod files into a profile's mods folder
    Add {
        profile: String,
        #[arg(required = true)]
        files: Vec<PathBuf>,
    },
    /// Turn mods on (by file name, mod id or name)
    #[command(alias = "on")]
    Enable {
        profile: String,
        #[arg(required_unless_present = "all")]
        mods: Vec<String>,
        /// Every mod in the folder
        #[arg(long, conflicts_with = "mods")]
        all: bool,
    },
    /// Turn mods off without deleting them (renamed to .jar.disabled)
    #[command(alias = "off")]
    Disable {
        profile: String,
        #[arg(required_unless_present = "all")]
        mods: Vec<String>,
        /// Every mod in the folder
        #[arg(long, conflicts_with = "mods")]
        all: bool,
    },
    /// Delete mod files
    #[command(alias = "rm")]
    Remove {
        profile: String,
        #[arg(required = true)]
        mods: Vec<String>,
    },
}

#[derive(Subcommand)]
pub enum AccountAction {
    /// List Microsoft and offline accounts (* = the one you play as)
    #[command(alias = "ls")]
    List,
    /// Sign in with a Microsoft account (device code)
    Login,
    /// Add an offline account
    Add {
        /// Username: 1-16 letters, digits or _
        name: String,
        /// UUID to use (default: the one vanilla derives from the name)
        #[arg(long)]
        uuid: Option<String>,
    },
    /// Choose the account to play as
    #[command(alias = "use")]
    Switch {
        name: String,
        /// Pick the offline account when a Microsoft account has the same name
        #[arg(long)]
        offline: bool,
    },
    /// Remove an account (Microsoft accounts: forget its sign-in)
    #[command(alias = "rm")]
    Remove {
        name: String,
        /// Pick the offline account when a Microsoft account has the same name
        #[arg(long)]
        offline: bool,
    },
    /// Sign out of the active Microsoft account (or --all)
    Logout {
        /// Remove all Microsoft accounts
        #[arg(long)]
        all: bool,
    },
}

#[derive(Subcommand)]
pub enum VersionAction {
    /// List installed and available Minecraft versions
    #[command(alias = "ls")]
    List {
        /// Include snapshots
        #[arg(long)]
        snapshots: bool,
        /// Only show installed versions
        #[arg(long)]
        local: bool,
    },
    /// Download a version (and Java) without launching
    Install {
        /// Minecraft version (or `latest` / `snapshot`)
        version: String,
        /// Also install a mod loader
        #[arg(long, value_enum)]
        loader: Option<Loader>,
        /// Specific loader version (default: recommended/latest stable)
        #[arg(long, requires = "loader", value_name = "VERSION")]
        loader_version: Option<String>,
    },
    /// List the versions of a mod loader for a Minecraft version
    Loaders {
        #[arg(value_enum)]
        loader: Loader,
        version: String,
        /// Include unstable builds and show every version
        #[arg(long)]
        all: bool,
    },
    /// Remove an installed version to free disk space
    #[command(alias = "rm")]
    Uninstall { version: String },
    /// Download the official server JAR for a version
    Server {
        version: String,
        /// Output file or folder (default: the current folder)
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
}

impl ValueEnum for Loader {
    fn value_variants<'a>() -> &'a [Self] {
        &Loader::ALL
    }

    fn to_possible_value(&self) -> Option<PossibleValue> {
        Some(PossibleValue::new(match self {
            Loader::Vanilla => "vanilla",
            Loader::Fabric => "fabric",
            Loader::Quilt => "quilt",
            Loader::Forge => "forge",
            Loader::Neoforge => "neoforge",
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_line_definition_is_valid() {
        use clap::CommandFactory;
        Cli::command().debug_assert();
    }

    #[test]
    fn parses_typical_command_lines() {
        let cli = Cli::try_parse_from([
            "mcli",
            "profile",
            "create",
            "Pack",
            "--version",
            "1.21.1",
            "--loader",
            "fabric",
            "--memory",
            "6G",
            "--wrapper",
            "gamescope -f --",
            "--jvm-args",
            "-XX:+UseZGC",
        ])
        .unwrap();
        let Commands::Profile(ProfileAction::Create { name, settings }) = cli.command else {
            panic!("wrong command");
        };
        assert_eq!(name, "Pack");
        assert_eq!(settings.loader, Some(Loader::Fabric));
        assert_eq!(settings.wrapper.as_deref(), Some("gamescope -f --"));
        assert_eq!(settings.jvm_args.as_deref(), Some("-XX:+UseZGC"));

        let cli =
            Cli::try_parse_from(["mcli", "run", "Pack", "-s", "example.org:25566", "-d"]).unwrap();
        let Commands::Run(run) = cli.command else {
            panic!("wrong command");
        };
        assert_eq!(run.server.as_deref(), Some("example.org:25566"));
        assert!(run.detach);

        assert!(
            Cli::try_parse_from(["mcli", "run"]).is_err(),
            "a profile is required"
        );
        assert!(
            Cli::try_parse_from(["mcli", "run", "P", "--world", "W", "--server", "S"]).is_err()
        );
        assert!(Cli::try_parse_from(["mcli", "mods", "enable", "P"]).is_err());
        assert!(Cli::try_parse_from(["mcli", "mods", "disable", "P", "--all"]).is_ok());
    }
}
