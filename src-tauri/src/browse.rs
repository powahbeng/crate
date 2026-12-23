use crate::mb::TrackInput;
use rusqlite::{Connection, params};
use serde::Serialize;

// Same artist key everywhere, so list_artists/list_albums/list_tracks agree.
const ARTIST: &str = "COALESCE(NULLIF(album_artist, ''), artist, 'Unknown Artist')";
const ALBUM: &str = "COALESCE(album, '')";
// Each track's artists: its album artist as stored, plus "A; B" tags split into A and B.
const CREDITS: &str = "WITH RECURSIVE \
    src(id, rest) AS ( \
      SELECT id, artist || ';' FROM tracks WHERE artist LIKE '%;%' \
      UNION SELECT id, COALESCE(NULLIF(album_artist, ''), artist) || ';' FROM tracks \
        WHERE COALESCE(NULLIF(album_artist, ''), artist) LIKE '%;%'), \
    split(id, name, rest) AS ( \
      SELECT id, '', rest FROM src \
      UNION ALL SELECT id, trim(substr(rest, 1, instr(rest, ';') - 1)), substr(rest, instr(rest, ';') + 1) \
        FROM split WHERE rest != ''), \
    credits(id, name) AS ( \
      SELECT id, COALESCE(NULLIF(album_artist, ''), artist, 'Unknown Artist') FROM tracks \
      UNION SELECT id, name FROM split WHERE name != '') ";

#[derive(Serialize, Debug)]
pub struct Artist {
    name: String,
    album_count: i64,
    track_count: i64,
}

#[derive(Serialize, Debug)]
pub struct Album {
    album: String,
    year: Option<i64>,
    track_count: i64,
    has_cover: bool,
    cover_path: Option<String>,
}

#[derive(Serialize, Debug)]
pub struct Track {
    id: i64,
    path: String,
    title: Option<String>,
    artist: Option<String>,
    album: Option<String>,
    album_artist: Option<String>,
    track_no: Option<i64>,
    disc_no: Option<i64>,
    duration_ms: Option<i64>,
    has_cover: bool,
    year: Option<i64>,
    genre: Option<String>,
    cover_path: Option<String>,
    audio_path: Option<String>,
    start_ms: Option<i64>,
}

fn track_row(row: &rusqlite::Row) -> rusqlite::Result<Track> {
    Ok(Track {
        id: row.get(0)?,
        path: row.get(1)?,
        title: row.get(2)?,
        artist: row.get(3)?,
        album: row.get(4)?,
        album_artist: row.get(5)?,
        track_no: row.get(6)?,
        disc_no: row.get(7)?,
        duration_ms: row.get(8)?,
        has_cover: row.get(9)?,
        year: row.get(10)?,
        genre: row.get(11)?,
        cover_path: row.get(12)?,
        audio_path: row.get(13)?,
        start_ms: row.get(14)?,
    })
}

const TRACK_COLS: &str = "tracks.id, tracks.path, tracks.title, tracks.artist, tracks.album, \
     tracks.album_artist, tracks.track_no, tracks.disc_no, tracks.duration_ms, tracks.has_cover, \
     tracks.year, tracks.genre, tracks.cover_path, tracks.audio_path, tracks.start_ms";

fn artists(conn: &Connection) -> Result<Vec<Artist>, String> {
    let sql = format!(
        "{CREDITS} SELECT c.name, COUNT(DISTINCT {ALBUM}), COUNT(*) \
         FROM credits c JOIN tracks ON tracks.id = c.id \
         WHERE c.name NOT LIKE '%;%' GROUP BY c.name ORDER BY c.name COLLATE NOCASE"
    );
    let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |r| {
            Ok(Artist {
                name: r.get(0)?,
                album_count: r.get(1)?,
                track_count: r.get(2)?,
            })
        })
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<_, _>>().map_err(|e| e.to_string())
}

