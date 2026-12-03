use crate::tagedit::blocking;
use rusqlite::{Connection, OptionalExtension};
use serde::Serialize;
use std::io::Write;
use std::path::{Path, PathBuf};
use tempfile::NamedTempFile;

pub(crate) const DIR: &str = "Playlists";
const EXT: &str = "m3u8";
// diskOS (Snowsky Disco) marks a CUE track as this comment plus the album file on the next line;
// other players skip the comment and play the whole file. See musicdb.c M3U_TRACK_TAG.
const TRACK_TAG: &str = "#DISKOS-TRACK:";

#[derive(Debug, Serialize, PartialEq)]
pub struct PlaylistEntry {
    pub path: String,
    pub missing: bool,
}

// A stem only: the name is joined onto the Playlists folder, so no separators or dot names.
fn check_name(name: &str) -> Result<(), String> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.chars().count() > 100
        || name.contains(['/', '\\', '\0'])
    {
        return Err(format!("invalid playlist name: {name:?}"));
    }
    Ok(())
}

fn playlist_file(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}.{EXT}"))
}

// Entries as (path, CUE track): drops the BOM, blank lines and other `#` comments (incl. #EXTM3U).
// A track tag applies to the next entry only.
fn parse_m3u8(text: &str) -> Vec<(String, Option<u32>)> {
    let mut out = Vec::new();
    let mut track = None;
    for l in text.trim_start_matches('\u{feff}').lines().map(str::trim) {
        if let Some(n) = l.strip_prefix(TRACK_TAG) {
            track = n.trim().parse().ok();
        } else if !l.is_empty() && !l.starts_with('#') {
            out.push((l.to_owned(), track.take()));
        }
    }
    out
}

fn render_m3u8(entries: &[(String, Option<u32>)]) -> String {
    let mut out = String::from("#EXTM3U\n");
    for (p, track) in entries {
        if let Some(n) = track {
            out.push_str(&format!("{TRACK_TAG}{n}\n"));
        }
        out.push_str(p);
        out.push('\n');
    }
    out
}

// Relative entries are relative to the playlist file; absolute ones are used as stored.
// A tagged entry becomes the library's "<sheet>.cue#nn" row, or "<file>#nn" when no row matches.
fn entries(text: &str, dir: &Path, db: &Connection) -> Result<Vec<PlaylistEntry>, String> {
    parse_m3u8(text)
        .into_iter()
        .map(|(path, track)| {
            let file = dir.join(&path);
            let Some(n) = track else {
                let missing = !file.is_file();
                return Ok(PlaylistEntry { path, missing });
            };
            let row: Option<String> = db
                .query_row(
                    "SELECT path FROM tracks WHERE audio_path = ?1 AND track_no = ?2",
                    rusqlite::params![file.to_string_lossy(), n],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            Ok(match row {
                Some(path) => PlaylistEntry {
                    path,
                    missing: false,
                },
                None => PlaylistEntry {
                    path: format!("{path}#{n:02}"),
                    missing: true,
                },
            })
        })
        .collect()
}

// "<sheet>.cue#nn" -> the sheet's album file + nn; "<file>#nn" (kept from a missing entry) as is.
fn resolve(root: &Path, path: &str) -> Result<(String, Option<u32>), String> {
    let Some((base, n)) = crate::cue::split_track_path(path) else {
        return Ok((check_track(root, path)?, None));
    };
    let base_path = Path::new(base);
    let audio = if base_path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("cue"))
    {
        let real = check_track(root, base)?;
        crate::cue::load(Path::new(&real))?
            .map(|(_, audio)| audio.to_string_lossy().into_owned())
            .ok_or_else(|| format!("{base}: CUE sheet has no album file"))?
    } else {
        base.to_owned()
    };
    Ok((check_track(root, &audio)?, Some(n)))
}

