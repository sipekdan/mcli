# mcli

A small command-line launcher for Minecraft, written in Rust. It downloads game files and a matching Java runtime, keeps its data separate from the official launcher, and can launch with a Microsoft account or offline.

**NOT AN OFFICIAL MINECRAFT PRODUCT. NOT APPROVED BY OR ASSOCIATED WITH MOJANG OR MICROSOFT.**

**You must own a legitimate copy of Minecraft: Java Edition, or have a current entitlement that permits you to play it, to use this launcher to play. This applies to offline play too.** Offline mode does not require a saved account or sign-in; it does not grant a game license.

Data is stored in `~/.minecraft-cli` (`C:\Users\you\.minecraft-cli` on Windows). Set `MCLI_DATA_DIR` to use another folder.

## Build

Install [Rust](https://rustup.rs/), then run:

```sh
cargo build --release
```

The executable is at `target/release/mcli` (`mcli.exe` on Windows).

## Profiles first

Everything is launched through a **profile**: a name, a game version (optionally with a mod loader), and a game folder holding its worlds, mods and options. `mcli run` only launches profiles that exist. It never creates one for you or picks a folder you didn't choose, and it prints the folder it uses on every launch.

A profile's folder is `~/.minecraft-cli/profiles/<name>` unless you pick another with `--game-dir`. Renaming the profile renames that folder too.

## Quick start

```sh
# An account: sign in with Microsoft, or add an offline one
mcli account login
mcli account add Steve

# A profile, then play
mcli profile create Survival --version 1.21.1
mcli run Survival

# Modded
mcli profile create Pack --version 1.21.1 --loader fabric --memory 6G
mcli mods add Pack ~/Downloads/sodium.jar
mcli run Pack
```

No client-ID configuration is required for existing installations: the launcher defaults to its original application ID so saved sessions can refresh as before. `MCLI_CLIENT_ID` is an optional override for developers using a different authorized Microsoft application. Refresh tokens belong to the application used at sign-in; changing this override can require signing in again. Retaining the original ID for compatibility is not a claim of permission or approval to distribute a launcher under that application identity. Before public distribution, establish authorization for the application ID you use.

## Profiles

```sh
mcli profile list                     # name, version, memory, group, play time, folder
mcli profile show Survival            # every setting, mods, worlds, play time
mcli profile create Survival --version 1.21.1 --memory 4G
mcli profile edit Survival --fullscreen
mcli profile copy Survival            # settings only -> "Survival (copy)", own empty folder
mcli profile rename Survival Hardcore # also moves profiles/Survival -> profiles/Hardcore
mcli profile remove Hardcore --purge  # --purge also deletes its game folder
cd "$(mcli profile dir Survival)"     # print the game folder
```

`profile create` and `profile edit` take the same settings. Anything you leave out stays as it is (or gets the default, for a new profile):

| Option | Meaning |
|---|---|
| `--version 1.21.1` | Game version, or `latest` / `snapshot` (the profile then follows Mojang's newest). A modded profile keeps its loader when you change the version. |
| `--loader fabric` | `fabric`, `quilt`, `forge`, `neoforge`, or `vanilla` to remove the loader. |
| `--loader-version 0.16.9` | A specific loader build (default: the installed one, else recommended/latest stable). |
| `--memory 6G` | Max memory (`-Xmx`); the other JVM arguments stay. |
| `--jvm-args "..."` | All JVM arguments (replaces them). |
| `--java PATH` | A Java executable or command, or `bundled` (downloaded automatically). |
| `--game-dir PATH` | Another game folder; `default` goes back to the managed one. |
| `--width 1280 --height 720` | Window size, or `auto`. `--fullscreen` / `--no-fullscreen`. |
| `--wrapper "gamescope -f --"` | A command the game is started through, e.g. `gamemoderun`, `prime-run`, `mangohud`. `""` removes it. |
| `--group Modded` | A group shown in `profile list`. |

New profiles get the memory and Java from `mcli settings` (4 GB and the bundled Java unless changed):

```sh
mcli settings                         # show the defaults
mcli settings --memory 6G --java bundled
```

Profile names become folder names, so they must be valid everywhere: no `/ \ : * ? " < > |`, no leading dot or `-`, no trailing dot or space, no Windows device names (`CON`, `NUL`, `COM1`...), at most 64 characters, and not the same as another profile's name apart from capitals.

## Running

```sh
mcli run Survival
mcli run Survival --world "My World"          # straight into a world (1.20+)
mcli run Survival --server play.example.org   # or host:port, [ipv6]:port
mcli run Survival --account Alex              # someone else than the active account
mcli run Survival --offline                   # don't sign in (Microsoft accounts keep their name/UUID)
mcli run Survival --wrapper "prime-run"       # a wrapper just this once ("" = none)
mcli run Survival --detach                    # give the terminal back
mcli run Survival --dry-run                   # print the command (wrapper included, token hidden)
```

The first launch downloads the game, libraries, assets and Java. The game's output streams into the terminal and is also written to `<game folder>/logs/mcli-console.log`. **Ctrl+C stops the game**, along with anything its wrapper started. When the game closes, mcli adds the session to the profile's play time. A crash is reported with where to look, and mcli suggests `mcli verify`.

With `--detach` the game keeps running on its own and its output only goes to the log file. Play time is not counted in that case.

If a modded profile's loader version was uninstalled, `run` installs the same one again first.

Very old versions (before 1.6) set the music and sound volume to 0 while starting their sound system. If such a game crashes or is stopped at that moment, it stays silent for good, so mcli puts the volumes back afterwards.

## Mods

```sh
mcli mods list Pack                    # name, version, loader, file; flags mods for another loader
mcli mods add Pack ~/Downloads/*.jar   # copies into the profile's mods folder
mcli mods disable Pack sodium          # by file name, mod id or name (renamed to .jar.disabled)
mcli mods enable Pack --all
mcli mods remove Pack "Just Enough Items"
```

Mod details come from `fabric.mod.json`, `quilt.mod.json`, `mods.toml` / `neoforge.mods.toml` or `mcmod.info` inside the jar. Turned-off mods are renamed to `.jar.disabled`, the convention Prism Launcher and MultiMC use.

## Accounts

```sh
mcli account list                # * marks the account 'mcli run' uses
mcli account login               # Microsoft (device code)
mcli account add Alex            # offline: 1-16 letters, digits or _
mcli account add Alex --uuid 0123...   # with a UUID of your choice
mcli account switch Alex         # play as Alex from now on
mcli account remove Alex
mcli account logout [--all]      # sign out of the active (or every) Microsoft account
```

Offline players get the same UUID vanilla derives from the name (`OfflinePlayer:<name>`) unless one is set. mcli sends `0` for the telemetry-only `--xuid`/`--clientId` arguments. Online authentication failures stop the launch rather than silently switching to offline play; use `--offline` for that.

## Versions and mod loaders

```sh
mcli version list [--snapshots] [--local]   # installed versions show which profiles use them
mcli version install 1.21.1 [--loader quilt]
mcli version loaders neoforge 1.21.1 [--all]
mcli version uninstall 1.21.1
mcli server 1.21.1 -o server.jar            # official server JAR
mcli verify Survival                        # full corruption check + repair
```

Fabric, Quilt, Forge and NeoForge are supported. A loader is installed as an ordinary version (e.g. `fabric-loader-0.20.1-1.21.1`) that inherits from the vanilla one, and the profile simply stores that version id, so later launches need no network at all.

Fabric and Quilt profiles come from their official meta APIs. Legacy Forge (1.7.10–1.12.2 early builds) is unpacked directly. Modern Forge and NeoForge patch the game during installation, so mcli downloads their official installer and runs it headlessly (`--installClient`) with the bundled Java. Forge is funded by ads on its download page; consider [supporting it](https://www.patreon.com/LexManos/) if you rely on it.

## Data files

Everything lives in `~/.minecraft-cli` (or `$MCLI_DATA_DIR`):

- `profiles.json`: the profiles (including each one's wrapper, group and play time), offline accounts, the account to play as, and the defaults for new profiles. mcli re-reads it before every change, and never overwrites it if it is damaged.
- `auth.json`: Microsoft accounts.

If a `mcui.json` from the former mcui launcher is there, mcli moves its accounts, settings and play times into `profiles.json` once, then deletes it and the `mcui` folder. Profile pictures and colors are not kept.

## Upgrading from mcli 1.x

- `mcli run` launches existing profiles only. Before, `mcli run 1.21.1` created a profile named `1.21.1`. Now create profiles with `mcli profile create`.
- `run` no longer takes profile settings (`--version`, `--jvm-args`, `--game-dir`, ...). Change them with `mcli profile edit`, so each launch uses exactly what is saved.
- `--username` / `--uuid` are replaced by offline accounts (`mcli account add`). `run --offline` plays the selected account without signing in.
- `--server host --port N` still works, but `--server host:N` is preferred.
- Profiles, Microsoft accounts and downloaded files are used as they are; nothing needs migrating.

## Minecraft terms and distribution

Use Minecraft in accordance with the [Minecraft EULA](https://www.minecraft.net/en-us/eula), [Minecraft Usage Guidelines](https://www.minecraft.net/en-us/usage-guidelines), and [Microsoft Services Agreement](https://www.microsoft.com/servicesagreement). Minecraft and its related names and assets belong to their respective owners. This independent launcher does not grant rights to those names, assets, or game software.

This repository contains launcher source, not Minecraft game files. Game files are downloaded from the URLs provided by Mojang's version metadata; Java is downloaded from Adoptium. Do not commit or bundle downloaded client/server JARs, assets, modified game distributions, account data, or authentication tokens with the source or releases. Third-party libraries and runtimes retain their own licenses; preserve their required notices when redistributing them. Downloading a server does not accept its EULA on your behalf; review and accept the applicable terms yourself before running it.

## Local data and limitations

`auth.json` in the data directory stores access and refresh tokens in plaintext. It is created readable only by you. Keep it private, do not share it in bug reports, and use `mcli account logout --all` to remove saved Microsoft accounts.

Profiles are stored in `profiles.json`. (Before 1.1 they were in `launcher_profiles.json`; mcli migrates that file automatically, because mod-loader installers expect that name to belong to the official launcher.) A damaged `profiles.json` is never overwritten: mcli stops and names the file.

`profile remove --purge` deletes saves and files, and is restricted to the managed profiles directory; it also refuses a folder another profile uses. Custom game directories must be removed manually. JVM argument strings are split on whitespace; quoting paths within `--jvm-args` is not supported (wrapper commands do support quotes). If a profile keeps the stock JVM arguments (2 GB), versions that publish recommended defaults (26.x) use those instead.

## File integrity

Every download is checked against its published checksum while it streams
(SHA-1 for Mojang, Fabric and Quilt files, SHA-256 for the Java runtime) and
is written to a `.part` file that is only renamed once complete, so an
interrupted download never leaves a half-written file behind.

On each launch, mcli checks that every file exists **and has the published
size** (one `stat` per file, ~20 ms in total). Truncated or emptied files are
re-downloaded automatically.

`mcli verify <profile or version>` re-hashes every file the profile uses
(client jar, libraries, natives, assets, log config) against the official
SHA-1s, deletes anything damaged and downloads it again. Files that a
mod-loader installer generates locally cannot be re-downloaded; if one of
those is damaged, verify tells you to reinstall the loader.

## Launch-argument checking

Launch arguments are built from the version metadata itself (`arguments.jvm`/`arguments.game`, or `minecraftArguments` for pre-1.13), including rules for OS, architecture, OS version and features. Placeholder expansion is strict: if any `${...}` is left unresolved, mcli refuses to launch and names it, instead of starting the game with a broken argument.

To validate against every version Mojang has ever published (plus Fabric/Quilt on the latest release):

```sh
cargo test -- --ignored
```
