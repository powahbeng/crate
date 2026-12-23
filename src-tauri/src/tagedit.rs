use crate::{db_path, open_db};
use lofty::config::WriteOptions;
use lofty::id3::v2::Id3v2Tag;
use lofty::picture::{MimeType, Picture, PictureType};
use lofty::prelude::*;
use lofty::read_from_path;
use lofty::tag::items::UNKNOWN_LANGUAGE;
use lofty::tag::{ItemValue, Tag, TagItem, TagType};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};

// None leaves the tag alone; Some("") clears it.
#[derive(Serialize, Deserialize, Debug, Default)]
pub struct TagEdits {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album_artist: Option<String>,
    pub album: Option<String>,
    pub year: Option<String>,
    pub track_no: Option<String>,
    pub disc_no: Option<String>,
    pub genre: Option<String>,
    // Fields from EXTRA by name. Only changed ones are sent; "" clears.
    #[serde(default)]
    pub extra: BTreeMap<String, String>,
}

// Free-text fields lofty maps for ID3v2, MP4, Vorbis and APE alike.
const EXTRA: [(&str, ItemKey); 9] = [
    ("composer", ItemKey::Composer),
    ("lyricist", ItemKey::Lyricist),
    ("conductor", ItemKey::Conductor),
    ("remixer", ItemKey::Remixer),
    ("label", ItemKey::Label),
    ("isrc", ItemKey::Isrc),
    ("copyright", ItemKey::CopyrightMessage),
    ("comment", ItemKey::Comment),
    ("lyrics", ItemKey::Lyrics),
];

fn extra_key(name: &str) -> Result<ItemKey, String> {
    EXTRA
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, k)| k.clone())
        .ok_or_else(|| format!("unknown tag field: {name}"))
}

#[derive(Serialize, Debug)]
pub struct FieldDiff {
    pub field: String,
    pub old: Option<String>,
    pub new: Option<String>,
    pub changed: bool,
}

#[tauri::command]
pub fn diff_tags(current: TagEdits, proposed: TagEdits) -> Vec<FieldDiff> {
    let fields = [
        ("title", current.title, proposed.title),
        ("artist", current.artist, proposed.artist),
        ("album_artist", current.album_artist, proposed.album_artist),
        ("album", current.album, proposed.album),
        ("year", current.year, proposed.year),
        ("track_no", current.track_no, proposed.track_no),
        ("disc_no", current.disc_no, proposed.disc_no),
        ("genre", current.genre, proposed.genre),
    ];
    fields
        .into_iter()
        .map(|(field, old, new)| FieldDiff {
            field: field.into(),
            changed: old != new,
            old,
            new,
        })
        .collect()
}

#[derive(Serialize, Debug)]
pub struct RenamePreview {
    pub from: String,
    pub to: String,
    pub conflict: bool,
}

// Numeric edits, parsed up front so a bad value fails before any file is touched.
// Outer None: leave alone. Inner None: clear.
struct Numbers {
    year: Option<Option<u32>>,
    track: Option<Option<u32>>,
    disc: Option<Option<u32>>,
}

fn number(field: &str, value: &Option<String>) -> Result<Option<Option<u32>>, String> {
    value
        .as_deref()
        .map(|s| match s.trim() {
            "" => Ok(None),
            n => n
                .parse()
                .map(Some)
                .map_err(|_| format!("{field} must be a number: {s}")),
        })
        .transpose()
}

impl Numbers {
    fn parse(edits: &TagEdits) -> Result<Self, String> {
        for name in edits.extra.keys() {
            extra_key(name)?;
        }
        Ok(Self {
            year: number("year", &edits.year)?,
            track: number("track", &edits.track_no)?,
            disc: number("disc", &edits.disc_no)?,
        })
    }
}

fn set_text(tag: &mut Tag, key: ItemKey, value: &Option<String>) {
    match value.as_deref().map(str::trim) {
        None => {}
        Some("") => tag.remove_key(&key),
        Some(v) => {
            tag.insert_text(key, v.to_owned());
        }
    }
}

fn apply_edits(tag: &mut Tag, edits: &TagEdits, nums: &Numbers) {
    set_text(tag, ItemKey::TrackTitle, &edits.title);
    set_text(tag, ItemKey::TrackArtist, &edits.artist);
    set_text(tag, ItemKey::AlbumArtist, &edits.album_artist);
    set_text(tag, ItemKey::AlbumTitle, &edits.album);
    set_text(tag, ItemKey::Genre, &edits.genre);
    for (name, value) in &edits.extra {
        if let Ok(key) = extra_key(name) {
            set_text(tag, key, &Some(value.clone()));
        }
    }
    match nums.year {
        Some(Some(n)) => {
            // A file can have both; set_year then changes only the date, but the year is read first.
            if tag.get(&ItemKey::Year).is_some() {
                tag.insert_text(ItemKey::Year, n.to_string());
            }
            tag.set_year(n);
        }
        Some(None) => tag.remove_year(),
        None => {}
    }
    match nums.track {
        Some(Some(n)) => tag.set_track(n),
        Some(None) => tag.remove_track(),
        None => {}
    }
    match nums.disc {
        Some(Some(n)) => tag.set_disk(n),
        Some(None) => tag.remove_disk(),
        None => {}
    }
}

// lofty writes ID3v2.4 unless told otherwise, so keep a v2.3 file at v2.3.
// v2.2 cannot be written by lofty and becomes v2.4.
fn is_id3v23(path: &Path) -> bool {
    let mut head = [0u8; 4];
    std::fs::File::open(path)
        .and_then(|mut f| f.read_exact(&mut head))
        .is_ok()
        && &head[..3] == b"ID3"
        && head[3] == 3
}

// Edits a temp copy in the same directory, then renames it over the original.
fn write_with(path: &Path, change: impl FnOnce(&mut Tag)) -> Result<(), String> {
    let mut file = read_from_path(path).map_err(|e| e.to_string())?;
    if file.primary_tag().is_none() {
        file.insert_tag(Tag::new(file.primary_tag_type()));
    }
    let tag = file.primary_tag_mut().ok_or("file has no writable tag")?;
    change(tag);

    let dir = path.parent().ok_or("path has no parent folder")?;
    let tmp = tempfile::Builder::new()
        .prefix(".crate-")
        .suffix(".tmp")
        .tempfile_in(dir)
        .map_err(|e| e.to_string())?;
    std::fs::copy(path, tmp.path()).map_err(|e| e.to_string())?;
    let options = WriteOptions::default().use_id3v23(is_id3v23(path));
    // Tag::save_to drops the year from ID3v2.3 files (lofty writes TDRC as plain text there),
    // so ID3v2 goes through Id3v2Tag, which builds a real timestamp frame.
    if tag.tag_type() == TagType::Id3v2 {
        Id3v2Tag::from(tag.clone()).save_to_path(tmp.path(), options)
    } else {
        tag.save_to_path(tmp.path(), options)
    }
    .map_err(|e| e.to_string())?;
    tmp.persist(path).map_err(|e| e.error.to_string())?;
    Ok(())
}

fn write_one(path: &Path, edits: &TagEdits, nums: &Numbers) -> Result<(), String> {
    write_with(path, |tag| apply_edits(tag, edits, nums))
}

// Re-reads the file so the row matches exactly what a rescan would store.
fn refresh_row(db: &Connection, path: &Path) -> Result<(), String> {
    let meta = std::fs::metadata(path).map_err(|e| e.to_string())?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let file = read_from_path(path).map_err(|e| e.to_string())?;
    let tag = file.primary_tag().or_else(|| file.first_tag());
    let text = |key: ItemKey| {
        tag.and_then(|t| t.get_string(&key))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    let int = |key: ItemKey| text(key).as_deref().and_then(crate::index::leading_int);
    // ID3v2 has no Year item; lofty keeps the year in RecordingDate.
    let year = tag.and_then(|t| t.year()).map(i64::from);
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned());
    let artist = text(ItemKey::TrackArtist);
    let album_artist = text(ItemKey::AlbumArtist).or_else(|| artist.clone());
    let changed = db
        .execute(
            "UPDATE tracks SET size=?1, mtime=?2, title=?3, artist=?4, album=?5,
             album_artist=?6, genre=?7, year=?8, track_no=?9, disc_no=?10 WHERE path=?11",
            params![
                meta.len() as i64,
                mtime,
                text(ItemKey::TrackTitle).or(stem),
                artist,
                text(ItemKey::AlbumTitle),
                album_artist,
                text(ItemKey::Genre),
                year,
                int(ItemKey::TrackNumber),
                int(ItemKey::DiscNumber),
                path.to_string_lossy(),
            ],
        )
        .map_err(|e| e.to_string())?;
    if changed == 0 {
        return Err("not in library".to_owned());
    }
    Ok(())
}