// Canonical path of an existing regular file inside the canonical root, as a string.
fn check_track(root: &Path, path: &str) -> Result<String, String> {
    if path.contains(['\n', '\r']) {
        return Err(format!("bad path: {path:?}"));
    }
    let real = Path::new(path)
        .canonicalize()
        .map_err(|e| format!("{path}: {e}"))?;
    if !real.starts_with(root) {
        return Err(format!("outside the library: {path}"));
    }
    if !real.is_file() {
        return Err(format!("not a file: {path}"));
    }
    real.to_str()
        .map(str::to_owned)
        .ok_or_else(|| format!("path is not UTF-8: {path}"))
}

fn playlists_dir(root: &Path) -> PathBuf {
    root.join(DIR)
}

fn list(root: &Path) -> Result<Vec<String>, String> {
    let dir = playlists_dir(root);
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut names = Vec::new();
    for entry in std::fs::read_dir(&dir).map_err(|e| e.to_string())? {
        let path = entry.map_err(|e| e.to_string())?.path();
        if path.extension().is_some_and(|e| e == EXT)
            && path.is_file()
            && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
            && check_name(stem).is_ok()
        {
            names.push(stem.to_owned());
        }
    }
    names.sort_unstable();
    Ok(names)
}

fn read(db: &Connection, root: &Path, name: &str) -> Result<Vec<PlaylistEntry>, String> {
    check_name(name)?;
    let dir = playlists_dir(root);
    let text = std::fs::read_to_string(playlist_file(&dir, name)).map_err(|e| e.to_string())?;
    entries(&text, &dir, db)
}

fn save(root: &Path, name: &str, paths: &[String]) -> Result<(), String> {
    check_name(name)?;
    let root = root.canonicalize().map_err(|e| e.to_string())?;
    let tracks = paths
        .iter()
        .map(|p| resolve(&root, p))
        .collect::<Result<Vec<_>, _>>()?;
    let dir = playlists_dir(&root);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    // A symlinked Playlists folder must not send the write outside the library.
    let real_dir = dir.canonicalize().map_err(|e| e.to_string())?;
    if !real_dir.starts_with(&root) {
        return Err("Playlists folder is outside the library".to_owned());
    }
    // Temp file in the same folder, then rename over the old one: a crash never leaves half a playlist.
    let mut tmp = NamedTempFile::new_in(&real_dir).map_err(|e| e.to_string())?;
    tmp.write_all(render_m3u8(&tracks).as_bytes())
        .map_err(|e| e.to_string())?;
    tmp.persist(playlist_file(&real_dir, name))
        .map_err(|e| e.error.to_string())?;
    Ok(())
}

