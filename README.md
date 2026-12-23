<p align="center">
  <img src="docs/icon.webp" width="96" height="96" alt="">
</p>

<h1 align="center">Crate</h1>

<p align="center">
  A small desktop app to tag your music, build playlists and sync them to your player's SD card.
</p>

<p align="center">
  <img alt="License: GPL-3.0-or-later" src="https://img.shields.io/badge/license-GPL--3.0--or--later-blue">
  <img alt="Built with Tauri 2" src="https://img.shields.io/badge/Tauri-2-24C8DB">
  <img alt="Platform: macOS" src="https://img.shields.io/badge/platform-macOS-lightgrey">
</p>

<p align="center">
  <img src="docs/screenshot.webp" alt="Crate library view: artists, albums and tracks with the tags panel open">
</p>

## Install

Crate runs on Apple Silicon Macs.

```sh
brew trust --cask powahbeng/tap/crate
brew install --cask powahbeng/tap/crate
```

Or download the `.dmg` from [Releases](https://github.com/powahbeng/crate/releases).

Crate is not signed by Apple yet, so macOS blocks it the first time:

1. Open Crate. macOS says it cannot check the app. Click **Done**.
2. Open **System Settings**, then **Privacy & Security**.
3. Scroll down and click **Open Anyway** next to Crate.
4. Confirm. After this, Crate opens normally.

## Features

- **Library**: browse by artist, by a grid of album covers, by track, or by folder. Fast search across titles, artists and albums.
- **Tags**: edit one track or many at once. Add any field you need: lyrics, composer, label and more. File details are shown as you select.
- **Cleanup**: lists of tracks with no artist, album, year, genre, track number or cover, and likely duplicates.
- **Batch fixes**: read tags from file names, match any set of tracks to MusicBrainz, or number tracks in order.
- **Undo**: take back the last 20 tag saves.
- **Sort and filter**: click a column to sort. Filter by format and genre.
- **Covers**: drop an image on the cover to set it. One change can cover the whole album.
- **CUE sheets**: albums stored as one file with a `.cue` sheet show up as separate tracks.
- **Playlists**: create, rename and fill playlists from the library or by search.
- **Preview**: play tracks in the app. The list you start from plays on.
- **Keyboard**: a full menu bar with shortcuts. Press ⌘/ to see them all.
- **Sync**: see what will be added, replaced and removed before anything touches the card. Nothing is deleted without asking.
- **Import**: copy songs that are only on the card back into your library.
- **Light and dark**: follows your system.

## Supported players

| Player | Status |
| --- | --- |
| FiiO Snowsky Disc (diskOS) | Supported |

Each player is one TOML file in [`profiles/`](profiles/). It sets the file types, the playlist folder and how paths are written. Adding a player starts there.

## Build

Needs [Rust](https://rustup.rs) and [Node.js](https://nodejs.org).

```sh
npm install
npm run tauri dev      # run in development
npm run tauri build    # build the app
```

Run the checks:

```sh
cd src-tauri
cargo fmt --check && cargo clippy -- -D warnings && cargo test
```

## Built with

[Tauri 2](https://tauri.app), [lofty](https://crates.io/crates/lofty) for tags and [SQLite](https://sqlite.org) through [rusqlite](https://crates.io/crates/rusqlite). The UI is plain HTML, CSS and JavaScript, with no framework.

## License

[GPL-3.0-or-later](LICENSE)
