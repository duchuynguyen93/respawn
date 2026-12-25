# Respawn

A game hub for Windows, written in Rust with [gpui-kit](https://crates.io/crates/gpui-kit).
It gathers your Steam, Epic and GOG libraries into one cover grid, launches games, tracks play time,
and switches audio profiles (output device, per-app volume) while a game or app is running.

Status: early development (M0, runs on a mock platform on macOS/Linux).

**[User guide](docs/USER_GUIDE.md)**

## Crates

- `respawn-core`: models, library parsers, play-time tracker, audio profile engine, storage, background service.
- `respawn-win`: Windows platform backend (M1).
- `respawn-probe`: diagnostic dump of everything the backend can detect (M1).
- `respawn-app`: the GPUI application.

## Build

    cargo test --workspace
    cargo run -p respawn-app

## Install

Download `respawn-<version>-windows-x64-setup.exe` from the
[Releases page](https://github.com/duchuynguyen93/respawn/releases), or from the `respawn-release`
artifact of a run of the [release workflow](https://github.com/duchuynguyen93/respawn/actions/workflows/release.yml)
(also contains a portable zip). It installs for the current user only, no administrator rights needed.

The build is not code-signed, so Windows SmartScreen may show "Windows protected your PC".
Click **More info**, then **Run anyway**.

Where things are kept:

- Settings and library data: `%LOCALAPPDATA%\Respawn`.
- Save backups: `Documents\Respawn Backups` by default (you can pick another folder in Settings).

Uninstalling removes the program and the "Start with Windows" entry, but **keeps both folders above**,
so your data and backups survive. Delete them by hand if you want them gone.

## Credits

- Save game locations come from the [Ludusavi manifest](https://github.com/mtkennerly/ludusavi-manifest)
  by mtkennerly (code under MIT), whose data is built from [PCGamingWiki](https://www.pcgamingwiki.com/)
  (CC BY-NC-SA 3.0). Respawn downloads it at run time, only when you switch save backup on, and never
  ships it. Use of that data is for personal, non-commercial purposes.

## License

MIT