// Only files under the library root, with no `..` hops, may be touched.
pub(crate) fn check_path(root: &Path, path: &str) -> Result<(), String> {
    let p = Path::new(path);
    if !p.starts_with(root) || p.components().any(|c| c == std::path::Component::ParentDir) {
        return Err(format!("{path}: outside the library"));
    }
    Ok(())
}

fn in_library(db: &Connection, path: &str) -> Result<(), String> {
    db.query_row("SELECT 1 FROM tracks WHERE path = ?1", [path], |_| Ok(()))
        .optional()
        .map_err(|e| format!("{path}: {e}"))?
        .ok_or_else(|| format!("{path}: not in library"))
}

// One file and its edits, so a batch can give every track its own values.
#[derive(Deserialize, Debug)]
pub struct TagWrite {
    path: String,
    edits: TagEdits,
}

#[derive(Serialize, Debug)]
pub struct Failure {
    path: String,
    error: String,
}

// Old values by field name. A field can hold several values (two ARTIST tags), so keep them all.
type Was = BTreeMap<String, Vec<OldValue>>;

// Plain text, or a comment or lyrics frame with the language and description that ID3v2 needs.
#[derive(Serialize, Deserialize, Debug)]
#[serde(untagged)]
enum OldValue {
    Text(String),
    Frame(String, [u8; 3], String),
}

impl OldValue {
    fn of(item: &TagItem) -> Option<Self> {
        let text = item.value().text()?.to_owned();
        let plain = item.description().is_empty() && *item.lang() == UNKNOWN_LANGUAGE;
        Some(if plain {
            Self::Text(text)
        } else {
            Self::Frame(text, *item.lang(), item.description().to_owned())
        })
    }

    fn text(&self) -> &str {
        match self {
            Self::Text(t) | Self::Frame(t, ..) => t,
        }
    }

    fn item(&self, key: ItemKey) -> TagItem {
        let mut item = TagItem::new(key, ItemValue::Text(self.text().to_owned()));
        if let Self::Frame(_, lang, description) = self {
            item.set_lang(*lang);
            item.set_description(description.clone());
        }
        item
    }
}

const UNDO_STEPS: i64 = 20;

fn undo_key(field: &str) -> Result<ItemKey, String> {
    Ok(match field {
        "title" => ItemKey::TrackTitle,
        "artist" => ItemKey::TrackArtist,
        "album_artist" => ItemKey::AlbumArtist,
        "album" => ItemKey::AlbumTitle,
        "genre" => ItemKey::Genre,
        "track_no" => ItemKey::TrackNumber,
        "disc_no" => ItemKey::DiscNumber,
        "year" => ItemKey::Year,
        "date" => ItemKey::RecordingDate,
        extra => return extra_key(extra),
    })
}

fn touched(edits: &TagEdits) -> Vec<&str> {
    let mut out: Vec<&str> = [
        ("title", &edits.title),
        ("artist", &edits.artist),
        ("album_artist", &edits.album_artist),
        ("album", &edits.album),
        ("genre", &edits.genre),
        ("track_no", &edits.track_no),
        ("disc_no", &edits.disc_no),
        ("year", &edits.year),
        // A year edit can land in either item, depending on the format.
        ("date", &edits.year),
    ]
    .into_iter()
    .filter(|(_, v)| v.is_some())
    .map(|(f, _)| f)
    .collect();
    out.extend(edits.extra.keys().map(String::as_str));
    out
}

// What the edited fields hold now, read from the file or sheet itself: library rows have
// fallbacks (file name as title) that must not be written back as tags.
fn values_now(path: &str, edits: &TagEdits) -> Result<Was, String> {
    let fields = touched(edits);
    if let Some((cue, n)) = crate::cue::split_track_path(path) {
        let (sheet, _) =
            crate::cue::load(Path::new(cue))?.ok_or("the CUE sheet can no longer be read")?;
        let track = sheet.tracks.iter().find(|t| t.number == n);
        return Ok(fields
            .into_iter()
            .filter_map(|f| {
                let v = match f {
                    "title" => track.and_then(|t| t.title.clone()),
                    "artist" => track.and_then(|t| t.performer.clone()),
                    "album" => sheet.title.clone(),
                    "album_artist" => sheet.performer.clone(),
                    "year" => sheet.date.clone(),
                    "genre" => sheet.genre.clone(),
                    _ => return None,
                };
                Some((f.to_owned(), v.into_iter().map(OldValue::Text).collect()))
            })
            .collect());
    }
    let file = read_from_path(Path::new(path)).map_err(|e| e.to_string())?;
    fields
        .into_iter()
        .map(|f| {
            let key = undo_key(f)?;
            let values = file.primary_tag().map_or_else(Vec::new, |t| {
                t.get_items(&key).filter_map(OldValue::of).collect()
            });
            Ok((f.to_owned(), values))
        })
        .collect()
}

fn write_path(db: &Connection, path: &str, edits: &TagEdits) -> Result<(), String> {
    let nums = Numbers::parse(edits)?;
    match crate::cue::split_track_path(path) {
        Some((cue, n)) => {
            let cue = Path::new(cue);
            crate::cue::edit(cue, &[n], edits).and_then(|()| crate::index::reindex_cue(db, cue))
        }
        None => {
            let p = Path::new(path);
            write_one(p, edits, &nums).and_then(|()| refresh_row(db, p))
        }
    }
}

// Checks everything first, then writes each track and keeps going past failures. The old values
// are saved before each write, so a batch that stops halfway can still be undone.
fn write_all(db: &Connection, root: &Path, items: &[TagWrite]) -> Result<Vec<Failure>, String> {
    for w in items {
        Numbers::parse(&w.edits)?;
        check_path(root, &w.path)?;
        in_library(db, &w.path)?;
    }
    let batch: i64 = db
        .query_row("SELECT COALESCE(MAX(batch), 0) + 1 FROM undo", [], |r| {
            r.get(0)
        })
        .map_err(|e| e.to_string())?;
    let write = |w: &TagWrite| -> Result<(), String> {
        let was = values_now(&w.path, &w.edits)?;
        let was = serde_json::to_string(&was).map_err(|e| e.to_string())?;
        db.execute(
            "INSERT INTO undo (batch, path, was) VALUES (?1, ?2, ?3)",
            params![batch, w.path, was],
        )
        .map_err(|e| e.to_string())?;
        let id = db.last_insert_rowid();
        write_path(db, &w.path, &w.edits).inspect_err(|_| {
            let _ = db.execute("DELETE FROM undo WHERE id = ?1", [id]);
        })
    };
    let failures = items
        .iter()
        .filter_map(|w| {
            write(w).err().map(|error| Failure {
                path: w.path.clone(),
                error,
            })
        })
        .collect();
    db.execute("DELETE FROM undo WHERE batch <= ?1", [batch - UNDO_STEPS])
        .map_err(|e| e.to_string())?;
    Ok(failures)
}

fn restore(db: &Connection, path: &str, was: &Was) -> Result<(), String> {
    if crate::cue::split_track_path(path).is_some() {
        let one = |f: &str| {
            was.get(f)
                .map(|v| v.first().map_or("", OldValue::text).to_owned())
        };
        let edits = TagEdits {
            title: one("title"),
            artist: one("artist"),
            album: one("album"),
            album_artist: one("album_artist"),
            year: one("year"),
            genre: one("genre"),
            ..Default::default()
        };
        // Not write_path: a sheet's date can be more than a plain year.
        let (cue, n) = crate::cue::split_track_path(path).ok_or("not a CUE track")?;
        let cue = Path::new(cue);
        crate::cue::edit(cue, &[n], &edits)?;
        return crate::index::reindex_cue(db, cue);
    }
    let old = was
        .iter()
        .map(|(f, v)| Ok((undo_key(f)?, v)))
        .collect::<Result<Vec<_>, String>>()?;
    write_with(Path::new(path), |tag| {
        for (key, values) in old {
            tag.remove_key(&key);
            for v in values {
                tag.push(v.item(key.clone()));
            }
        }
    })?;
    refresh_row(db, Path::new(path))
}

#[derive(Serialize, Debug)]
pub struct Undone {
    count: usize,
    failures: Vec<Failure>,
}

