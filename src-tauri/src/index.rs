use lofty::picture::{MimeType, Picture};
use lofty::prelude::*;
use lofty::read_from_path;
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

#[derive(Default, Debug, serde::Serialize)]
pub struct ScanStats {
    pub added: usize,
    pub updated: usize,
    pub skipped: usize,
    pub removed: usize,
    pub total: usize,
}

pub(crate) const AUDIO_EXTS: [&str; 13] = [
    "flac", "mp3", "m4a", "alac", "aac", "opus", "ogg", "wav", "aiff", "ape", "wma", "dsf", "dff",
];

// "3/12" -> 3; non-numeric -> None.
pub(crate) fn leading_int(s: &str) -> Option<i64> {
    let s = s.trim();
    let end = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    s[..end].parse().ok()
}

// Priority order; compared lowercase because exFAT is case-insensitive and macOS may rename.
const COVER_NAMES: [&str; 11] = [
    "cover.jpg",
    "cover.jpeg",
    "cover.png",
    "folder.jpg",
    "folder.jpeg",
    "folder.png",
    "albumart.jpg",
    "albumart.png",
    "front.jpg",
    "front.png",
    "albumartsmall.jpg",
];

pub(crate) fn find_sidecar(dir: &Path) -> Option<String> {
    let names: HashMap<String, std::ffi::OsString> = std::fs::read_dir(dir)
        .ok()?
        .filter_map(Result::ok)
        .map(|entry| {
            (
                entry.file_name().to_string_lossy().to_lowercase(),
                entry.file_name(),
            )
        })
        .collect();
    COVER_NAMES
        .iter()
        .find_map(|name| names.get(*name))
        .map(|real| dir.join(real).to_string_lossy().into_owned())
}

fn sidecar_for(covers: &mut HashMap<PathBuf, Option<String>>, dir: &Path) -> Option<String> {
    covers
        .entry(dir.to_path_buf())
        .or_insert_with(|| find_sidecar(dir))
        .clone()
}

// Name is stable for the same album and picture size, so rescans reuse the file.
fn write_embedded(cache_dir: &Path, album_key: &str, picture: &Picture) -> Result<String, String> {
    let ext = match picture.mime_type() {
        Some(MimeType::Jpeg) => "jpg",
        Some(MimeType::Png) => "png",
        _ => "bin",
    };
    let mut hasher = DefaultHasher::new();
    album_key.hash(&mut hasher);
    picture.data().len().hash(&mut hasher);
    let dir = cache_dir.join("covers");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let file = dir.join(format!("{:016x}.{ext}", hasher.finish()));
    if !file.exists() {
        std::fs::write(&file, picture.data()).map_err(|e| e.to_string())?;
    }
    Ok(file.to_string_lossy().into_owned())
}

