use rusqlite::OptionalExtension;
use std::path::{Path, PathBuf};
use tauri::{Emitter, Manager};
use tauri_plugin_dialog::DialogExt;

mod browse;
mod cue;
mod index;
mod mb;
mod playlists;
mod sync;
mod tagedit;

// Opens (creating dir/file if needed) crate.db and ensures the schema exists.
fn open_db(path: &Path) -> Result<rusqlite::Connection, String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let conn = rusqlite::Connection::open(path).map_err(|e| e.to_string())?;
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS tracks (
            id INTEGER PRIMARY KEY,
            path TEXT NOT NULL UNIQUE,
            size INTEGER NOT NULL,
            mtime INTEGER NOT NULL,
            title TEXT,
            artist TEXT,
            album TEXT,
            album_artist TEXT,
            genre TEXT,
            year INTEGER,
            track_no INTEGER,
            disc_no INTEGER,
            has_cover INTEGER NOT NULL DEFAULT 0,
            cover_path TEXT,
            duration_ms INTEGER
         );
         CREATE TABLE IF NOT EXISTS undo (
            id INTEGER PRIMARY KEY,
            batch INTEGER NOT NULL,
            path TEXT NOT NULL,
            was TEXT NOT NULL
         );
         CREATE INDEX IF NOT EXISTS idx_tracks_album ON tracks(album_artist, album);",
    )
    .map_err(|e| e.to_string())?;
    // Existing libraries predate the FTS table, so index their rows once on creation.
    let had_fts: bool = conn
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE name = 'tracks_fts')",
            [],
            |row| row.get(0),
        )
        .map_err(|e| e.to_string())?;
    conn.execute_batch(
        "CREATE VIRTUAL TABLE IF NOT EXISTS tracks_fts USING fts5(
            title, artist, album, content='tracks', content_rowid='id'
         );
         CREATE TRIGGER IF NOT EXISTS tracks_ai AFTER INSERT ON tracks BEGIN
            INSERT INTO tracks_fts(rowid, title, artist, album)
            VALUES (new.id, new.title, new.artist, new.album);
         END;
         CREATE TRIGGER IF NOT EXISTS tracks_ad AFTER DELETE ON tracks BEGIN
            INSERT INTO tracks_fts(tracks_fts, rowid, title, artist, album)
            VALUES ('delete', old.id, old.title, old.artist, old.album);
         END;
         CREATE TRIGGER IF NOT EXISTS tracks_au AFTER UPDATE ON tracks BEGIN
            INSERT INTO tracks_fts(tracks_fts, rowid, title, artist, album)
            VALUES ('delete', old.id, old.title, old.artist, old.album);
            INSERT INTO tracks_fts(rowid, title, artist, album)
            VALUES (new.id, new.title, new.artist, new.album);
         END;",
    )
    .map_err(|e| e.to_string())?;
    // CREATE TABLE IF NOT EXISTS leaves older databases without cover_path.
    let has_cover_path: bool = conn
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM pragma_table_info('tracks') WHERE name = 'cover_path')",
            [],
            |row| row.get(0),
        )
        .map_err(|e| e.to_string())?;
    if !has_cover_path {
        conn.execute("ALTER TABLE tracks ADD COLUMN cover_path TEXT", [])
            .map_err(|e| e.to_string())?;
    }
    // CUE tracks: the row path is "<sheet>#nn", audio_path the shared file, start_ms the offset.
    let has_audio_path: bool = conn
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM pragma_table_info('tracks') WHERE name = 'audio_path')",
            [],
            |row| row.get(0),
        )
        .map_err(|e| e.to_string())?;
    if !has_audio_path {
        conn.execute_batch(
            "ALTER TABLE tracks ADD COLUMN audio_path TEXT;
             ALTER TABLE tracks ADD COLUMN start_ms INTEGER;",
        )
        .map_err(|e| e.to_string())?;
    }
    // Version 1: older scans missed the year in ID3v2 tags. Mtime 0 makes the next scan read
    // those files again.
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(|e| e.to_string())?;
    if version < 1 {
        conn.execute_batch(
            "UPDATE tracks SET mtime = 0 WHERE year IS NULL AND audio_path IS NULL;
             PRAGMA user_version = 1;",
        )
        .map_err(|e| e.to_string())?;
    }
    if !had_fts {
        conn.execute("INSERT INTO tracks_fts(tracks_fts) VALUES ('rebuild')", [])
            .map_err(|e| e.to_string())?;
    }
    Ok(conn)
}