// Puts back the latest batch that touched tracks still in the library. Tracks that fail keep
// their undo entry, so it can be tried again.
fn undo_last(db: &Connection, root: &Path) -> Result<Undone, String> {
    let rows: Vec<(i64, String, String)> = db
        .prepare(
            "SELECT id, path, was FROM undo WHERE path IN (SELECT path FROM tracks) AND batch =
               (SELECT MAX(batch) FROM undo WHERE path IN (SELECT path FROM tracks))
             ORDER BY id DESC",
        )
        .map_err(|e| e.to_string())?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .map_err(|e| e.to_string())?
        .collect::<Result<_, _>>()
        .map_err(|e| e.to_string())?;
    let mut out = Undone {
        count: 0,
        failures: Vec::new(),
    };
    for (id, path, was) in rows {
        let done = check_path(root, &path)
            .and_then(|()| serde_json::from_str(&was).map_err(|e| e.to_string()))
            .and_then(|was: Was| restore(db, &path, &was))
            .and_then(|()| {
                db.execute("DELETE FROM undo WHERE id = ?1", [id])
                    .map_err(|e| e.to_string())
            });
        match done {
            Ok(_) => out.count += 1,
            Err(error) => out.failures.push(Failure { path, error }),
        }
    }
    Ok(out)
}

fn read_extra(path: &Path) -> Result<BTreeMap<String, String>, String> {
    let file = read_from_path(path).map_err(|e| e.to_string())?;
    let tag = file.primary_tag().or_else(|| file.first_tag());
    Ok(EXTRA
        .iter()
        .filter_map(|(name, key)| Some((name.to_string(), tag?.get_string(key)?.to_owned())))
        .collect())
}

#[derive(Serialize, Debug)]
pub struct FileInfo {
    format: String,
    tag: Option<String>,
    bitrate: Option<u32>,
    sample_rate: Option<u32>,
    bit_depth: Option<u8>,
    channels: Option<u8>,
    size: u64,
    modified: Option<u64>,
    folder_modified: Option<u64>,
}

fn secs(meta: &std::fs::Metadata) -> Option<u64> {
    meta.modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .map(|d| d.as_secs())
}

fn file_info_of(path: &Path) -> Result<FileInfo, String> {
    let file = read_from_path(path).map_err(|e| e.to_string())?;
    let meta = std::fs::metadata(path).map_err(|e| e.to_string())?;
    let folder = path.parent().and_then(|d| std::fs::metadata(d).ok());
    let props = file.properties();
    // Report the tag a write would land in, not just one that already exists.
    let tag = match file.primary_tag_type() {
        TagType::Id3v2 if is_id3v23(path) => "ID3v2.3".to_owned(),
        TagType::Id3v2 => "ID3v2.4".to_owned(),
        TagType::Mp4Ilst => "MP4".to_owned(),
        TagType::VorbisComments => "Vorbis comments".to_owned(),
        other => format!("{other:?}"),
    };
    Ok(FileInfo {
        format: format!("{:?}", file.file_type()),
        tag: Some(tag),
        bitrate: props.audio_bitrate().or(props.overall_bitrate()),
        sample_rate: props.sample_rate(),
        bit_depth: props.bit_depth(),
        channels: props.channels(),
        size: meta.len(),
        modified: secs(&meta),
        folder_modified: folder.as_ref().and_then(secs),
    })
}

fn read_all(
    db: &Connection,
    root: &Path,
    paths: &[String],
) -> Result<Vec<BTreeMap<String, String>>, String> {
    paths
        .iter()
        .map(|path| {
            check_path(root, path)?;
            in_library(db, path)?;
            if crate::cue::split_track_path(path).is_some() {
                return Ok(BTreeMap::new());
            }
            read_extra(Path::new(path)).map_err(|e| format!("{path}: {e}"))
        })
        .collect()
}

fn cover_mime(image: &Path) -> Result<MimeType, String> {
    let ext = image
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "jpg" | "jpeg" => Ok(MimeType::Jpeg),
        "png" => Ok(MimeType::Png),
        "gif" => Ok(MimeType::Gif),
        "bmp" => Ok(MimeType::Bmp),
        "tif" | "tiff" => Ok(MimeType::Tiff),
        _ => Err(format!("{}: not a supported image type", image.display())),
    }
}

// The given tracks plus every other track on their albums. Tracks with no album stay alone,
// so "Unknown album" never pulls in unrelated files.
fn with_album_mates(db: &Connection, paths: &[String]) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = paths.to_vec();
    let mut seen: HashSet<String> = paths.iter().cloned().collect();
    let mut stmt = db
        .prepare(
            "SELECT t.path FROM tracks s JOIN tracks t
               ON COALESCE(NULLIF(t.album_artist, ''), t.artist, '') =
                  COALESCE(NULLIF(s.album_artist, ''), s.artist, '')
              AND t.album = s.album
             WHERE s.path = ?1 AND COALESCE(s.album, '') != ''
             ORDER BY t.path",
        )
        .map_err(|e| e.to_string())?;
    for path in paths {
        let mates = stmt
            .query_map([path], |r| r.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        for mate in mates {
            let mate = mate.map_err(|e| e.to_string())?;
            if seen.insert(mate.clone()) {
                out.push(mate);
            }
        }
    }
    Ok(out)
}