// Renames the playlist file. A different playlist with the new name is never replaced;
// a case-only change ("mix" to "Mix") is allowed on case-insensitive disks.
fn rename(root: &Path, from: &str, to: &str) -> Result<(), String> {
    check_name(from)?;
    check_name(to)?;
    let dir = playlists_dir(root)
        .canonicalize()
        .map_err(|e| e.to_string())?;
    let src = playlist_file(&dir, from);
    let dst = playlist_file(&dir, to);
    if !src.is_file() {
        return Err(format!("no playlist named \"{from}\""));
    }
    if dst.exists() && from.to_lowercase() != to.to_lowercase() {
        return Err(format!("a playlist named \"{to}\" already exists"));
    }
    std::fs::rename(&src, &dst).map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn rename_playlist(
    app: tauri::AppHandle,
    from: String,
    to: String,
) -> Result<(), String> {
    blocking(app, move |_, root| rename(root, &from, &to)).await
}

#[tauri::command]
pub async fn list_playlists(app: tauri::AppHandle) -> Result<Vec<String>, String> {
    blocking(app, |_, root| list(root)).await
}

#[tauri::command]
pub async fn read_playlist(
    app: tauri::AppHandle,
    name: String,
) -> Result<Vec<PlaylistEntry>, String> {
    blocking(app, move |db, root| read(db, root, &name)).await
}

// Absolute paths on purpose: the Snowsky Disco plays them, and it avoids a path-diff dependency.
#[tauri::command]
pub async fn save_playlist(
    app: tauri::AppHandle,
    name: String,
    paths: Vec<String>,
) -> Result<(), String> {
    blocking(app, move |_, root| save(root, &name, &paths)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(root: &Path, rel: &str) -> String {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().expect("parent")).expect("mkdir");
        std::fs::write(&p, b"x").expect("write track");
        p.canonicalize()
            .expect("canon")
            .to_str()
            .expect("utf8")
            .to_owned()
    }

    fn db(dir: &Path) -> Connection {
        crate::open_db(&dir.join("t.db")).expect("db")
    }

    #[test]
    fn parse_skips_comments_and_blanks_keeps_order() {
        let text = "\u{feff}#EXTM3U\n\n#EXTINF:1,x\n/b.flac\r\n  \n# note\n#DISKOS-TRACK:3\n/a.flac\n/a.flac\n";
        assert_eq!(
            parse_m3u8(text),
            [
                ("/b.flac".to_owned(), None),
                ("/a.flac".to_owned(), Some(3)),
                ("/a.flac".to_owned(), None)
            ]
        );
    }

    #[test]
    fn render_then_parse_roundtrips() {
        let paths = vec![
            ("/m/é ü.flac".to_owned(), None),
            ("/m/a.flac".to_owned(), Some(12)),
        ];
        let text = render_m3u8(&paths);
        assert_eq!(text, "#EXTM3U\n/m/é ü.flac\n#DISKOS-TRACK:12\n/m/a.flac\n");
        assert_eq!(parse_m3u8(&text), paths);
    }

    #[test]
    fn cue_tracks_save_as_diskos_tags_and_read_back() {
        let tmp = tempfile::tempdir().expect("tmp");
        let root = tmp.path().canonicalize().expect("canon");
        let audio = track(&root, "lp/Album.flac");
        std::fs::write(
            root.join("lp/Album.cue"),
            "FILE \"Album.wav\" WAVE\n TRACK 01 AUDIO\n  INDEX 01 00:00:00\n TRACK 02 AUDIO\n  INDEX 01 01:00:00\n",
        )
        .expect("cue");
        let db = db(&root);
        crate::index::scan(&root, &db, &root.join("cache"), |_, _| {}).expect("scan");
        let cue2 = format!("{}/lp/Album.cue#02", root.display());

        save(&root, "mix", std::slice::from_ref(&cue2)).expect("save");
        let text = std::fs::read_to_string(root.join(DIR).join("mix.m3u8")).expect("read");
        assert_eq!(text, format!("#EXTM3U\n#DISKOS-TRACK:2\n{audio}\n"));
        assert_eq!(
            read(&db, &root, "mix").expect("read"),
            [PlaylistEntry {
                path: cue2,
                missing: false
            }]
        );

        // A tag for a track the library lacks is kept, flagged, and survives a save.
        std::fs::write(
            root.join(DIR).join("old.m3u8"),
            format!("#EXTM3U\n#DISKOS-TRACK:9\n{audio}\n"),
        )
        .expect("write");
        let got = read(&db, &root, "old").expect("read");
        assert!(got[0].missing);
        save(&root, "old", &[got[0].path.clone()]).expect("save");
        let text = std::fs::read_to_string(root.join(DIR).join("old.m3u8")).expect("read");
        assert_eq!(text, format!("#EXTM3U\n#DISKOS-TRACK:9\n{audio}\n"));
    }

    #[test]
    fn entries_flag_missing_and_keep_them() {
        let dir = tempfile::tempdir().expect("tmp");
        let real = track(dir.path(), "a.flac");
        let text = format!("#EXTM3U\n{real}\n{}/gone.flac\n", dir.path().display());
        let got = entries(&text, dir.path(), &db(dir.path())).expect("entries");
        assert_eq!(got.len(), 2);
        assert!(!got[0].missing);
        assert!(got[1].missing);
        assert!(got[1].path.ends_with("gone.flac"));
    }

    #[test]
    fn bad_names_rejected() {
        for n in [
            "",
            ".",
            "..",
            "a/b",
            "a\\b",
            "../x",
            "a\0b",
            &"x".repeat(101),
        ] {
            assert!(check_name(n).is_err(), "{n:?}");
        }
        assert!(check_name("Road trip").is_ok());
        assert!(check_name(&"x".repeat(100)).is_ok());
    }

    #[test]
    fn save_rejects_escape_missing_and_dirs() {
        let tmp = tempfile::tempdir().expect("tmp");
        let root = tmp.path().join("lib");
        let outside = tmp.path().join("out");
        std::fs::create_dir_all(&root).expect("root");
        let inside = track(&root, "a/one.flac");
        let out = track(&outside, "two.flac");
        let dotdot = format!("{}/../out/two.flac", root.display());
        for bad in [
            out,
            dotdot,
            format!("{}/nope.flac", root.display()),
            root.join("a").to_str().expect("utf8").to_owned(),
        ] {
            assert!(
                save(&root, "p", &[inside.clone(), bad.clone()]).is_err(),
                "{bad}"
            );
        }
        assert!(save(&root, "../p", &[inside]).is_err());
        assert!(!root.join(DIR).exists(), "failed saves write nothing");
    }

    #[cfg(unix)]
    #[test]
    fn save_rejects_symlink_out_of_library() {
        let tmp = tempfile::tempdir().expect("tmp");
        let root = tmp.path().join("lib");
        std::fs::create_dir_all(&root).expect("root");
        let out = track(&tmp.path().join("out"), "two.flac");
        std::os::unix::fs::symlink(&out, root.join("link.flac")).expect("symlink");
        let link = root.join("link.flac").to_str().expect("utf8").to_owned();
        assert!(save(&root, "p", &[link]).is_err());
    }

    #[test]
    fn rename_moves_file_and_never_replaces_another() {
        let tmp = tempfile::tempdir().expect("tmp");
        let root = tmp.path();
        let a = track(root, "a.flac");
        save(root, "one", std::slice::from_ref(&a)).expect("save");
        save(root, "two", std::slice::from_ref(&a)).expect("save");
        assert!(rename(root, "one", "two").is_err());
        assert!(rename(root, "nope", "x").is_err());
        assert!(rename(root, "one", "../x").is_err());
        rename(root, "one", "Road trip").expect("rename");
        assert_eq!(list(root).expect("list"), ["Road trip", "two"]);
        rename(root, "Road trip", "road trip").expect("case only");
        assert_eq!(list(root).expect("list"), ["road trip", "two"]);
    }

    #[test]
    fn save_overwrites_atomically_and_reorders() {
        let tmp = tempfile::tempdir().expect("tmp");
        let root = tmp.path();
        let a = track(root, "a.flac");
        let b = track(root, "x/b.flac");
        assert_eq!(list(root).expect("list"), Vec::<String>::new());

        save(root, "mix", &[a.clone(), b.clone()]).expect("save 1");
        let file = root.join(DIR).join("mix.m3u8");
        let text = std::fs::read_to_string(&file).expect("read file");
        assert_eq!(text, format!("#EXTM3U\n{a}\n{b}\n"));

        save(root, "mix", &[b.clone()]).expect("save 2");
        let db = db(root);
        let got = read(&db, root, "mix").expect("read");
        assert_eq!(
            got,
            [PlaylistEntry {
                path: b.clone(),
                missing: false
            }]
        );
        // only the playlist remains: no stray temp files
        let files: Vec<_> = std::fs::read_dir(root.join(DIR))
            .expect("dir")
            .collect::<Result<_, _>>()
            .expect("entries");
        assert_eq!(files.len(), 1);
        assert_eq!(list(root).expect("list"), ["mix"]);

        std::fs::remove_file(&b).expect("rm");
        assert!(read(&db, root, "mix").expect("read")[0].missing);
    }
}
