# Respawn

A game hub for Windows, written in Rust with [gpui-kit](https://crates.io/crates/gpui-kit).
It gathers your Steam, Epic and GOG libraries into one cover grid, launches games, tracks play time,
and switches audio profiles (output device, per-app volume) while a game or app is running.

Status: early development (M0, runs on a mock platform on macOS/Linux).

## Crates

- `respawn-core`: models, library parsers, play-time tracker, audio profile engine, storage, background service.
- `respawn-win`: Windows platform backend (M1).
- `respawn-probe`: diagnostic dump of everything the backend can detect (M1).
- `respawn-app`: the GPUI application.

## Build

    cargo test --workspace
    cargo run -p respawn-app

## Credits

- Save game locations come from the [Ludusavi manifest](https://github.com/mtkennerly/ludusavi-manifest)
  by mtkennerly (code under MIT), whose data is built from [PCGamingWiki](https://www.pcgamingwiki.com/)
  (CC BY-NC-SA 3.0). Respawn downloads it at run time, only when you switch save backup on, and never
  ships it. Use of that data is for personal, non-commercial purposes.

## License

MIT