// Replaces all embedded pictures with the image as front cover, or removes them when `image`
// is None, then points the row at the new cover. CUE tracks change their shared album file once.
fn cover_all(
    db: &Connection,
    root: &Path,
    paths: &[String],
    image: Option<&Path>,
) -> Result<(), String> {
    let picture = match image {
        Some(img) => Some((
            cover_mime(img)?,
            std::fs::read(img).map_err(|e| format!("{}: {e}", img.display()))?,
        )),
        None => None,
    };
    let apply = |tag: &mut Tag| {
        while !tag.pictures().is_empty() {
            tag.remove_picture(0);
        }
        if let Some((mime, bytes)) = &picture {
            tag.push_picture(Picture::new_unchecked(
                PictureType::CoverFront,
                Some(mime.clone()),
                None,
                bytes.clone(),
            ));
        }
    };
    for path in paths {
        check_path(root, path)?;
        in_library(db, path)?;
    }
    // A removed cover falls back to a cover.jpg-style file in the folder, like a rescan would.
    let row_cover = |path: &str| -> Option<String> {
        match image {
            Some(img) => Some(img.to_string_lossy().into_owned()),
            None => crate::index::find_sidecar(Path::new(path).parent()?),
        }
    };
    let mut done_audio = HashSet::new();
    for path in paths {
        let audio: Option<String> = db
            .query_row(
                "SELECT audio_path FROM tracks WHERE path = ?1",
                [path],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        let file = audio.as_deref().unwrap_or(path);
        if done_audio.insert(file.to_owned()) {
            check_path(root, file)?;
            write_with(Path::new(file), apply).map_err(|e| format!("{file}: {e}"))?;
            if audio.is_none() {
                refresh_row(db, Path::new(file)).map_err(|e| format!("{path}: {e}"))?;
            }
        }
        db.execute(
            "UPDATE tracks SET has_cover = ?1, cover_path = ?2 WHERE path = ?3",
            params![image.is_some(), row_cover(path), path],
        )
        .map_err(|e| format!("{path}: {e}"))?;
    }
    Ok(())
}

struct Row {
    album_artist: Option<String>,
    artist: Option<String>,
    album: Option<String>,
    title: Option<String>,
    year: Option<String>,
    track: Option<String>,
    disc: Option<String>,
    genre: Option<String>,
}

fn load_row(db: &Connection, path: &str) -> Result<Row, String> {
    db.query_row(
        "SELECT COALESCE(NULLIF(album_artist, ''), artist), artist, album, title,
                CAST(year AS TEXT), CAST(track_no AS TEXT), CAST(disc_no AS TEXT), genre
         FROM tracks WHERE path = ?1",
        [path],
        |r| {
            Ok(Row {
                album_artist: r.get(0)?,
                artist: r.get(1)?,
                album: r.get(2)?,
                title: r.get(3)?,
                year: r.get(4)?,
                track: r.get(5)?,
                disc: r.get(6)?,
                genre: r.get(7)?,
            })
        },
    )
    .optional()
    .map_err(|e| format!("{path}: {e}"))?
    .ok_or_else(|| format!("{path}: not in library"))
}

// Missing or empty becomes "Unknown"; track and disc pad to two digits.
fn token(name: &str, row: &Row) -> Result<String, String> {
    let value = match name {
        "albumartist" => &row.album_artist,
        "artist" => &row.artist,
        "album" => &row.album,
        "title" => &row.title,
        "year" => &row.year,
        "track" => &row.track,
        "disc" => &row.disc,
        "genre" => &row.genre,
        _ => return Err(format!("unknown field %{{{name}}} in pattern")),
    };
    let value = value.as_deref().map(str::trim).filter(|s| !s.is_empty());
    Ok(match (name, value) {
        (_, None) => "Unknown".to_owned(),
        ("track" | "disc", Some(v)) => v
            .parse::<u32>()
            .map_or_else(|_| v.to_owned(), |n| format!("{n:02}")),
        (_, Some(v)) => v.to_owned(),
    })
}

fn expand(segment: &str, row: &Row) -> Result<String, String> {
    let mut out = String::new();
    let mut rest = segment;
    while let Some(i) = rest.find("%{") {
        out.push_str(&rest[..i]);
        let after = &rest[i + 2..];
        let end = after.find('}').ok_or("unclosed %{ in pattern")?;
        out.push_str(&token(&after[..end], row)?);
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

// exFAT-safe: no reserved characters, no trailing dots or spaces, never empty or "..".
fn clean(segment: &str) -> String {
    let s: String = segment
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    match s.trim_start().trim_end_matches([' ', '.']) {
        "" => "Unknown".to_owned(),
        s => s.to_owned(),
    }
}

fn target(root: &Path, pattern: &str, row: &Row, from: &Path) -> Result<PathBuf, String> {
    if pattern.split('/').any(|s| matches!(s.trim(), "." | "..")) {
        return Err("pattern must not contain . or .. segments".to_owned());
    }
    let mut segments = pattern
        .split('/')
        .filter(|s| !s.is_empty())
        .map(|s| expand(s, row).map(|v| clean(&v)))
        .collect::<Result<Vec<_>, _>>()?;
    let last = segments.last_mut().ok_or("pattern is empty")?;
    if let Some(ext) = from.extension() {
        last.push('.');
        last.push_str(&clean(&ext.to_string_lossy()));
    }
    Ok(segments.iter().fold(root.to_path_buf(), |p, s| p.join(s)))
}

// A pattern piece: text that must be there, or a field to read.
enum Piece {
    Text(String),
    Field(String),
}

fn pieces(segment: &str) -> Result<Vec<Piece>, String> {
    let mut out = Vec::new();
    let mut rest = segment;
    while let Some(i) = rest.find("%{") {
        if i > 0 {
            out.push(Piece::Text(rest[..i].to_owned()));
        } else if matches!(out.last(), Some(Piece::Field(_))) {
            return Err("pattern needs some text between two fields".to_owned());
        }
        let after = &rest[i + 2..];
        let end = after.find('}').ok_or("unclosed %{ in pattern")?;
        let name = &after[..end];
        if ![
            "albumartist",
            "artist",
            "album",
            "title",
            "year",
            "track",
            "disc",
            "genre",
        ]
        .contains(&name)
        {
            return Err(format!("unknown field %{{{name}}} in pattern"));
        }
        out.push(Piece::Field(name.to_owned()));
        rest = &after[end + 1..];
    }
    if !rest.is_empty() {
        out.push(Piece::Text(rest.to_owned()));
    }
    Ok(out)
}

// Reads `text` along the pieces. A field ends at the first place that lets the rest fit, so
// "%{artist} - %{title}" reads "A - B - C" as A and "B - C".
fn read_pieces(pieces: &[Piece], text: &str, out: &mut Vec<(String, String)>) -> bool {
    match pieces {
        [] => text.is_empty(),
        [Piece::Text(t), rest @ ..] => text
            .strip_prefix(t.as_str())
            .is_some_and(|left| read_pieces(rest, left, out)),
        [Piece::Field(name), rest @ ..] => {
            let ends: Vec<usize> = match rest.first() {
                Some(Piece::Text(t)) => text.match_indices(t.as_str()).map(|(i, _)| i).collect(),
                _ => vec![text.len()],
            };
            ends.into_iter().any(|end| {
                let value = text[..end].trim();
                let number = matches!(name.as_str(), "track" | "disc" | "year");
                if value.is_empty() || (number && value.parse::<u32>().is_err()) {
                    return false;
                }
                let had = out.len();
                out.push((name.clone(), value.to_owned()));
                let fits = read_pieces(rest, &text[end..], out);
                if !fits {
                    out.truncate(had);
                }
                fits
            })
        }
    }
}

// Tags read from a file's name and folders, the reverse of renaming. None when it doesn't fit.
fn tags_from_name(rel: &Path, pattern: &[Vec<Piece>]) -> Option<TagEdits> {
    let rel = rel.with_extension("");
    let parts: Vec<_> = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect();
    let mut found = Vec::new();
    let from = parts.len().checked_sub(pattern.len())?;
    for (segment, part) in pattern.iter().zip(&parts[from..]) {
        if !read_pieces(segment, part, &mut found) {
            return None;
        }
    }
    let mut edits = TagEdits::default();
    for (name, value) in found {
        // "01" is stored as 1, like the tag panel does.
        let plain = value.parse::<u32>().map(|n| n.to_string());
        match name.as_str() {
            "albumartist" => edits.album_artist = Some(value),
            "artist" => edits.artist = Some(value),
            "album" => edits.album = Some(value),
            "title" => edits.title = Some(value),
            "genre" => edits.genre = Some(value),
            "year" => edits.year = plain.ok(),
            "track" => edits.track_no = plain.ok(),
            _ => edits.disc_no = plain.ok(),
        }
    }
    Some(edits)
}

#[derive(Serialize, Debug)]
pub struct NameTags {
    path: String,
    edits: Option<TagEdits>,
}

fn names_to_tags(root: &Path, paths: &[String], pattern: &str) -> Result<Vec<NameTags>, String> {
    let pattern = pattern
        .split('/')
        .filter(|s| !s.is_empty())
        .map(pieces)
        .collect::<Result<Vec<_>, _>>()?;
    if pattern.is_empty() {
        return Err("pattern is empty".to_owned());
    }
    paths
        .iter()
        .map(|path| {
            check_path(root, path)?;
            // Only the part below the library folder, so its own name is never read as a tag.
            let rel = Path::new(path)
                .strip_prefix(root)
                .map_err(|e| e.to_string())?;
            let cue = crate::cue::split_track_path(path).is_some();
            Ok(NameTags {
                path: path.clone(),
                edits: if cue {
                    None
                } else {
                    tags_from_name(rel, &pattern)
                },
            })
        })
        .collect()
}

fn same_file(a: &Path, b: &Path) -> bool {
    matches!((a.canonicalize(), b.canonicalize()), (Ok(x), Ok(y)) if x == y)
}

fn preview(
    db: &Connection,
    root: &Path,
    paths: &[String],
    pattern: &str,
) -> Result<Vec<RenamePreview>, String> {
    let mut taken = HashSet::new();
    paths
        .iter()
        .map(|path| {
            if crate::cue::split_track_path(path).is_some() {
                return Err(format!(
                    "{path}: CUE tracks share one file and cannot be renamed"
                ));
            }
            check_path(root, path)?;
            let from = PathBuf::from(path);
            let to = target(root, pattern, &load_row(db, path)?, &from)?;
            // Two selected tracks landing on one name conflict too.
            let conflict =
                !taken.insert(to.clone()) || (to != from && to.exists() && !same_file(&from, &to));
            Ok(RenamePreview {
                from: path.clone(),
                to: to.to_string_lossy().into_owned(),
                conflict,
            })
        })
        .collect()
}

fn move_file(from: &Path, to: &Path) -> Result<(), String> {
    if let Some(dir) = to.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    match std::fs::rename(from, to) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == ErrorKind::CrossesDevices => {
            // A failed copy or delete removes the new file, so no duplicate is left.
            std::fs::copy(from, to)
                .and_then(|_| std::fs::remove_file(from))
                .map_err(|e| {
                    let _ = std::fs::remove_file(to);
                    e.to_string()
                })
        }
        Err(e) => Err(e.to_string()),
    }
}

// Moves the file, then the DB row; a DB failure moves the file back.
fn move_tracked(db: &Connection, from: &str, to: &str) -> Result<(), String> {
    move_file(Path::new(from), Path::new(to))?;
    db.execute("UPDATE tracks SET path = ?1 WHERE path = ?2", [to, from])
        .map_err(|e| match move_file(Path::new(to), Path::new(from)) {
            Ok(()) => e.to_string(),
            Err(back) => format!("{e}; could not move file back from {to}: {back}"),
        })?;
    // Undo entries follow the file. Failing here only costs undo for this track.
    let _ = db.execute("UPDATE undo SET path = ?1 WHERE path = ?2", [to, from]);
    Ok(())
}

fn apply(db: &Connection, root: &Path, paths: &[String], pattern: &str) -> Result<(), String> {
    let mut errors = Vec::new();
    for p in preview(db, root, paths, pattern)? {
        if p.from == p.to {
            continue;
        }
        if p.conflict {
            errors.push(format!("{}: target exists: {}", p.from, p.to));
            continue;
        }
        if let Err(e) = move_tracked(db, &p.from, &p.to) {
            errors.push(format!("{}: {e}", p.from));
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("\n"))
    }
}

// Runs a job off the UI thread with the DB and the library root.
pub(crate) async fn blocking<T: Send + 'static>(
    app: tauri::AppHandle,
    job: impl FnOnce(&Connection, &Path) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let db = open_db(&db_path(&app)?)?;
        let root: String = db
            .query_row("SELECT value FROM settings WHERE key = 'root'", [], |r| {
                r.get(0)
            })
            .optional()
            .map_err(|e| e.to_string())?
            .ok_or("no root set")?;
        job(&db, Path::new(&root))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn write_tags(
    app: tauri::AppHandle,
    items: Vec<TagWrite>,
) -> Result<Vec<Failure>, String> {
    blocking(app, move |db, root| write_all(db, root, &items)).await
}

#[tauri::command]
pub async fn undo_tags(app: tauri::AppHandle) -> Result<Undone, String> {
    blocking(app, undo_last).await
}

#[tauri::command]
pub async fn read_tags(
    app: tauri::AppHandle,
    paths: Vec<String>,
) -> Result<Vec<BTreeMap<String, String>>, String> {
    blocking(app, move |db, root| read_all(db, root, &paths)).await
}

#[tauri::command]
pub async fn file_info(app: tauri::AppHandle, path: String) -> Result<FileInfo, String> {
    blocking(app, move |db, root| {
        check_path(root, &path)?;
        in_library(db, &path)?;
        let audio: Option<String> = db
            .query_row(
                "SELECT audio_path FROM tracks WHERE path = ?1",
                [&path],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        let mut info = file_info_of(Path::new(audio.as_deref().unwrap_or(&path)))
            .map_err(|e| format!("{path}: {e}"))?;
        if audio.is_some() {
            info.tag = Some("CUE sheet".into());
        }
        Ok(info)
    })
    .await
}

#[tauri::command]
pub async fn set_cover(
    app: tauri::AppHandle,
    paths: Vec<String>,
    image_path: Option<String>,
    whole_album: bool,
) -> Result<usize, String> {
    blocking(app, move |db, root| {
        let paths = if whole_album {
            with_album_mates(db, &paths)?
        } else {
            paths
        };
        cover_all(db, root, &paths, image_path.as_deref().map(Path::new)).map(|()| paths.len())
    })
    .await
}

#[tauri::command]
pub async fn tags_from_names(
    app: tauri::AppHandle,
    paths: Vec<String>,
    pattern: String,
) -> Result<Vec<NameTags>, String> {
    blocking(app, move |_, root| names_to_tags(root, &paths, &pattern)).await
}

#[tauri::command]
pub async fn preview_rename(
    app: tauri::AppHandle,
    paths: Vec<String>,
    pattern: String,
) -> Result<Vec<RenamePreview>, String> {
    blocking(app, move |db, root| preview(db, root, &paths, &pattern)).await
}

#[tauri::command]
pub async fn apply_rename(
    app: tauri::AppHandle,
    paths: Vec<String>,
    pattern: String,
) -> Result<(), String> {
    blocking(app, move |db, root| apply(db, root, &paths, &pattern)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_db() -> Connection {
        open_db(Path::new(":memory:")).expect("open database")
    }

    // The same edits for every path; a failed file is an error, as the older tests expect.
    fn write_same(
        db: &Connection,
        root: &Path,
        paths: &[String],
        edits: &TagEdits,
    ) -> Result<(), String> {
        let json = serde_json::to_value(edits).expect("edits");
        let items: Vec<TagWrite> = paths
            .iter()
            .map(|p| TagWrite {
                path: p.clone(),
                edits: serde_json::from_value(json.clone()).expect("edits"),
            })
            .collect();
        match write_all(db, root, &items)?.first() {
            Some(f) => Err(format!("{}: {}", f.path, f.error)),
            None => Ok(()),
        }
    }

    // Artist, title and recording date as the file has them, every value.
    fn stored(path: &Path) -> Vec<String> {
        let file = read_from_path(path).expect("read");
        let tag = file.primary_tag().expect("tag");
        [
            ItemKey::TrackArtist,
            ItemKey::TrackTitle,
            ItemKey::RecordingDate,
        ]
        .iter()
        .flat_map(|k| tag.get_strings(k).map(str::to_owned).collect::<Vec<_>>())
        .collect()
    }

    #[test]
    fn undo_restores_every_value_and_steps_back_through_batches() {
        let dir = tempfile::tempdir().expect("temp dir");
        let db = test_db();
        let path = flac(dir.path(), "a.flac");
        write_with(&path, |tag| {
            for a in ["One", "Two"] {
                tag.push(TagItem::new(
                    ItemKey::TrackArtist,
                    ItemValue::Text(a.into()),
                ));
            }
            tag.insert_text(ItemKey::RecordingDate, "1999-05-04".into());
        })
        .expect("seed");
        let before = stored(&path);
        assert_eq!(before, ["One", "Two", "1999-05-04"]);
        let p = add(&db, &path);
        let first = TagEdits {
            artist: Some("X".into()),
            title: Some("T".into()),
            year: Some("2001".into()),
            ..Default::default()
        };
        let second = TagEdits {
            artist: Some("Y".into()),
            ..Default::default()
        };
        write_same(&db, dir.path(), std::slice::from_ref(&p), &first).expect("first");
        let middle = stored(&path);
        write_same(&db, dir.path(), std::slice::from_ref(&p), &second).expect("second");

        assert_eq!(undo_last(&db, dir.path()).expect("undo").count, 1);
        assert_eq!(stored(&path), middle);
        assert_eq!(undo_last(&db, dir.path()).expect("undo").count, 1);
        assert_eq!(stored(&path), before);
        assert_eq!(undo_last(&db, dir.path()).expect("undo").count, 0);
    }

    #[test]
    fn file_names_become_tags() {
        let read = |path: &str, pattern: &str| {
            names_to_tags(Path::new("/m"), &[path.to_owned()], pattern)
                .map(|mut v| v.remove(0).edits)
        };
        let t = read(
            "/m/Band/LP (1999)/01. A - B.flac",
            "%{artist}/%{album} (%{year})/%{track}. %{title}",
        )
        .expect("pattern")
        .expect("fits");
        assert_eq!(t.artist.as_deref(), Some("Band"));
        assert_eq!(t.album.as_deref(), Some("LP"));
        assert_eq!(t.year.as_deref(), Some("1999"));
        assert_eq!(t.track_no.as_deref(), Some("1"));
        assert_eq!(t.title.as_deref(), Some("A - B"));
        assert!(t.genre.is_none());

        let t = read("/m/x/A - B - C.mp3", "%{artist} - %{title}").expect("pattern");
        assert_eq!(t.expect("fits").title.as_deref(), Some("B - C"));
        // Not a number, too few folders (the library folder is not one), and CUE tracks.
        assert!(
            read("/m/Intro.mp3", "%{track} %{title}")
                .expect("p")
                .is_none()
        );
        assert!(read("/m/A.mp3", "%{artist}/%{title}").expect("p").is_none());
        assert!(read("/m/a.cue#01", "%{title}").expect("p").is_none());
        // Names with dots keep everything before the real extension; text outside ASCII is fine.
        let t = read("/m/Björk - Jóga vol.2.mp3", "%{artist} - %{title}").expect("p");
        assert_eq!(t.expect("fits").title.as_deref(), Some("Jóga vol.2"));
        for bad in ["", "%{nope}", "%{title", "%{track}%{title}"] {
            assert!(read("/m/a.mp3", bad).is_err(), "{bad}");
        }
        assert!(read("/other/a.mp3", "%{title}").is_err());
    }

    #[test]
    fn undo_keeps_comment_language_and_description() {
        let dir = tempfile::tempdir().expect("temp dir");
        let db = test_db();
        let path = mp3(dir.path(), "a.mp3", false, Some("A"));
        write_with(&path, |tag| {
            for (text, lang, about) in [("My note", *b"eng", ""), ("0000AAAA", *b"eng", "iTunNORM")]
            {
                tag.push(OldValue::Frame(text.into(), lang, about.into()).item(ItemKey::Comment));
            }
        })
        .expect("seed");
        let comments = || {
            let file = read_from_path(&path).expect("read");
            let tag = file.primary_tag().expect("tag");
            let mut all: Vec<_> = tag
                .get_items(&ItemKey::Comment)
                .map(|i| {
                    let text = i.value().text().unwrap_or_default().to_owned();
                    (text, *i.lang(), i.description().to_owned())
                })
                .collect();
            all.sort();
            all
        };
        let before = comments();
        assert_eq!(before.len(), 2);
        let p = add(&db, &path);
        let mut edits = TagEdits::default();
        edits.extra.insert("comment".into(), "New".into());
        write_same(&db, dir.path(), &[p], &edits).expect("write");
        assert_ne!(comments(), before);
        assert_eq!(undo_last(&db, dir.path()).expect("undo").count, 1);
        assert_eq!(comments(), before);
    }

    #[test]
    fn a_year_edit_shows_when_the_file_has_year_and_date() {
        let dir = tempfile::tempdir().expect("temp dir");
        let db = test_db();
        let path = flac(dir.path(), "a.flac");
        write_with(&path, |tag| {
            tag.insert_text(ItemKey::Year, "1999".into());
            tag.insert_text(ItemKey::RecordingDate, "1999-05-04".into());
        })
        .expect("seed");
        let p = add(&db, &path);
        let edits = TagEdits {
            year: Some("2001".into()),
            ..Default::default()
        };
        write_same(&db, dir.path(), &[p], &edits).expect("write");
        let year: i64 = db
            .query_row("SELECT year FROM tracks", [], |r| r.get(0))
            .expect("year");
        assert_eq!(year, 2001);
        assert_eq!(stored(&path), ["2001-05-04"]);
    }

    #[test]
    fn undo_follows_a_renamed_file() {
        let dir = tempfile::tempdir().expect("temp dir");
        let db = test_db();
        let path = mp3(dir.path(), "a.mp3", true, Some("Old"));
        let p = add(&db, &path);
        let edits = TagEdits {
            artist: Some("New".into()),
            ..Default::default()
        };
        write_same(&db, dir.path(), std::slice::from_ref(&p), &edits).expect("write");
        let to = dir.path().join("b.mp3");
        move_tracked(&db, &p, &to.to_string_lossy()).expect("rename");
        assert_eq!(undo_last(&db, dir.path()).expect("undo").count, 1);
        assert_eq!(stored(&to), ["Old"]);
        assert_eq!(header(&to)[3], 3, "stays ID3v2.3");
    }

    #[test]
    fn undo_puts_a_cue_sheet_back() {
        let dir = tempfile::tempdir().expect("temp dir");
        let db = test_db();
        flac(dir.path(), "LP.flac");
        let cue = dir.path().join("LP.cue");
        let text = "PERFORMER \"A\"\nTITLE \"LP\"\nREM DATE 1999-05-04\nFILE \"LP.flac\" WAVE\n  TRACK 01 AUDIO\n    TITLE \"One\"\n    INDEX 01 00:00:00\n  TRACK 02 AUDIO\n    TITLE \"Two\"\n    INDEX 01 01:00:00\n";
        std::fs::write(&cue, text).expect("cue");
        let paths = [
            crate::cue::track_path(&cue, 1),
            crate::cue::track_path(&cue, 2),
        ];
        crate::index::scan(dir.path(), &db, &dir.path().join("cache"), |_, _| {}).expect("scan");
        let edits = TagEdits {
            artist: Some("B".into()),
            album: Some("Other".into()),
            year: Some("2001".into()),
            ..Default::default()
        };
        write_same(&db, dir.path(), &paths, &edits).expect("write");
        assert_ne!(std::fs::read_to_string(&cue).expect("read"), text);
        assert_eq!(undo_last(&db, dir.path()).expect("undo").count, 2);
        // Quoting may differ, so compare what the sheets say.
        assert_eq!(
            crate::cue::parse(&std::fs::read_to_string(&cue).expect("read")),
            crate::cue::parse(text)
        );
    }

    #[test]
    fn a_failed_track_does_not_stop_the_batch() {
        let dir = tempfile::tempdir().expect("temp dir");
        let db = test_db();
        let bad = dir.path().join("bad.mp3");
        std::fs::write(&bad, b"not audio").expect("write");
        let bad = add(&db, &bad);
        let good = mp3(dir.path(), "good.mp3", false, Some("Old"));
        let good_p = add(&db, &good);
        let items: Vec<TagWrite> = [&bad, &good_p]
            .into_iter()
            .map(|p| TagWrite {
                path: p.clone(),
                edits: TagEdits {
                    artist: Some("New".into()),
                    ..Default::default()
                },
            })
            .collect();
        let failed = write_all(&db, dir.path(), &items).expect("write");
        assert_eq!(failed.len(), 1);
        assert_eq!(failed[0].path, bad);
        assert_eq!(stored(&good), ["New"]);
        assert_eq!(undo_last(&db, dir.path()).expect("undo").count, 1);
        assert_eq!(stored(&good), ["Old"]);
    }

    // Five silent MPEG1 Layer III frames (128 kbps, 44.1 kHz, 417 bytes each).
    fn mp3(dir: &Path, name: &str, v23: bool, artist: Option<&str>) -> PathBuf {
        let mut bytes = Vec::new();
        for _ in 0..5 {
            bytes.extend_from_slice(&[0xFF, 0xFB, 0x90, 0x00]);
            bytes.resize(bytes.len() + 413, 0);
        }
        let path = dir.join(name);
        std::fs::write(&path, bytes).expect("write mp3");
        if let Some(artist) = artist {
            let mut tag = Tag::new(TagType::Id3v2);
            tag.set_artist(artist.to_owned());
            tag.save_to_path(&path, WriteOptions::default().use_id3v23(v23))
                .expect("seed tag");
        }
        path
    }

    fn add(db: &Connection, path: &Path) -> String {
        let p = path.to_string_lossy().into_owned();
        db.execute(
            "INSERT INTO tracks (path, size, mtime) VALUES (?1, 0, 0)",
            [&p],
        )
        .expect("insert row");
        p
    }

    fn header(path: &Path) -> [u8; 4] {
        let mut head = [0u8; 4];
        std::fs::File::open(path)
            .and_then(|mut f| f.read_exact(&mut head))
            .expect("read header");
        head
    }

    fn mp4_atom(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut out = ((body.len() + 8) as u32).to_be_bytes().to_vec();
        out.extend_from_slice(kind);
        out.extend_from_slice(body);
        out
    }

    // Bare M4A: ftyp, one soun track (mdhd + hdlr) and an mdat. No tags yet.
    fn m4a(dir: &Path, name: &str) -> PathBuf {
        let mut mdhd = vec![0u8; 12];
        mdhd.extend_from_slice(&44100u32.to_be_bytes());
        mdhd.extend_from_slice(&[0u8; 8]);
        let mut hdlr = vec![0u8; 8];
        hdlr.extend_from_slice(b"soun");
        hdlr.extend_from_slice(&[0u8; 13]);
        let mdia = [mp4_atom(b"mdhd", &mdhd), mp4_atom(b"hdlr", &hdlr)].concat();
        let trak = mp4_atom(b"trak", &mp4_atom(b"mdia", &mdia));
        let mut bytes = mp4_atom(b"ftyp", b"M4A \0\0\0\0M4A isom");
        bytes.extend(mp4_atom(b"moov", &trak));
        bytes.extend(mp4_atom(b"mdat", &[0u8; 16]));
        let path = dir.join(name);
        std::fs::write(&path, bytes).expect("write m4a");
        path
    }

    // fLaC + STREAMINFO (44.1 kHz, stereo, 16 bit, 0 samples) + empty last PADDING block,
    // as in real files: lofty's writer breaks when STREAMINFO is the last block.
    fn flac(dir: &Path, name: &str) -> PathBuf {
        let mut bytes = b"fLaC".to_vec();
        bytes.extend_from_slice(&[0, 0, 0, 34]);
        bytes.extend_from_slice(&[0x10, 0, 0x10, 0, 0, 0, 0, 0, 0, 0]);
        let packed: u64 = (44100u64 << 44) | (1u64 << 41) | (15u64 << 36);
        bytes.extend_from_slice(&packed.to_be_bytes());
        bytes.extend_from_slice(&[0u8; 16]);
        bytes.extend_from_slice(&[0x81, 0, 0, 0]);
        let path = dir.join(name);
        std::fs::write(&path, bytes).expect("write flac");
        path
    }

    // Two Ogg pages: OpusHead and an empty OpusTags. Lofty reads without checking
    // the page CRC and recomputes it when it writes, so the CRC stays zero here.
    fn opus(dir: &Path, name: &str) -> PathBuf {
        let page = |kind: u8, seq: u32, data: &[u8]| {
            let mut p = b"OggS".to_vec();
            p.extend_from_slice(&[0, kind]);
            p.extend_from_slice(&[0u8; 8]);
            p.extend_from_slice(&1u32.to_le_bytes());
            p.extend_from_slice(&seq.to_le_bytes());
            p.extend_from_slice(&[0u8; 4]);
            p.extend_from_slice(&[1, data.len() as u8]);
            p.extend_from_slice(data);
            p
        };
        let mut head = b"OpusHead".to_vec();
        head.extend_from_slice(&[1, 2, 0, 0]);
        head.extend_from_slice(&48000u32.to_le_bytes());
        head.extend_from_slice(&[0, 0, 0]);
        let mut tags = b"OpusTags".to_vec();
        tags.extend_from_slice(&[0u8; 8]);
        let mut bytes = page(0x02, 0, &head);
        bytes.extend(page(0, 1, &tags));
        let path = dir.join(name);
        std::fs::write(&path, bytes).expect("write opus");
        path
    }

    #[test]
    fn every_format_writes_and_reads_back_tags() {
        let dir = tempfile::tempdir().expect("temp dir");
        let db = test_db();
        let files = [
            mp3(dir.path(), "a.mp3", false, None),
            flac(dir.path(), "a.flac"),
            m4a(dir.path(), "a.m4a"),
            opus(dir.path(), "a.opus"),
        ];
        let edits = TagEdits {
            title: Some("New Title".into()),
            artist: Some("New Artist".into()),
            album: Some("New Album".into()),
            ..Default::default()
        };
        for path in files {
            let p = add(&db, &path);
            write_same(&db, dir.path(), std::slice::from_ref(&p), &edits)
                .unwrap_or_else(|e| panic!("{}: {e}", path.display()));

            let file = read_from_path(&path).expect("read back");
            let tag = file.primary_tag().expect("tag");
            assert_eq!(tag.title().as_deref(), Some("New Title"), "{path:?}");
            assert_eq!(tag.artist().as_deref(), Some("New Artist"), "{path:?}");
            assert_eq!(tag.album().as_deref(), Some("New Album"), "{path:?}");

            let row: (String, String, String) = db
                .query_row(
                    "SELECT title, artist, album FROM tracks WHERE path = ?1",
                    [&p],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .expect("row");
            assert_eq!(
                row,
                ("New Title".into(), "New Artist".into(), "New Album".into())
            );
        }
    }

    #[test]
    fn extra_fields_write_read_and_clear() {
        let dir = tempfile::tempdir().expect("temp dir");
        let db = test_db();
        let files = [
            mp3(dir.path(), "b.mp3", true, Some("Artist")),
            flac(dir.path(), "b.flac"),
            m4a(dir.path(), "b.m4a"),
            opus(dir.path(), "b.opus"),
        ];
        let set = |pairs: &[(&str, &str)]| TagEdits {
            extra: pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            ..Default::default()
        };
        for path in files {
            let p = add(&db, &path);
            let one = std::slice::from_ref(&p);
            let lyrics = "Line one\nLine two";
            write_same(
                &db,
                dir.path(),
                one,
                &set(&[
                    ("composer", "Comp"),
                    ("lyrics", lyrics),
                    ("comment", "Note"),
                ]),
            )
            .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            let got = &read_all(&db, dir.path(), one).expect("read")[0];
            assert_eq!(
                got.get("composer").map(String::as_str),
                Some("Comp"),
                "{path:?}"
            );
            assert_eq!(
                got.get("lyrics").map(String::as_str),
                Some(lyrics),
                "{path:?}"
            );
            assert_eq!(
                got.get("comment").map(String::as_str),
                Some("Note"),
                "{path:?}"
            );

            write_same(&db, dir.path(), one, &set(&[("composer", "")])).expect("clear");
            let got = &read_all(&db, dir.path(), one).expect("read")[0];
            assert!(!got.contains_key("composer"), "{path:?}");
            assert!(got.contains_key("lyrics"), "{path:?}");
        }
        let p = dir.path().join("b.mp3").to_string_lossy().into_owned();
        let err = write_same(&db, dir.path(), &[p], &set(&[("nope", "x")])).expect_err("unknown");
        assert!(err.contains("unknown tag field"), "{err}");
    }

    #[test]
    fn album_mates_follow_but_unknown_album_stays_alone() {
        let db = test_db();
        let row = |path: &str, aa: Option<&str>, artist: &str, album: Option<&str>| {
            db.execute(
                "INSERT INTO tracks (path, size, mtime, artist, album_artist, album)
                 VALUES (?1, 0, 0, ?2, ?3, ?4)",
                params![path, artist, aa, album],
            )
            .expect("insert");
        };
        row("/m/1.mp3", Some("Band"), "Band ft X", Some("LP"));
        row("/m/2.mp3", None, "Band", Some("LP"));
        row("/m/3.mp3", Some("Other"), "Other", Some("LP"));
        row("/m/4.mp3", None, "Band", None);
        row("/m/5.mp3", None, "Band", None);
        let got = with_album_mates(&db, &["/m/2.mp3".into()]).expect("mates");
        assert_eq!(got, ["/m/2.mp3", "/m/1.mp3"]);
        let got = with_album_mates(&db, &["/m/4.mp3".into()]).expect("mates");
        assert_eq!(got, ["/m/4.mp3"]);
    }

    #[test]
    fn file_info_reports_format_and_tag_version() {
        let dir = tempfile::tempdir().expect("temp dir");
        let v23 = file_info_of(&mp3(dir.path(), "c.mp3", true, Some("A"))).expect("info");
        assert_eq!(v23.format, "Mpeg");
        assert_eq!(v23.tag.as_deref(), Some("ID3v2.3"));
        assert_eq!(v23.sample_rate, Some(44100));
        assert!(v23.modified.is_some() && v23.folder_modified.is_some());
        let flac = file_info_of(&flac(dir.path(), "c.flac")).expect("info");
        assert_eq!(flac.tag.as_deref(), Some("Vorbis comments"));
    }

    #[test]
    fn writes_only_given_fields_and_keeps_id3_version() {
        for (v23, major) in [(false, 4u8), (true, 3u8)] {
            let dir = tempfile::tempdir().expect("temp dir");
            let db = test_db();
            let path = mp3(dir.path(), "a.mp3", v23, Some("Old Artist"));
            assert_eq!(header(&path)[3], major, "seed version");
            let p = add(&db, &path);

            let edits = TagEdits {
                title: Some("New Title".into()),
                album: Some("New Album".into()),
                year: Some("1999".into()),
                track_no: Some("3".into()),
                ..Default::default()
            };
            write_same(&db, dir.path(), std::slice::from_ref(&p), &edits).expect("write tags");

            let file = read_from_path(&path).expect("read back");
            let tag = file.primary_tag().expect("tag");
            assert_eq!(tag.title().as_deref(), Some("New Title"));
            assert_eq!(tag.album().as_deref(), Some("New Album"));
            assert_eq!(tag.artist().as_deref(), Some("Old Artist"));
            assert_eq!(tag.track(), Some(3));
            assert_eq!(tag.year(), Some(1999));
            assert_eq!(&header(&path)[..3], b"ID3");
            assert_eq!(header(&path)[3], major, "version must not change");

            let (title, artist, album_artist, year, track, size): (
                String,
                String,
                String,
                i64,
                i64,
                i64,
            ) = db
                .query_row(
                    "SELECT title, artist, album_artist, year, track_no, size FROM tracks",
                    [],
                    |r| {
                        Ok((
                            r.get(0)?,
                            r.get(1)?,
                            r.get(2)?,
                            r.get(3)?,
                            r.get(4)?,
                            r.get(5)?,
                        ))
                    },
                )
                .expect("row");
            assert_eq!(
                (title.as_str(), artist.as_str(), album_artist.as_str()),
                ("New Title", "Old Artist", "Old Artist")
            );
            assert_eq!((year, track), (1999, 3));
            assert_eq!(size as u64, std::fs::metadata(&path).expect("meta").len());
        }
    }

    #[test]
    fn empty_string_clears_a_field() {
        let dir = tempfile::tempdir().expect("temp dir");
        let db = test_db();
        let path = mp3(dir.path(), "a.mp3", false, Some("Old Artist"));
        let p = add(&db, &path);

        let edits = TagEdits {
            artist: Some(String::new()),
            ..Default::default()
        };
        write_same(&db, dir.path(), &[p], &edits).expect("write tags");

        let file = read_from_path(&path).expect("read back");
        assert_eq!(file.primary_tag().and_then(|t| t.artist()), None);
        let artist: Option<String> = db
            .query_row("SELECT artist FROM tracks", [], |r| r.get(0))
            .expect("row");
        assert_eq!(artist, None);
    }

    #[test]
    fn bad_number_fails_and_leaves_file_untouched() {
        let dir = tempfile::tempdir().expect("temp dir");
        let db = test_db();
        let path = mp3(dir.path(), "a.mp3", false, Some("Old Artist"));
        let before = std::fs::read(&path).expect("read");
        let p = add(&db, &path);

        let edits = TagEdits {
            title: Some("X".into()),
            track_no: Some("abc".into()),
            ..Default::default()
        };
        let err = write_same(&db, dir.path(), &[p], &edits).expect_err("must fail");
        assert!(err.contains("track"), "{err}");
        assert_eq!(std::fs::read(&path).expect("read"), before);
        assert_eq!(std::fs::read_dir(dir.path()).expect("list").count(), 1);
    }

    fn tagged_row(db: &Connection, path: &str) {
        db.execute(
            "INSERT INTO tracks (path, size, mtime, title, artist, album, album_artist, year, track_no)
             VALUES (?1, 0, 0, 'Hells Bells', 'AC/DC', 'Back: In Black', 'AC/DC', 1980, 1)",
            [path],
        )
        .expect("insert row");
    }

    #[test]
    fn preview_builds_sanitized_padded_path() {
        let dir = tempfile::tempdir().expect("temp dir");
        let db = test_db();
        let from = dir.path().join("x.mp3").to_string_lossy().into_owned();
        tagged_row(&db, &from);

        let got = preview(
            &db,
            dir.path(),
            std::slice::from_ref(&from),
            "%{albumartist}/%{year} - %{album}/%{track} %{title}",
        )
        .expect("preview");
        let want = dir
            .path()
            .join("AC_DC")
            .join("1980 - Back_ In Black")
            .join("01 Hells Bells.mp3");
        assert_eq!(PathBuf::from(&got[0].to), want);
        assert!(!got[0].conflict);

        // Empty segments drop out, so an absolute pattern stays under the root.
        let got = preview(
            &db,
            dir.path(),
            &[from.clone()],
            "/%{disc}-%{track}/%{title}",
        )
        .expect("preview");
        assert_eq!(
            PathBuf::from(&got[0].to),
            dir.path().join("Unknown-01").join("Hells Bells.mp3")
        );

        // A tag value of ".." cannot become a parent hop.
        db.execute("UPDATE tracks SET title = '..'", [])
            .expect("update");
        let got = preview(&db, dir.path(), &[from.clone()], "%{title}/%{title}").expect("preview");
        assert_eq!(
            PathBuf::from(&got[0].to),
            dir.path().join("Unknown").join("Unknown.mp3")
        );

        for bad in ["../%{title}", "a/./%{title}", ""] {
            assert!(
                preview(&db, dir.path(), &[from.clone()], bad).is_err(),
                "{bad}"
            );
        }
        let outside = dir
            .path()
            .join("..")
            .join("x.mp3")
            .to_string_lossy()
            .into_owned();
        assert!(preview(&db, dir.path(), &[outside], "%{title}").is_err());
    }

    #[test]
    fn db_failure_moves_file_back() {
        let dir = tempfile::tempdir().expect("temp dir");
        let db = test_db();
        let a = dir.path().join("a.mp3");
        std::fs::write(&a, b"a").expect("write a");
        let pa = a.to_string_lossy().into_owned();
        let pb = dir.path().join("b.mp3").to_string_lossy().into_owned();
        tagged_row(&db, &pa);
        // The row for the target path exists, so the UPDATE hits UNIQUE.
        db.execute(
            "INSERT INTO tracks (path, size, mtime) VALUES (?1, 0, 0)",
            [&pb],
        )
        .expect("insert b row");
        assert!(move_tracked(&db, &pa, &pb).is_err());
        assert!(a.exists());
        assert!(!Path::new(&pb).exists());
    }

    #[test]
    fn set_cover_replaces_pictures_and_updates_row() {
        // Minimal 1x1 PNG.
        const PNG: &[u8] = &[
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00,
            0x00, 0x1F, 0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78,
            0xDA, 0x63, 0x64, 0xF8, 0xCF, 0x50, 0x0F, 0x00, 0x03, 0x86, 0x01, 0x80, 0x5A, 0x34,
            0x7D, 0x6B, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
        ];
        let dir = tempfile::tempdir().expect("temp dir");
        let db = test_db();
        let path = mp3(dir.path(), "a.mp3", false, Some("Artist"));
        let p = add(&db, &path);
        let image = dir.path().join("front.png");
        std::fs::write(&image, PNG).expect("write png");

        cover_all(&db, dir.path(), std::slice::from_ref(&p), Some(&image)).expect("set cover");
        // A second run must replace, not accumulate.
        cover_all(&db, dir.path(), std::slice::from_ref(&p), Some(&image))
            .expect("set cover again");

        let file = read_from_path(&path).expect("read back");
        let tag = file.primary_tag().expect("tag");
        assert_eq!(tag.pictures().len(), 1);
        assert_eq!(tag.pictures()[0].mime_type(), Some(&MimeType::Png));
        assert_eq!(tag.pictures()[0].pic_type(), PictureType::CoverFront);
        assert_eq!(tag.artist().as_deref(), Some("Artist"));
        let (has_cover, cover_path): (i64, String) = db
            .query_row("SELECT has_cover, cover_path FROM tracks", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .expect("row");
        assert_eq!(has_cover, 1);
        assert_eq!(cover_path, image.to_string_lossy());

        let bad = dir.path().join("x.txt");
        let err =
            cover_all(&db, dir.path(), std::slice::from_ref(&p), Some(&bad)).expect_err("type");
        assert!(err.contains("not a supported image"), "{err}");

        // Remove: no pictures left, tags kept, row falls back to the folder's cover file.
        std::fs::write(dir.path().join("cover.png"), PNG).expect("sidecar");
        cover_all(&db, dir.path(), std::slice::from_ref(&p), None).expect("remove cover");
        let file = read_from_path(&path).expect("read back");
        let tag = file.primary_tag().expect("tag");
        assert!(tag.pictures().is_empty());
        assert_eq!(tag.artist().as_deref(), Some("Artist"));
        let (has_cover, cover_path): (i64, String) = db
            .query_row("SELECT has_cover, cover_path FROM tracks", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .expect("row");
        assert_eq!(has_cover, 0);
        assert!(cover_path.ends_with("cover.png"), "{cover_path}");
    }

    #[test]
    fn apply_moves_file_and_skips_conflicts() {
        let dir = tempfile::tempdir().expect("temp dir");
        let db = test_db();
        let a = dir.path().join("a.mp3");
        let b = dir.path().join("b.mp3");
        std::fs::write(&a, b"a").expect("write a");
        std::fs::write(&b, b"b").expect("write b");
        let (pa, pb) = (
            a.to_string_lossy().into_owned(),
            b.to_string_lossy().into_owned(),
        );
        tagged_row(&db, &pa);
        db.execute(
            "INSERT INTO tracks (path, size, mtime, title, track_no) VALUES (?1, 0, 0, 'Other', 2)",
            [&pb],
        )
        .expect("insert b");

        apply(&db, dir.path(), &[pa.clone()], "%{artist}/%{title}").expect("apply");
        let moved = dir.path().join("AC_DC").join("Hells Bells.mp3");
        assert!(!a.exists());
        assert!(moved.exists());
        let stored: String = db
            .query_row(
                "SELECT path FROM tracks WHERE title = 'Hells Bells'",
                [],
                |r| r.get(0),
            )
            .expect("row");
        assert_eq!(PathBuf::from(stored), moved);

        // b's target is the already-moved file: skipped, reported, b untouched.
        db.execute(
            "UPDATE tracks SET title='Hells Bells', artist='AC/DC' WHERE path=?1",
            [&pb],
        )
        .expect("update b");
        let err = apply(&db, dir.path(), &[pb], "%{artist}/%{title}").expect_err("conflict");
        assert!(err.contains("target exists"), "{err}");
        assert!(b.exists());
        assert_eq!(std::fs::read(&moved).expect("read"), b"a");
    }

    fn edits(title: &str, year: &str) -> TagEdits {
        TagEdits {
            title: Some(title.into()),
            artist: Some("A".into()),
            album_artist: Some("A".into()),
            album: Some("B".into()),
            year: Some(year.into()),
            track_no: Some("1".into()),
            disc_no: Some("1".into()),
            genre: Some("G".into()),
            ..Default::default()
        }
    }

    fn changed(d: &[FieldDiff]) -> usize {
        d.iter().filter(|f| f.changed).count()
    }

    #[test]
    fn diff_all_changed() {
        let d = diff_tags(TagEdits::default(), edits("T", "2000"));
        assert_eq!(d.len(), 8);
        assert_eq!(changed(&d), 8);
        assert_eq!(d[0].old, None);
        assert_eq!(d[0].new.as_deref(), Some("T"));
    }

    #[test]
    fn diff_none_changed() {
        let d = diff_tags(edits("T", "2000"), edits("T", "2000"));
        assert_eq!(d.len(), 8);
        assert_eq!(changed(&d), 0);
    }

    #[test]
    fn diff_partial() {
        let d = diff_tags(edits("T", "2000"), edits("U", "2000"));
        assert_eq!(changed(&d), 1);
        assert!(
            d.iter()
                .find(|f| f.field == "title")
                .is_some_and(|f| f.changed)
        );
    }
}