fn albums(conn: &Connection, artist: &str) -> Result<Vec<Album>, String> {
    let sql = format!(
        "{CREDITS} SELECT {ALBUM} AS album, MIN(year), COUNT(*), MAX(has_cover), \
                (SELECT t2.cover_path FROM tracks t2 \
                 WHERE t2.cover_path IS NOT NULL \
                   AND t2.id IN (SELECT id FROM credits WHERE name = ?1) \
                   AND COALESCE(t2.album, '') = COALESCE(tracks.album, '') \
                 ORDER BY t2.track_no, t2.disc_no, t2.path LIMIT 1) \
         FROM tracks WHERE id IN (SELECT id FROM credits WHERE name = ?1) \
         GROUP BY album ORDER BY MIN(year), album COLLATE NOCASE"
    );
    let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([artist], |r| {
            Ok(Album {
                album: r.get(0)?,
                year: r.get(1)?,
                track_count: r.get(2)?,
                has_cover: r.get(3)?,
                cover_path: r.get(4)?,
            })
        })
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<_, _>>().map_err(|e| e.to_string())
}

fn tracks(conn: &Connection, artist: &str, album: &str) -> Result<Vec<Track>, String> {
    let sql = format!(
        "{CREDITS} SELECT {TRACK_COLS} FROM tracks \
         WHERE id IN (SELECT id FROM credits WHERE name = ?1) AND {ALBUM} = ?2 \
         ORDER BY disc_no, track_no, title COLLATE NOCASE"
    );
    let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![artist, album], track_row)
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<_, _>>().map_err(|e| e.to_string())
}

// Paths and match inputs for the given tracks, in order.
pub fn match_rows(
    conn: &Connection,
    paths: &[String],
) -> Result<Vec<(String, TrackInput)>, String> {
    Ok(lookup(conn, paths)?
        .into_iter()
        .flatten()
        .map(|t| {
            (
                t.path,
                TrackInput {
                    title: t.title.unwrap_or_default(),
                    duration_ms: t.duration_ms,
                    track_no: t.track_no,
                },
            )
        })
        .collect())
}

// Each word becomes a quoted prefix term, so user input can't hit FTS5 syntax.
fn fts_query(q: &str) -> String {
    q.split_whitespace()
        .map(|w| format!("\"{}\"*", w.replace('"', "\"\"")))
        .collect::<Vec<_>>()
        .join(" ")
}

fn find(conn: &Connection, query: &str) -> Result<Vec<Track>, String> {
    let q = fts_query(query);
    if q.is_empty() {
        return Ok(Vec::new());
    }
    let sql = format!(
        "SELECT {TRACK_COLS} FROM tracks_fts JOIN tracks ON tracks.id = tracks_fts.rowid \
         WHERE tracks_fts MATCH ?1 ORDER BY rank"
    );
    let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
    let rows = stmt.query_map([q], track_row).map_err(|e| e.to_string())?;
    rows.collect::<Result<_, _>>().map_err(|e| e.to_string())
}

// Every folder that holds tracks, with its direct track count. The UI builds the tree.
fn folders(conn: &Connection) -> Result<Vec<(String, i64)>, String> {
    let mut stmt = conn
        .prepare("SELECT COALESCE(audio_path, path) FROM tracks")
        .map_err(|e| e.to_string())?;
    let mut out = std::collections::BTreeMap::new();
    for path in stmt
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(|e| e.to_string())?
    {
        let path = path.map_err(|e| e.to_string())?;
        if let Some(dir) = std::path::Path::new(&path).parent() {
            *out.entry(dir.to_string_lossy().into_owned()).or_insert(0) += 1;
        }
    }
    Ok(out.into_iter().collect())
}

// Tracks in `dir` and below. substr, not LIKE, so % and _ in folder names match literally.
fn folder_tracks(conn: &Connection, dir: &str) -> Result<Vec<Track>, String> {
    let prefix = format!(
        "{}{}",
        dir.trim_end_matches(['/', '\\']),
        std::path::MAIN_SEPARATOR
    );
    let sql = format!(
        "SELECT {TRACK_COLS} FROM tracks WHERE substr(path, 1, length(?1)) = ?1 \
         ORDER BY path COLLATE NOCASE"
    );
    let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([prefix], track_row)
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<_, _>>().map_err(|e| e.to_string())
}

// Paths of the tracks in `dir` and below.
pub fn paths_in(conn: &Connection, dir: &str) -> Result<Vec<String>, String> {
    Ok(folder_tracks(conn, dir)?
        .into_iter()
        .map(|t| t.path)
        .collect())
}