fn db_path(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    Ok(app
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?
        .join("crate.db"))
}

#[tauri::command]
async fn pick_root(app: tauri::AppHandle) -> Result<String, String> {
    let picked = tauri::async_runtime::spawn_blocking({
        let app = app.clone();
        move || app.dialog().file().blocking_pick_folder()
    })
    .await
    .map_err(|e| e.to_string())?;
    let path = picked.ok_or("no folder chosen")?;
    let root = path
        .as_path()
        .ok_or("folder is not a local path")?
        .to_string_lossy()
        .into_owned();
    let conn = open_db(&db_path(&app)?)?;
    conn.execute(
        "INSERT INTO settings (key, value) VALUES ('root', ?1) \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        [&root],
    )
    .map_err(|e| e.to_string())?;
    Ok(root)
}

#[tauri::command]
fn get_root(app: tauri::AppHandle) -> Result<Option<String>, String> {
    let conn = open_db(&db_path(&app)?)?;
    conn.query_row("SELECT value FROM settings WHERE key = 'root'", [], |row| {
        row.get(0)
    })
    .optional()
    .map_err(|e| e.to_string())
}

#[tauri::command]
async fn scan_library(app: tauri::AppHandle) -> Result<index::ScanStats, String> {
    let conn = open_db(&db_path(&app)?)?;
    let root: Option<String> = conn
        .query_row("SELECT value FROM settings WHERE key = 'root'", [], |row| {
            row.get(0)
        })
        .optional()
        .map_err(|e| e.to_string())?;
    let root = root.ok_or_else(|| "no root set".to_owned())?;
    drop(conn);

    let app_for_scan = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let conn = open_db(&db_path(&app_for_scan)?)?;
        let cache_dir = app_for_scan
            .path()
            .app_cache_dir()
            .map_err(|e| e.to_string())?;
        index::scan(Path::new(&root), &conn, &cache_dir, |done, total| {
            if done % 50 == 0 {
                let _ = app_for_scan.emit(
                    "scan-progress",
                    serde_json::json!({ "done": done, "total": total }),
                );
            }
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(tauri::generate_handler![
            pick_root,
            get_root,
            scan_library,
            browse::list_folders,
            browse::list_folder_tracks,
            browse::list_artists,
            browse::list_albums,
            browse::list_tracks,
            browse::search,
            browse::search_all,
            browse::list_issues,
            browse::list_issue_tracks,
            browse::list_all_albums,
            browse::list_all_tracks,
            tagedit::write_tags,
            tagedit::undo_tags,
            tagedit::read_tags,
            tagedit::file_info,
            tagedit::set_cover,
            tagedit::tags_from_names,
            tagedit::preview_rename,
            tagedit::apply_rename,
            mb::match_album,
            mb::fetch_cover,
            mb::release_tags,
            tagedit::diff_tags,
            playlists::list_playlists,
            playlists::read_playlist,
            playlists::save_playlist,
            playlists::rename_playlist,
            browse::lookup_tracks,
            sync::pick_card,
            sync::sync_preview,
            sync::sync_apply,
            sync::card_import
        ])
        .run(tauri::generate_context!())
        .expect("error while running Crate");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn root_setting_roundtrip() {
        let path = std::env::temp_dir().join(format!("crate-test-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let conn = open_db(&path).expect("open db");
        conn.execute(
            "INSERT INTO settings (key, value) VALUES ('root', '/music')",
            [],
        )
        .expect("insert root");
        let got: String = conn
            .query_row("SELECT value FROM settings WHERE key = 'root'", [], |row| {
                row.get(0)
            })
            .expect("read root");
        assert_eq!(got, "/music");
        drop(conn);
        std::fs::remove_file(&path).expect("cleanup temp db");
    }
}