// Rewrites a sheet's rows every scan: sheets are small and their tracks share one file.
fn index_cue(
    db: &Connection,
    cue: &Path,
    sheet: &crate::cue::Sheet,
    audio: &Path,
    seen: &mut HashSet<String>,
) -> Result<usize, String> {
    let meta = std::fs::metadata(audio).map_err(|e| e.to_string())?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let total_ms = read_from_path(audio)
        .ok()
        .map(|f| f.properties().duration().as_millis() as i64);
    let cover = find_sidecar(cue.parent().unwrap_or(cue));
    let audio_s = audio.to_string_lossy().into_owned();
    for row in crate::cue::rows(sheet, total_ms) {
        let path = crate::cue::track_path(cue, row.number);
        seen.insert(path.clone());
        db.execute(
            "INSERT INTO tracks
             (path, size, mtime, title, artist, album, album_artist, genre, year, track_no,
              disc_no, has_cover, cover_path, duration_ms, audio_path, start_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, NULL, 0, ?11, ?12, ?13, ?14)
             ON CONFLICT(path) DO UPDATE SET
              size=excluded.size, mtime=excluded.mtime, title=excluded.title,
              artist=excluded.artist, album=excluded.album, album_artist=excluded.album_artist,
              genre=excluded.genre, year=excluded.year, track_no=excluded.track_no,
              cover_path=excluded.cover_path, duration_ms=excluded.duration_ms,
              audio_path=excluded.audio_path, start_ms=excluded.start_ms",
            params![
                path,
                meta.len() as i64,
                mtime,
                row.title,
                row.artist,
                row.album,
                row.album_artist,
                row.genre,
                row.year,
                row.number,
                cover,
                row.duration_ms,
                audio_s,
                row.start_ms
            ],
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(sheet.tracks.len())
}

// After a sheet edit: rebuild its rows and drop tracks the sheet no longer lists.
pub(crate) fn reindex_cue(db: &Connection, cue: &Path) -> Result<(), String> {
    let (sheet, audio) = crate::cue::load(cue)?.ok_or("the CUE sheet can no longer be read")?;
    let mut seen = HashSet::new();
    index_cue(db, cue, &sheet, &audio, &mut seen)?;
    let prefix = format!("{}#", cue.to_string_lossy());
    let rows: Vec<String> = db
        .prepare("SELECT path FROM tracks WHERE substr(path, 1, length(?1)) = ?1")
        .map_err(|e| e.to_string())?
        .query_map([&prefix], |r| r.get(0))
        .map_err(|e| e.to_string())?
        .collect::<Result<_, _>>()
        .map_err(|e| e.to_string())?;
    for path in rows.iter().filter(|p| !seen.contains(*p)) {
        db.execute("DELETE FROM tracks WHERE path = ?1", [path])
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

// One transaction for the whole scan: far fewer disk syncs, and a failed scan leaves the old
// library as it was instead of half-updated.
pub fn scan(
    root: &Path,
    db: &Connection,
    cache_dir: &Path,
    on_progress: impl Fn(usize, usize),
) -> Result<ScanStats, String> {
    db.execute_batch("BEGIN").map_err(|e| e.to_string())?;
    match scan_inner(root, db, cache_dir, on_progress) {
        Ok(stats) => {
            db.execute_batch("COMMIT").map_err(|e| e.to_string())?;
            Ok(stats)
        }
        Err(e) => {
            let _ = db.execute_batch("ROLLBACK");
            Err(e)
        }
    }
}

fn scan_inner(
    root: &Path,
    db: &Connection,
    cache_dir: &Path,
    on_progress: impl Fn(usize, usize),
) -> Result<ScanStats, String> {
    let files: Vec<_> = WalkDir::new(root)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_file())
        .filter(|entry| {
            entry
                .path()
                .extension()
                .and_then(|ext| ext.to_str())
                .map(|ext| AUDIO_EXTS.contains(&ext.to_lowercase().as_str()))
                .unwrap_or(false)
        })
        .collect();

    let mut stats = ScanStats::default();
    let mut seen = HashSet::new();
    // CUE sheets first: their audio file is listed as tracks, so the plain scan skips it.
    let mut cue_audio = HashSet::new();
    for entry in WalkDir::new(root).into_iter().filter_map(Result::ok) {
        let path = entry.path();
        if !entry.file_type().is_file()
            || !path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("cue"))
        {
            continue;
        }
        // A sheet that can't be read is listed by its audio file instead; never stop the scan.
        let Ok(Some((sheet, audio))) = crate::cue::load(path) else {
            continue;
        };
        if !cue_audio.insert(audio.clone()) {
            continue;
        }
        let n = index_cue(db, path, &sheet, &audio, &mut seen)?;
        stats.total += n;
        stats.added += n;
    }
    let files: Vec<_> = files
        .into_iter()
        .filter(|e| !cue_audio.contains(e.path()))
        .collect();
    let total = files.len();
    // Resolved cover per directory, so a big album costs one lookup, not one per file.
    let mut covers: HashMap<PathBuf, Option<String>> = HashMap::new();

    for (index, entry) in files.iter().enumerate() {
        let path = entry.path();
        let path_string = path.to_string_lossy().into_owned();
        seen.insert(path_string.clone());

        // A file that vanished or can't be read since the walk is skipped, not fatal; its old
        // row stays (it is in `seen`) so a card that is briefly busy doesn't lose tracks.
        let Ok(metadata) = std::fs::metadata(path) else {
            stats.skipped += 1;
            continue;
        };
        let size = metadata.len() as i64;
        let mtime = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|duration| duration.as_secs() as i64)
            .unwrap_or(0);

        let existing: Option<(i64, i64, bool, Option<String>)> = db
            .query_row(
                "SELECT size, mtime, has_cover, cover_path FROM tracks WHERE path = ?1",
                [&path_string],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        let dir = path.parent().unwrap_or(root);

        let sidecar = sidecar_for(&mut covers, dir);
        // Rows from before cover_path existed hold NULL; re-read those that have embedded art.
        let unchanged = existing.as_ref().is_some_and(|(s, m, has_cover, stored)| {
            (*s, *m) == (size, mtime) && !(*has_cover && stored.is_none() && sidecar.is_none())
        });

        if unchanged {
            // A sidecar added after the first scan still reaches unchanged rows.
            if let Some(found) = sidecar.as_deref()
                && existing.as_ref().and_then(|e| e.3.as_deref()) != Some(found)
            {
                db.execute(
                    "UPDATE tracks SET cover_path = ?1 WHERE path = ?2",
                    params![found, path_string],
                )
                .map_err(|e| e.to_string())?;
            }
            stats.skipped += 1;
        } else {
            let tagged_file = read_from_path(path);
            let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned());
            let (
                title,
                artist,
                album,
                album_artist,
                genre,
                year,
                track_no,
                disc_no,
                cover,
                embedded,
                duration_ms,
            ) = match tagged_file {
                Ok(tagged_file) => {
                    let tag = tagged_file
                        .primary_tag()
                        .or_else(|| tagged_file.first_tag());
                    let text = |key: &ItemKey| {
                        tag.and_then(|tag| tag.get_string(key))
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned)
                    };
                    let artist = text(&ItemKey::TrackArtist);
                    let album = text(&ItemKey::AlbumTitle);
                    let album_artist = text(&ItemKey::AlbumArtist).or_else(|| artist.clone());
                    let picture = tag.and_then(|tag| tag.pictures().first());
                    let embedded = match picture {
                        Some(picture) if sidecar.is_none() => {
                            let key = format!(
                                "{}\0{}",
                                album_artist.as_deref().unwrap_or_default(),
                                album.as_deref().unwrap_or_default()
                            );
                            // A failed cache write only costs the thumbnail.
                            write_embedded(cache_dir, &key, picture).ok()
                        }
                        _ => None,
                    };
                    (
                        text(&ItemKey::TrackTitle).or(stem),
                        artist,
                        album,
                        album_artist,
                        text(&ItemKey::Genre),
                        // ID3v2 has no Year item; year() also looks at RecordingDate.
                        tag.and_then(|t| t.year()).map(i64::from),
                        text(&ItemKey::TrackNumber).as_deref().and_then(leading_int),
                        text(&ItemKey::DiscNumber).as_deref().and_then(leading_int),
                        picture.is_some(),
                        embedded,
                        Some(tagged_file.properties().duration().as_millis() as i64),
                    )
                }
                Err(_) => (
                    stem, None, None, None, None, None, None, None, false, None, None,
                ),
            };

            // Later files in this directory reuse the embedded cover.
            if embedded.is_some() {
                covers.insert(dir.to_path_buf(), embedded.clone());
            }
            let cover_path = sidecar.or(embedded);

            db.execute(
                "INSERT INTO tracks
                 (path, size, mtime, title, artist, album, album_artist, genre, year,
                  track_no, disc_no, has_cover, cover_path, duration_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
                 ON CONFLICT(path) DO UPDATE SET
                  size=excluded.size, mtime=excluded.mtime, title=excluded.title,
                  artist=excluded.artist, album=excluded.album,
                  album_artist=excluded.album_artist, genre=excluded.genre,
                  year=excluded.year, track_no=excluded.track_no,
                  disc_no=excluded.disc_no, has_cover=excluded.has_cover,
                  cover_path=excluded.cover_path, duration_ms=excluded.duration_ms",
                params![
                    path_string,
                    size,
                    mtime,
                    title,
                    artist,
                    album,
                    album_artist,
                    genre,
                    year,
                    track_no,
                    disc_no,
                    cover,
                    cover_path,
                    duration_ms
                ],
            )
            .map_err(|e| e.to_string())?;

            if existing.is_some() {
                stats.updated += 1;
            } else {
                stats.added += 1;
            }
        }

        stats.total += 1;
        on_progress(index + 1, total);
    }

    let stored_paths: Vec<String> = {
        let mut statement = db
            .prepare("SELECT path FROM tracks")
            .map_err(|e| e.to_string())?;
        statement
            .query_map([], |row| row.get(0))
            .map_err(|e| e.to_string())?
            .collect::<Result<_, _>>()
            .map_err(|e| e.to_string())?
    };
    for path in stored_paths {
        if !seen.contains(&path) {
            db.execute("DELETE FROM tracks WHERE path = ?1", [&path])
                .map_err(|e| e.to_string())?;
            stats.removed += 1;
        }
    }

    Ok(stats)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "crate-index-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    fn test_db() -> Connection {
        let db = Connection::open_in_memory().expect("open database");
        db.execute_batch(
            "CREATE TABLE tracks (
                id INTEGER PRIMARY KEY, path TEXT NOT NULL UNIQUE,
                size INTEGER NOT NULL, mtime INTEGER NOT NULL,
                title TEXT, artist TEXT, album TEXT, album_artist TEXT, genre TEXT,
                year INTEGER, track_no INTEGER, disc_no INTEGER,
                has_cover INTEGER NOT NULL DEFAULT 0, cover_path TEXT, duration_ms INTEGER,
                audio_path TEXT, start_ms INTEGER
            );",
        )
        .expect("create schema");
        db
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_entries_are_skipped_not_fatal() {
        let dir = temp_dir("unreadable");
        std::fs::write(dir.join("a.mp3"), []).expect("audio");
        std::os::unix::fs::symlink(dir.join("gone.flac"), dir.join("broken.flac")).expect("link");
        std::fs::write(dir.join("bad.cue"), [0xff, 0xfe, 0x00]).expect("cue");
        let db = test_db();
        let stats = scan(&dir, &db, &dir.join("cache"), |_, _| {}).expect("scan");
        assert_eq!(stats.added, 1);
        std::fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[test]
    fn cue_album_becomes_tracks_and_its_audio_is_not_listed_twice() {
        let dir = temp_dir("cue");
        std::fs::write(dir.join("Album.flac"), []).expect("audio");
        std::fs::write(dir.join("other.mp3"), []).expect("audio");
        std::fs::write(
            dir.join("Album.cue"),
            "PERFORMER \"A\"\nTITLE \"LP\"\nFILE \"Album.wav\" WAVE\n  TRACK 01 AUDIO\n    TITLE \"One\"\n    INDEX 01 00:00:00\n  TRACK 02 AUDIO\n    TITLE \"Two\"\n    INDEX 01 01:00:00\n",
        )
        .expect("cue");
        let db = test_db();
        let stats = scan(&dir, &db, &dir.join("cache"), |_, _| {}).expect("scan");
        assert_eq!(stats.total, 3);
        let rows: Vec<(String, String, Option<i64>)> = db
            .prepare("SELECT path, title, start_ms FROM tracks ORDER BY path")
            .expect("prepare")
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .expect("query")
            .collect::<Result<_, _>>()
            .expect("rows");
        assert!(rows[0].0.ends_with("Album.cue#01"));
        assert_eq!((rows[1].1.as_str(), rows[1].2), ("Two", Some(60_000)));
        assert!(rows[2].0.ends_with("other.mp3"));

        // Sheet removed: its tracks go and the audio file is listed on its own again.
        std::fs::remove_file(dir.join("Album.cue")).expect("rm");
        scan(&dir, &db, &dir.join("cache"), |_, _| {}).expect("scan");
        let n: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM tracks WHERE path LIKE '%#%'",
                [],
                |r| r.get(0),
            )
            .expect("count");
        assert_eq!(n, 0);
        std::fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[test]
    fn scan_reads_the_year_of_an_mp3() {
        use lofty::config::WriteOptions;
        let dir = temp_dir("year");
        let mut bytes = Vec::new();
        for _ in 0..5 {
            bytes.extend_from_slice(&[0xFF, 0xFB, 0x90, 0x00]);
            bytes.resize(bytes.len() + 413, 0);
        }
        let file = dir.join("a.mp3");
        std::fs::write(&file, bytes).expect("write mp3");
        let mut tag = lofty::id3::v2::Id3v2Tag::new();
        tag.set_year(1999);
        tag.save_to_path(&file, WriteOptions::default())
            .expect("seed tag");
        let db = test_db();
        scan(&dir, &db, &dir.join("cache"), |_, _| {}).expect("scan");
        let year: Option<i64> = db
            .query_row("SELECT year FROM tracks", [], |r| r.get(0))
            .expect("year");
        assert_eq!(year, Some(1999));
        std::fs::remove_dir_all(&dir).expect("cleanup");
    }

    fn stored_cover(db: &Connection) -> Option<String> {
        db.query_row("SELECT cover_path FROM tracks", [], |row| row.get(0))
            .expect("read cover_path")
    }

    #[test]
    fn scans_audio_and_skips_unchanged_file() {
        let dir = temp_dir("scan");
        std::fs::write(dir.join("a.mp3"), []).expect("create audio file");
        std::fs::write(dir.join("b.txt"), []).expect("create text file");

        let db = test_db();
        let cache = dir.join("cache");
        let first = scan(&dir, &db, &cache, |_, _| {}).expect("first scan");
        assert_eq!(first.total, 1);
        let second = scan(&dir, &db, &cache, |_, _| {}).expect("second scan");
        assert_eq!(second.skipped, 1);
        assert_eq!(stored_cover(&db), None);

        std::fs::remove_dir_all(&dir).expect("remove temp dir");
    }

    #[test]
    fn rescan_removes_rows_for_deleted_files() {
        let dir = temp_dir("removed");
        std::fs::write(dir.join("a.mp3"), []).expect("create audio file");

        let db = test_db();
        let cache = dir.join("cache");
        let first = scan(&dir, &db, &cache, |_, _| {}).expect("first scan");
        assert_eq!(first.added, 1);

        std::fs::remove_file(dir.join("a.mp3")).expect("remove audio file");
        let second = scan(&dir, &db, &cache, |_, _| {}).expect("second scan");
        assert_eq!(second.removed, 1);
        let rows: i64 = db
            .query_row("SELECT COUNT(*) FROM tracks", [], |row| row.get(0))
            .expect("count tracks");
        assert_eq!(rows, 0);

        std::fs::remove_dir_all(&dir).expect("remove temp dir");
    }

    #[test]
    fn sidecar_cover_is_stored_and_follows_priority() {
        let dir = temp_dir("sidecar");
        std::fs::write(dir.join("a.mp3"), []).expect("create audio file");
        std::fs::write(dir.join("folder.jpg"), []).expect("create folder.jpg");
        std::fs::write(dir.join("cover.png"), []).expect("create cover.png");

        let db = test_db();
        scan(&dir, &db, &dir.join("cache"), |_, _| {}).expect("scan");
        assert_eq!(
            stored_cover(&db).map(std::path::PathBuf::from),
            Some(dir.join("cover.png"))
        );

        std::fs::remove_dir_all(&dir).expect("remove temp dir");
    }

    #[test]
    fn sidecar_lookup_is_case_insensitive() {
        let dir = temp_dir("case");
        std::fs::write(dir.join("a.mp3"), []).expect("create audio file");
        std::fs::write(dir.join("COVER.JPG"), []).expect("create COVER.JPG");

        let db = test_db();
        scan(&dir, &db, &dir.join("cache"), |_, _| {}).expect("scan");
        assert_eq!(
            stored_cover(&db).map(std::path::PathBuf::from),
            Some(dir.join("COVER.JPG"))
        );

        std::fs::remove_dir_all(&dir).expect("remove temp dir");
    }
}