// Library rows for the given paths, in order; None where a path is not in the library.
fn lookup(conn: &Connection, paths: &[String]) -> Result<Vec<Option<Track>>, String> {
    let mut stmt = conn
        .prepare(&format!("SELECT {TRACK_COLS} FROM tracks WHERE path = ?1"))
        .map_err(|e| e.to_string())?;
    paths
        .iter()
        .map(|p| {
            use rusqlite::OptionalExtension;
            stmt.query_row([p], track_row)
                .optional()
                .map_err(|e| e.to_string())
        })
        .collect()
}

#[tauri::command]
pub fn lookup_tracks(
    app: tauri::AppHandle,
    paths: Vec<String>,
) -> Result<Vec<Option<Track>>, String> {
    lookup(&crate::open_db(&crate::db_path(&app)?)?, &paths)
}

#[tauri::command]
pub fn list_folders(app: tauri::AppHandle) -> Result<Vec<(String, i64)>, String> {
    folders(&crate::open_db(&crate::db_path(&app)?)?)
}

#[tauri::command]
pub fn list_folder_tracks(app: tauri::AppHandle, dir: String) -> Result<Vec<Track>, String> {
    folder_tracks(&crate::open_db(&crate::db_path(&app)?)?, &dir)
}

// What the cleanup lists look for: a name for the UI and the rows it covers.
// Duplicates: same title and artist, lengths within two seconds.
const ISSUES: [(&str, &str); 7] = [
    (
        "artist",
        "lower(trim(COALESCE(artist, ''))) IN ('', 'unknown', 'unknown artist')",
    ),
    (
        "album",
        "lower(trim(COALESCE(album, ''))) IN ('', 'unknown', 'unknown album')",
    ),
    ("track_no", "track_no IS NULL"),
    ("year", "year IS NULL"),
    ("genre", "trim(COALESCE(genre, '')) = ''"),
    ("cover", "has_cover = 0 AND cover_path IS NULL"),
    (
        "duplicate",
        "id IN (SELECT a.id FROM tracks a JOIN tracks b \
            ON b.title = a.title COLLATE NOCASE AND b.artist = a.artist COLLATE NOCASE \
            AND b.id != a.id AND abs(b.duration_ms - a.duration_ms) <= 2000)",
    ),
];

// Issue name and track count, only for issues the library has.
fn issues(conn: &Connection) -> Result<Vec<(String, i64)>, String> {
    let mut out = Vec::new();
    for (name, rule) in ISSUES {
        let n: i64 = conn
            .query_row(
                &format!("SELECT COUNT(*) FROM tracks WHERE {rule}"),
                [],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        if n > 0 {
            out.push((name.to_owned(), n));
        }
    }
    Ok(out)
}

// By path, so files that belong together sit together; duplicates sit next to their twin.
fn issue_tracks(conn: &Connection, name: &str) -> Result<Vec<Track>, String> {
    let (_, rule) = ISSUES
        .iter()
        .find(|(n, _)| *n == name)
        .ok_or_else(|| format!("unknown issue: {name}"))?;
    let order = match name {
        "duplicate" => "title COLLATE NOCASE, artist COLLATE NOCASE, path",
        _ => "path COLLATE NOCASE",
    };
    let sql = format!("SELECT {TRACK_COLS} FROM tracks WHERE {rule} ORDER BY {order}");
    let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
    let rows = stmt.query_map([], track_row).map_err(|e| e.to_string())?;
    rows.collect::<Result<_, _>>().map_err(|e| e.to_string())
}

#[tauri::command]
pub fn list_issues(app: tauri::AppHandle) -> Result<Vec<(String, i64)>, String> {
    issues(&crate::open_db(&crate::db_path(&app)?)?)
}

#[tauri::command]
pub fn list_issue_tracks(app: tauri::AppHandle, issue: String) -> Result<Vec<Track>, String> {
    issue_tracks(&crate::open_db(&crate::db_path(&app)?)?, &issue)
}

#[derive(Serialize, Debug)]
pub struct AlbumHit {
    artist: String,
    album: String,
    year: Option<i64>,
    track_count: i64,
    cover_path: Option<String>,
}

#[derive(Serialize, Debug)]
pub struct SearchResults {
    artists: Vec<Artist>,
    albums: Vec<AlbumHit>,
    tracks: Vec<Track>,
}

// Every named album in the library, with its artist, for browsing by album.
fn all_albums(conn: &Connection) -> Result<Vec<AlbumHit>, String> {
    let sql = format!(
        "SELECT {ARTIST} AS name, {ALBUM} AS album, MIN(year), COUNT(*), \
                MIN(CASE WHEN cover_path IS NOT NULL THEN cover_path END) \
         FROM tracks WHERE album IS NOT NULL AND album != '' \
         GROUP BY name, album ORDER BY album COLLATE NOCASE, name COLLATE NOCASE"
    );
    let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |r| {
            Ok(AlbumHit {
                artist: r.get(0)?,
                album: r.get(1)?,
                year: r.get(2)?,
                track_count: r.get(3)?,
                cover_path: r.get(4)?,
            })
        })
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<_, _>>().map_err(|e| e.to_string())
}

// Every track, by title, for browsing by track.
fn all_tracks(conn: &Connection) -> Result<Vec<Track>, String> {
    let sql = format!(
        "SELECT {TRACK_COLS} FROM tracks ORDER BY title COLLATE NOCASE, {ARTIST} COLLATE NOCASE"
    );
    let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
    let rows = stmt.query_map([], track_row).map_err(|e| e.to_string())?;
    rows.collect::<Result<_, _>>().map_err(|e| e.to_string())
}

#[tauri::command]
pub fn list_all_albums(app: tauri::AppHandle) -> Result<Vec<AlbumHit>, String> {
    all_albums(&crate::open_db(&crate::db_path(&app)?)?)
}

#[tauri::command]
pub fn list_all_tracks(app: tauri::AppHandle) -> Result<Vec<Track>, String> {
    all_tracks(&crate::open_db(&crate::db_path(&app)?)?)
}

// Artists and albums whose name matches every word (the same prefix match as track search),
// plus the matching tracks. Grouped from the FTS hits, so it stays one index lookup.
fn find_all(conn: &Connection, query: &str) -> Result<SearchResults, String> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    if words.is_empty() {
        return Ok(SearchResults {
            artists: vec![],
            albums: vec![],
            tracks: vec![],
        });
    }
    // Every query word must start a word in the name: "zep" finds "Led Zeppelin".
    let hit = |name: &str| {
        let name = name.to_lowercase();
        let parts: Vec<&str> = name
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .collect();
        words
            .iter()
            .all(|q| parts.iter().any(|p| p.starts_with(q.as_str())))
    };
    let artists: Vec<Artist> = artists(conn)?
        .into_iter()
        .filter(|a| hit(&a.name))
        .collect();
    let albums = all_albums(conn)?
        .into_iter()
        .filter(|a| hit(&a.album))
        .collect();
    Ok(SearchResults {
        artists,
        albums,
        tracks: find(conn, query)?,
    })
}

#[tauri::command]
pub fn search_all(app: tauri::AppHandle, query: String) -> Result<SearchResults, String> {
    find_all(&crate::open_db(&crate::db_path(&app)?)?, &query)
}

#[tauri::command]
pub fn list_artists(app: tauri::AppHandle) -> Result<Vec<Artist>, String> {
    artists(&crate::open_db(&crate::db_path(&app)?)?)
}

#[tauri::command]
pub fn list_albums(app: tauri::AppHandle, artist: String) -> Result<Vec<Album>, String> {
    albums(&crate::open_db(&crate::db_path(&app)?)?, &artist)
}

#[tauri::command]
pub fn list_tracks(
    app: tauri::AppHandle,
    artist: String,
    album: String,
) -> Result<Vec<Track>, String> {
    tracks(&crate::open_db(&crate::db_path(&app)?)?, &artist, &album)
}

#[tauri::command]
pub fn search(app: tauri::AppHandle, query: String) -> Result<Vec<Track>, String> {
    find(&crate::open_db(&crate::db_path(&app)?)?, &query)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db(name: &str) -> (Connection, std::path::PathBuf) {
        let path = std::env::temp_dir().join(format!("crate-{name}-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        (crate::open_db(&path).expect("open db"), path)
    }

    fn add(conn: &Connection, path: &str, title: &str, artist: &str, aa: &str, album: &str) {
        conn.execute(
            "INSERT INTO tracks (path, size, mtime, title, artist, album_artist, album, has_cover, cover_path) \
             VALUES (?1, 1, 1, ?2, ?3, ?4, ?5, 1, ?1 || '.jpg')",
            params![path, title, artist, aa, album],
        )
        .expect("insert track");
    }

    #[test]
    fn artists_group_by_album_artist_with_fallback() {
        let (conn, path) = db("artists");
        add(&conn, "/a.mp3", "One", "Feat Guy", "Band", "LP");
        add(&conn, "/b.mp3", "Two", "Solo", "", "EP");
        let got = artists(&conn).expect("artists");
        let names: Vec<_> = got.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["Band", "Solo"]);
        assert_eq!(got[0].track_count, 1);
        let al = albums(&conn, "Solo").expect("albums");
        assert_eq!(al[0].album, "EP");
        assert_eq!(al[0].cover_path.as_deref(), Some("/b.mp3.jpg"));
        assert_eq!(tracks(&conn, "Solo", "EP").expect("tracks").len(), 1);
        drop(conn);
        std::fs::remove_file(&path).expect("cleanup");
    }

    #[test]
    fn artists_split_on_semicolons() {
        let (conn, path) = db("credits");
        let many = "Mario Winans; Enya; Sean \"Diddy\" Combs";
        add(
            &conn,
            "/c.flac",
            "I Don't Wanna Know",
            many,
            "VARIOUS ARTISTS",
            "Box Set",
        );
        add(&conn, "/d.flac", "Duet", "A; B", "", "Pair");
        let names: Vec<_> = artists(&conn)
            .expect("artists")
            .into_iter()
            .map(|a| a.name)
            .collect();
        assert_eq!(
            names,
            [
                "A",
                "B",
                "Enya",
                "Mario Winans",
                "Sean \"Diddy\" Combs",
                "VARIOUS ARTISTS"
            ]
        );
        assert_eq!(albums(&conn, "Enya").expect("albums")[0].album, "Box Set");
        assert_eq!(tracks(&conn, "Enya", "Box Set").expect("tracks").len(), 1);
        assert_eq!(
            tracks(&conn, "VARIOUS ARTISTS", "Box Set")
                .expect("tracks")
                .len(),
            1
        );
        assert_eq!(tracks(&conn, "B", "Pair").expect("tracks").len(), 1);
        // The Albums view opens an album by its full album artist.
        assert_eq!(tracks(&conn, "A; B", "Pair").expect("tracks").len(), 1);
        drop(conn);
        std::fs::remove_file(&path).expect("cleanup");
    }

    #[test]
    fn folders_count_and_list_recursively() {
        let (conn, path) = db("folders");
        add(&conn, "/m/A/1.mp3", "One", "X", "", "Y");
        add(&conn, "/m/A/CD2/2.mp3", "Two", "X", "", "Y");
        add(&conn, "/m/A_B/3.mp3", "Three", "X", "", "Y");
        add(&conn, "/m/AB/4.mp3", "Four", "X", "", "Y");
        let got = folders(&conn).expect("folders");
        assert!(got.contains(&("/m/A".to_owned(), 1)));
        assert!(got.contains(&("/m/A/CD2".to_owned(), 1)));
        assert_eq!(folder_tracks(&conn, "/m/A").expect("tracks").len(), 2);
        // `_` must not act as a wildcard, and /m/A must not match /m/AB.
        assert_eq!(folder_tracks(&conn, "/m/A_B").expect("tracks").len(), 1);
        assert_eq!(folder_tracks(&conn, "/m").expect("tracks").len(), 4);
        drop(conn);
        std::fs::remove_file(&path).expect("cleanup");
    }

    #[test]
    fn lookup_keeps_order_and_marks_unknown() {
        let (conn, path) = db("lookup");
        add(&conn, "/x/1.mp3", "One", "A", "", "L");
        add(&conn, "/x/2.mp3", "Two", "A", "", "L");
        let got = lookup(
            &conn,
            &["/x/2.mp3".into(), "/nope".into(), "/x/1.mp3".into()],
        )
        .expect("lookup");
        assert_eq!(
            got[0].as_ref().and_then(|t| t.title.as_deref()),
            Some("Two")
        );
        assert!(got[1].is_none());
        assert_eq!(
            got[2].as_ref().and_then(|t| t.title.as_deref()),
            Some("One")
        );
        drop(conn);
        std::fs::remove_file(&path).expect("cleanup");
    }

    #[test]
    fn issues_find_untagged_and_duplicate_tracks() {
        let (conn, path) = db("issues");
        add(&conn, "/i/1.mp3", "Song", "A", "", "L");
        add(&conn, "/i/2.mp3", "song", "a", "", "M");
        add(&conn, "/i/3.mp3", "Song", "A", "", "Live");
        add(&conn, "/i/4.mp3", "x", "Unknown Artist", "", " ");
        conn.execute_batch(
            "UPDATE tracks SET year = 2000, genre = 'Pop', track_no = 1, duration_ms = 1000;
             UPDATE tracks SET duration_ms = 9000 WHERE path = '/i/3.mp3';
             UPDATE tracks SET has_cover = 0, cover_path = NULL WHERE path = '/i/1.mp3';",
        )
        .expect("update");
        let got = issues(&conn).expect("issues");
        let want = [("artist", 1), ("album", 1), ("cover", 1), ("duplicate", 2)];
        assert_eq!(got, want.map(|(k, n)| (k.to_owned(), n)));
        for (name, n) in &got {
            assert_eq!(issue_tracks(&conn, name).expect("tracks").len() as i64, *n);
        }
        assert!(issue_tracks(&conn, "nope").is_err());
        drop(conn);
        std::fs::remove_file(&path).expect("cleanup");
    }

    #[test]
    fn all_albums_and_tracks_list_the_whole_library() {
        let (conn, path) = db("all_lists");
        add(&conn, "/a/2.mp3", "beta", "Zed", "", "Same Name");
        add(&conn, "/a/1.mp3", "Alpha", "Abe", "", "Same Name");
        add(&conn, "/a/3.mp3", "Gamma", "Abe", "", "");
        let albums = all_albums(&conn).expect("albums");
        let names: Vec<_> = albums.iter().map(|a| a.artist.as_str()).collect();
        assert_eq!(
            names,
            ["Abe", "Zed"],
            "same title, two artists, no untitled album"
        );
        let titles: Vec<_> = all_tracks(&conn)
            .expect("tracks")
            .into_iter()
            .filter_map(|t| t.title)
            .collect();
        assert_eq!(titles, ["Alpha", "beta", "Gamma"]);
        drop(conn);
        std::fs::remove_file(&path).expect("cleanup");
    }

    #[test]
    fn search_all_groups_artists_albums_and_tracks() {
        let (conn, path) = db("search_all");
        add(
            &conn,
            "/s/1.mp3",
            "Black Dog",
            "Led Zeppelin",
            "",
            "Led Zeppelin IV",
        );
        add(
            &conn,
            "/s/2.mp3",
            "Misty Mountain Hop",
            "Led Zeppelin",
            "",
            "Led Zeppelin IV",
        );
        add(&conn, "/s/3.mp3", "Zebra", "Other", "", "Stripes");
        let got = find_all(&conn, "zep").expect("search");
        assert_eq!(got.artists.len(), 1);
        assert_eq!(got.albums.len(), 1);
        assert_eq!(got.albums[0].track_count, 2);
        assert_eq!(got.tracks.len(), 2);
        let got = find_all(&conn, "led iv").expect("search");
        assert!(got.artists.is_empty());
        assert_eq!(got.albums.len(), 1);
        assert!(find_all(&conn, "  ").expect("search").tracks.is_empty());
        drop(conn);
        std::fs::remove_file(&path).expect("cleanup");
    }

    #[test]
    fn search_matches_prefix_and_tracks_updates() {
        let (conn, path) = db("search");
        add(&conn, "/h.mp3", "Hello World", "X", "", "Y");
        assert_eq!(find(&conn, "Hello").expect("search").len(), 1);
        assert_eq!(find(&conn, "hello wor\"ld").expect("search").len(), 0);
        assert!(find(&conn, "zzz").expect("search").is_empty());
        assert!(find(&conn, "  ").expect("search").is_empty());
        conn.execute("UPDATE tracks SET title = 'Bye' WHERE path = '/h.mp3'", [])
            .expect("update");
        assert!(find(&conn, "Hello").expect("search").is_empty());
        assert_eq!(find(&conn, "Bye").expect("search").len(), 1);
        conn.execute("DELETE FROM tracks", []).expect("delete");
        assert!(find(&conn, "Bye").expect("search").is_empty());
        drop(conn);
        std::fs::remove_file(&path).expect("cleanup");
    }
}
