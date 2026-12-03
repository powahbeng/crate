use crate::playlists::DIR as PLAYLISTS_DIR;
use crate::tagedit::blocking;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File, Metadata};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, UNIX_EPOCH};
use tempfile::NamedTempFile;
use walkdir::WalkDir;

// Bundled at compile time, so it never depends on the working directory.
const SNOWSKY: &str = include_str!("../../profiles/snowsky-disc.toml");

// Top-level card folder the audio plan never touches (the playlist folder is skipped too).
const PROFILES_DIR: &str = "profiles";

// Never a sync target: the root itself, /var, and everything inside these trees.
const SYSTEM_EXACT: [&str; 2] = ["/", "/var"];
const SYSTEM_TREES: [&str; 6] = ["/System", "/Library", "/usr", "/bin", "/sbin", "/etc"];

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub name: String,
    pub extensions: Vec<String>,
    pub playlist_folder: String,
    pub playlist_path_style: String,
    pub case_insensitive: bool,
}

#[derive(Debug, Default, Serialize, PartialEq)]
pub struct SyncPreview {
    pub copy: Vec<String>,
    pub update: Vec<String>,
    pub delete: Vec<String>,
    pub copy_count: usize,
    pub update_count: usize,
    pub delete_count: usize,
    pub unchanged_count: usize,
    // Playlist files under the card's playlist folder: basenames only.
    pub playlist_copy: Vec<String>,
    pub playlist_update: Vec<String>,
    pub playlist_unchanged_count: usize,
    // "<playlist>: <entry>" for entries with no file in the library; kept as written.
    pub missing_playlist_entries: Vec<String>,
    pub plan_id: String,
}

#[derive(Debug, Default, Serialize, PartialEq)]
pub struct ApplyResult {
    pub copied: usize,
    pub updated: usize,
    pub deleted: usize,
    pub playlists_copied: usize,
    pub playlists_updated: usize,
}

// A card playlist exactly as the preview generated it; apply writes these bytes, never a rebuild.
struct PlaylistWrite {
    rel: String,
    bytes: Vec<u8>,
}

// What a preview showed, kept so apply runs exactly that and never replans.
struct StoredPlan {
    library: PathBuf,
    dest: PathBuf,
    copy: Vec<String>,
    update: Vec<String>,
    delete: Vec<String>,
    playlist_copy: Vec<PlaylistWrite>,
    playlist_update: Vec<PlaylistWrite>,
    created: Instant,
}

const PLAN_TTL: Duration = Duration::from_secs(600);
const MAX_PLANS: usize = 4;

// In memory only: a restart forgets every plan, which is the safe direction.
struct Plans(Mutex<Vec<(String, StoredPlan)>>);

static PLANS: Plans = Plans::new();

// 16 bytes from the OS RNG; no dependency needed for this.
#[cfg(unix)]
fn new_plan_id() -> Result<String, String> {
    use std::io::Read;
    let mut bytes = [0u8; 16];
    File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut bytes))
        .map_err(|e| format!("secure random: {e}"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

#[cfg(not(unix))]
fn new_plan_id() -> Result<String, String> {
    Err("secure sync plan IDs are unsupported on this platform".into())
}

impl Plans {
    const fn new() -> Self {
        Plans(Mutex::new(Vec::new()))
    }

    fn list(&self) -> MutexGuard<'_, Vec<(String, StoredPlan)>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn insert(&self, plan: StoredPlan) -> Result<String, String> {
        let id = new_plan_id()?;
        let mut list = self.list();
        list.retain(|(_, p)| p.created.elapsed() < PLAN_TTL);
        while list.len() >= MAX_PLANS {
            list.remove(0);
        }
        list.push((id.clone(), plan));
        Ok(id)
    }

    // Removes the plan so it can never run twice. A refused delete keeps it for a retry.
    fn take(&self, id: &str, confirm_delete: bool) -> Result<StoredPlan, String> {
        let mut list = self.list();
        let i = list
            .iter()
            .position(|(k, _)| k == id)
            .ok_or("unknown sync plan, preview again")?;
        if list[i].1.created.elapsed() >= PLAN_TTL {
            list.remove(i);
            return Err("sync plan expired, preview again".into());
        }
        let n = list[i].1.delete.len();
        if n > 0 && !confirm_delete {
            return Err(format!(
                "sync would delete {n} files on the card; confirm to go ahead"
            ));
        }
        Ok(list.remove(i).1)
    }
}

fn parse_profile(text: &str) -> Result<Profile, String> {
    let p: Profile = toml::from_str(text).map_err(|e| format!("bad profile: {e}"))?;
    if p.name.trim().is_empty() {
        return Err("bad profile: empty name".into());
    }
    if p.extensions.is_empty()
        || p.extensions.iter().any(|e| {
            e.is_empty()
                || !e
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        })
    {
        return Err("bad profile: extensions must be lowercase, without dots".into());
    }
    // One plain folder name: it is joined under the card root.
    let mut parts = Path::new(&p.playlist_folder).components();
    let one_name = matches!(
        (parts.next(), parts.next()),
        (Some(Component::Normal(_)), None)
    );
    if !one_name || p.playlist_folder.contains(['\\', '\0']) {
        return Err(format!(
            "bad profile: invalid playlist_folder {:?}",
            p.playlist_folder
        ));
    }
    if p.playlist_path_style != "absolute" {
        return Err(format!(
            "bad profile: unsupported playlist_path_style {:?}",
            p.playlist_path_style
        ));
    }
    Ok(p)
}

pub fn load_profile() -> Result<Profile, String> {
    parse_profile(SNOWSKY)
}

impl Profile {
    fn key(&self, rel: &str) -> String {
        if self.case_insensitive {
            rel.to_lowercase()
        } else {
            rel.to_owned()
        }
    }

    fn supported(&self, path: &Path) -> bool {
        path.extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| self.extensions.contains(&e.to_lowercase()))
    }

    fn skipped_dir(&self, name: &str) -> bool {
        self.key(name) == self.key(&self.playlist_folder) || self.key(name) == PROFILES_DIR
    }
}

fn canon(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

// Device ID of the volume holding `path`; without it we cannot tell the system disk from a card.
#[cfg(unix)]
fn volume_id(path: &Path) -> Result<u64, String> {
    use std::os::unix::fs::MetadataExt;
    fs::metadata(path)
        .map(|m| m.dev())
        .map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(not(unix))]
fn volume_id(_: &Path) -> Result<u64, String> {
    Err("card sync is unsupported on this platform".into())
}

fn system_volume() -> Result<u64, String> {
    volume_id(Path::new("/"))
}

// Refuses anything that is not a plain, existing card folder away from the library and system disk.
fn check_dest(
    library: &Path,
    dest: impl AsRef<Path>,
    home: Option<&Path>,
    system_dev: u64,
) -> Result<PathBuf, String> {
    let given = dest.as_ref();
    let dest = given
        .canonicalize()
        .map_err(|e| format!("card folder {given:?}: {e}"))?;
    if !dest.is_dir() {
        return Err(format!("card folder {} is not a directory", dest.display()));
    }
    let system = SYSTEM_EXACT.iter().any(|p| dest == canon(Path::new(p)))
        || SYSTEM_TREES
            .iter()
            .any(|p| dest.starts_with(canon(Path::new(p))))
        || home.is_some_and(|h| dest == canon(h));
    if system {
        return Err(format!("refusing system folder {}", dest.display()));
    }
    if dest.starts_with(library) || library.starts_with(&dest) {
        return Err("card folder and library folder must not overlap".into());
    }
    if volume_id(&dest)? == system_dev {
        return Err(format!(
            "refusing {}: it is on the system disk",
            dest.display()
        ));
    }
    Ok(dest)
}

fn mtime(m: &Metadata) -> i64 {
    m.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

// Slash-joined relative path; also proves every component is a plain name.
fn rel_string(rel: &Path) -> Result<String, String> {
    rel.components()
        .map(|c| match c {
            Component::Normal(n) => n
                .to_str()
                .map(str::to_owned)
                .ok_or_else(|| format!("path is not UTF-8: {}", rel.display())),
            _ => Err(format!("unsafe path: {}", rel.display())),
        })
        .collect::<Result<Vec<_>, _>>()
        .map(|v| v.join("/"))
}

// The nearest existing ancestor of `dir` must resolve inside `dest`, so symlinks cannot escape.
fn check_inside(dest: &Path, dir: &Path) -> Result<(), String> {
    let mut existing = dir;
    while fs::symlink_metadata(existing).is_err() {
        existing = existing.parent().ok_or("path has no existing parent")?;
    }
    let real = existing
        .canonicalize()
        .map_err(|e| format!("{}: {e}", existing.display()))?;
    if real.starts_with(dest) {
        Ok(())
    } else {
        Err(format!("{} escapes the card folder", dir.display()))
    }
}

fn plan(
    profile: &Profile,
    library: &Path,
    tracks: &[String],
    dest: &Path,
) -> Result<SyncPreview, String> {
    // key -> (relative path, size, mtime)
    let mut source: BTreeMap<String, (String, u64, i64)> = BTreeMap::new();
    let mut checked_dirs = HashSet::new();
    for track in tracks {
        let real =
            fs::canonicalize(track).map_err(|e| format!("{track}: {e} (rescan the library)"))?;
        let rel = real
            .strip_prefix(library)
            .map_err(|_| format!("{track} is outside the library folder"))?;
        let rel = rel_string(rel)?;
        let in_skipped = rel
            .rsplit_once('/')
            .is_some_and(|(dirs, _)| dirs.split('/').any(|d| profile.skipped_dir(d)));
        if !profile.supported(&real) || in_skipped {
            continue;
        }
        let meta = fs::metadata(&real).map_err(|e| format!("{track}: {e}"))?;
        if !meta.is_file() {
            return Err(format!("{track} is not a file"));
        }
        let target = dest.join(&rel);
        let dir = target.parent().ok_or("card path has no parent")?;
        if checked_dirs.insert(dir.to_path_buf()) {
            check_inside(dest, dir)?;
        }
        if fs::symlink_metadata(&target).is_ok_and(|m| m.is_symlink()) {
            check_inside(dest, &target)?;
        }
        let key = profile.key(&rel);
        if let Some((other, ..)) = source.insert(key, (rel.clone(), meta.len(), mtime(&meta))) {
            return Err(format!(
                "library has two files that collide on the card: {other} and {rel}"
            ));
        }
    }

    let mut card: HashMap<String, (String, u64, i64)> = HashMap::new();
    let walk = WalkDir::new(dest).into_iter().filter_entry(|e| {
        !(e.depth() > 0
            && e.file_type().is_dir()
            && profile.skipped_dir(&e.file_name().to_string_lossy()))
    });
    for entry in walk {
        let entry = entry.map_err(|e| e.to_string())?;
        // macOS drops "._name" metadata files next to real ones on exFAT.
        if entry.depth() == 0
            || entry.file_name().to_string_lossy().starts_with("._")
            || !profile.supported(entry.path())
        {
            continue;
        }
        if entry.path_is_symlink() {
            return Err(format!(
                "{} on the card is a symlink",
                entry.path().display()
            ));
        }
        if !entry.file_type().is_file() {
            continue;
        }
        let meta = entry.metadata().map_err(|e| e.to_string())?;
        let rel = rel_string(entry.path().strip_prefix(dest).map_err(|e| e.to_string())?)?;
        if let Some((other, ..)) =
            card.insert(profile.key(&rel), (rel.clone(), meta.len(), mtime(&meta)))
        {
            return Err(format!(
                "card has names that differ only by case: {other} and {rel}"
            ));
        }
    }

    let mut out = SyncPreview::default();
    for (key, (rel, size, time)) in &source {
        match card.get(key) {
            None => out.copy.push(rel.clone()),
            // FAT32 keeps times to 2 seconds, so a 1 second gap is the same file.
            Some((_, s, t)) if s != size || (t - time).abs() > 2 => out.update.push(rel.clone()),
            Some(_) => out.unchanged_count += 1,
        }
    }
    out.delete = card
        .iter()
        .filter(|(key, _)| !source.contains_key(*key))
        .map(|(_, (rel, ..))| rel.clone())
        .collect();
    out.copy.sort();
    out.update.sort();
    out.delete.sort();
    out.copy_count = out.copy.len();
    out.update_count = out.update.len();
    out.delete_count = out.delete.len();
    Ok(out)
}

// Library path -> the same path under the card root. None when the library has no such file.
fn card_entry(
    library: &Path,
    src_dir: &Path,
    dest: &Path,
    entry: &str,
) -> Result<Option<String>, String> {
    // An absolute entry replaces the base; a relative one is relative to the playlist file.
    let path = src_dir.join(entry);
    let outside = || format!("{entry} is outside the library folder");
    match path.canonicalize() {
        Ok(real) => {
            let rel = real.strip_prefix(library).map_err(|_| outside())?;
            if !real.is_file() {
                return Ok(None);
            }
            let mapped = dest.join(rel_string(rel)?);
            mapped
                .to_str()
                .map(|s| Some(s.to_owned()))
                .ok_or_else(|| format!("path is not UTF-8: {}", mapped.display()))
        }
        // Only NotFound means missing; permission, loop and other I/O errors stop the preview.
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            // `..` cannot be resolved by hand past a symlink, so a missing entry may not use it.
            if path.components().any(|c| c == Component::ParentDir) {
                return Err(format!("{entry}: missing entry uses `..`"));
            }
            // The deepest part that exists must resolve inside the library (no link out of it).
            let mut existing = path.as_path();
            while let Err(e) = fs::symlink_metadata(existing) {
                if e.kind() != io::ErrorKind::NotFound {
                    return Err(format!("{entry}: {e}"));
                }
                existing = existing.parent().ok_or_else(outside)?;
            }
            let real = existing
                .canonicalize()
                .map_err(|e| format!("{entry}: {e}"))?;
            if real.starts_with(library) {
                Ok(None)
            } else {
                Err(outside())
            }
        }
        Err(e) => Err(format!("{entry}: {e}")),
    }
}

// Reads `<library>/Playlists/*.m3u8`, rewrites entries to absolute card paths and compares the
// result with the card. Fills the playlist fields of `out`; returns (copy, update) to store.
fn plan_playlists(
    library: &Path,
    dest: &Path,
    out: &mut SyncPreview,
) -> Result<(Vec<PlaylistWrite>, Vec<PlaylistWrite>), String> {
    let src_dir = library.join(PLAYLISTS_DIR);
    match fs::symlink_metadata(&src_dir) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Default::default()),
        Err(e) => return Err(format!("{}: {e}", src_dir.display())),
        Ok(m) if m.is_symlink() || !m.is_dir() => {
            return Err(format!("{} is not a plain folder", src_dir.display()));
        }
        Ok(_) => {}
    }
    let mut files = BTreeMap::new();
    for entry in fs::read_dir(&src_dir).map_err(|e| format!("{}: {e}", src_dir.display()))? {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        // file_type does not follow links, so a symlinked playlist is skipped, never read.
        let plain = entry.file_type().map_err(|e| e.to_string())?.is_file();
        if !plain || path.extension().is_none_or(|e| e != "m3u8") {
            continue;
        }
        let name = entry
            .file_name()
            .into_string()
            .map_err(|n| format!("playlist name is not UTF-8: {n:?}"))?;
        if let Some(other) = files.insert(name.clone(), path) {
            return Err(format!(
                "playlists collide on the card: {} and {name}",
                other.display()
            ));
        }
    }
    if files.is_empty() {
        return Ok(Default::default());
    }
    let card_dir = dest.join(PLAYLISTS_DIR);
    if plain_path(dest, &card_dir)?.is_some_and(|m| !m.is_dir()) {
        return Err(format!("{} is not a folder", card_dir.display()));
    }
    check_inside(dest, &card_dir)?;

    let (mut copy, mut update) = (Vec::new(), Vec::new());
    for (name, path) in files {
        let text = fs::read_to_string(&path).map_err(|e| format!("{name}: {e}"))?;
        // Header is rewritten; other `#` lines (#EXTINF etc.) pass through, entries are mapped.
        let mut out_text = String::from("#EXTM3U\n");
        for line in text.trim_start_matches('\u{feff}').lines().map(str::trim) {
            if line.is_empty() || line == "#EXTM3U" {
                continue;
            }
            let mapped = if line.starts_with('#') {
                line.to_owned()
            } else {
                match card_entry(library, &src_dir, dest, line)
                    .map_err(|e| format!("{name}: {e}"))?
                {
                    Some(mapped) => mapped,
                    None => {
                        out.missing_playlist_entries.push(format!("{name}: {line}"));
                        line.to_owned()
                    }
                }
            };
            out_text.push_str(&mapped);
            out_text.push('\n');
        }
        let bytes = out_text.into_bytes();
        let target = card_dir.join(&name);
        let write = |bytes| PlaylistWrite {
            rel: format!("{PLAYLISTS_DIR}/{name}"),
            bytes,
        };
        match fs::symlink_metadata(&target) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                out.playlist_copy.push(name.clone());
                copy.push(write(bytes));
            }
            Err(e) => return Err(format!("{}: {e}", target.display())),
            Ok(m) if !m.is_file() => {
                return Err(format!(
                    "{} on the card is not a plain file",
                    target.display()
                ));
            }
            Ok(_) => {
                if fs::read(&target).map_err(|e| format!("{}: {e}", target.display()))? == bytes {
                    out.playlist_unchanged_count += 1;
                } else {
                    out.playlist_update.push(name.clone());
                    update.push(write(bytes));
                }
            }
        }
    }
    Ok((copy, update))
}

// Files to copy: plain tracks, plus each CUE album's sheet and its one audio file.
fn library_tracks(db: &Connection) -> Result<Vec<String>, String> {
    db.prepare(
        "SELECT path FROM tracks WHERE audio_path IS NULL
         UNION SELECT audio_path FROM tracks WHERE audio_path IS NOT NULL
         UNION SELECT substr(path, 1, length(path) - 3) FROM tracks WHERE audio_path IS NOT NULL
         ORDER BY 1",
    )
    .map_err(|e| e.to_string())?
    .query_map([], |row| row.get(0))
    .map_err(|e| e.to_string())?
    .collect::<Result<_, _>>()
    .map_err(|e| e.to_string())
}

fn preview(
    plans: &Plans,
    db: &Connection,
    library: &Path,
    dest: &str,
    system_dev: u64,
) -> Result<SyncPreview, String> {
    let profile = load_profile()?;
    let library = library
        .canonicalize()
        .map_err(|e| format!("library folder: {e}"))?;
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let dest = check_dest(&library, dest, home.as_deref(), system_dev)?;
    let mut out = plan(&profile, &library, &library_tracks(db)?, &dest)?;
    let (playlist_copy, playlist_update) = plan_playlists(&library, &dest, &mut out)?;
    out.plan_id = plans.insert(StoredPlan {
        library,
        dest,
        copy: out.copy.clone(),
        update: out.update.clone(),
        delete: out.delete.clone(),
        playlist_copy,
        playlist_update,
        created: Instant::now(),
    })?;
    Ok(out)
}

// Walks `path` under `root` one name at a time and refuses any symlink on the way.
// Returns the metadata of `path` itself, or None when it (or a parent) does not exist.
fn plain_path(root: &Path, path: &Path) -> Result<Option<Metadata>, String> {
    let rel = path
        .strip_prefix(root)
        .map_err(|_| format!("{} is outside {}", path.display(), root.display()))?;
    let mut cur = root.to_path_buf();
    let mut last = None;
    for c in rel.components() {
        cur.push(c);
        match fs::symlink_metadata(&cur) {
            Ok(m) if m.is_symlink() => return Err(format!("{} is a symlink", cur.display())),
            Ok(m) => last = Some(m),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("{}: {e}", cur.display())),
        }
    }
    Ok(last)
}

fn check_rel(rel: &str) -> Result<(), String> {
    if rel_string(Path::new(rel))? == rel {
        Ok(())
    } else {
        Err(format!("unsafe path: {rel}"))
    }
}

// Roots must still be what the preview saw, apart, and not a system folder.
fn check_roots(plan: &StoredPlan, library: &Path, system_dev: u64) -> Result<(), String> {
    let library = library
        .canonicalize()
        .map_err(|e| format!("library folder: {e}"))?;
    if library != plan.library {
        return Err("library folder changed since the preview".into());
    }
    let home = std::env::var_os("HOME").map(PathBuf::from);
    if check_dest(&library, &plan.dest, home.as_deref(), system_dev)? != plan.dest {
        return Err("card folder changed since the preview".into());
    }
    Ok(())
}

// Parent folder must be a real folder inside `dest`, no symlink on the way.
// Returns its (device, inode) so a later call can tell it was swapped for another folder.
fn checked_dir(dest: &Path, dir: &Path) -> Result<(u64, u64), String> {
    let m = if dir == dest {
        fs::symlink_metadata(dest).map_err(|e| format!("{}: {e}", dest.display()))?
    } else {
        plain_path(dest, dir)?.ok_or_else(|| format!("{} does not exist", dir.display()))?
    };
    if !m.is_dir() {
        return Err(format!("{} is not a folder", dir.display()));
    }
    check_inside(dest, dir)?;
    dir_id(&m)
}

#[cfg(unix)]
fn dir_id(m: &Metadata) -> Result<(u64, u64), String> {
    use std::os::unix::fs::MetadataExt;
    Ok((m.dev(), m.ino()))
}

#[cfg(not(unix))]
fn dir_id(_: &Metadata) -> Result<(u64, u64), String> {
    Err("card sync is unsupported on this platform".into())
}

// Copy or update one file: temp file in the target folder, then persist over the target.
// std has no openat, so the parent is checked after creating it, before the temp file, and again
// right before persist; a swap inside that last gap is the one case this cannot stop.
fn write_file(library: &Path, dest: &Path, rel: &str, is_new: bool) -> Result<(), String> {
    check_rel(rel)?;
    let src = library.join(rel);
    if !plain_path(library, &src)?.is_some_and(|m| m.is_file()) {
        return Err(format!(
            "{} is not a plain file in the library",
            src.display()
        ));
    }
    let target = dest.join(rel);
    let parent = target.parent().ok_or("card path has no parent")?;
    plain_path(dest, parent)?;
    check_inside(dest, parent)?;
    if let Some(m) = plain_path(dest, &target)? {
        if !m.is_file() {
            return Err(format!("{} is not a plain file", target.display()));
        }
        if is_new {
            return Err(format!("{} appeared after the preview", target.display()));
        }
    }
    fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    let parent_id = checked_dir(dest, parent)?;
    let mut from = File::open(&src).map_err(|e| format!("{}: {e}", src.display()))?;
    let modified = from
        .metadata()
        .and_then(|m| m.modified())
        .map_err(|e| format!("{}: {e}", src.display()))?;
    let mut tmp =
        NamedTempFile::new_in(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    io::copy(&mut from, &mut tmp).map_err(|e| format!("{}: {e}", target.display()))?;
    // Fails before persist, so a file with the wrong time never lands (it would re-sync forever).
    tmp.as_file()
        .set_modified(modified)
        .map_err(|e| format!("{}: {e}", target.display()))?;
    if checked_dir(dest, parent)? != parent_id {
        return Err(format!("{} changed during the copy", parent.display()));
    }
    persist(tmp, &target, is_new)
}

// Writes the preview's playlist bytes: temp file in the card's playlist folder, then persist.
// A new playlist never replaces a file; an update only replaces a plain file that is still there.
fn write_playlist(dest: &Path, rel: &str, bytes: &[u8], is_new: bool) -> Result<(), String> {
    check_rel(rel)?;
    if !rel.ends_with(".m3u8") {
        return Err(format!("not a playlist: {rel}"));
    }
    let target = dest.join(rel);
    let parent = target.parent().ok_or("card path has no parent")?;
    plain_path(dest, parent)?;
    check_inside(dest, parent)?;
    check_target(dest, &target, is_new)?;
    fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    let parent_id = checked_dir(dest, parent)?;
    let mut tmp =
        NamedTempFile::new_in(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    tmp.write_all(bytes)
        .map_err(|e| format!("{}: {e}", target.display()))?;
    if checked_dir(dest, parent)? != parent_id {
        return Err(format!("{} changed during the write", parent.display()));
    }
    // Last look right before persist: a link swapped in since the first check is refused.
    check_target(dest, &target, is_new)?;
    persist(tmp, &target, is_new)
}

// FAT cards (macOS fskit msdos) reject the no-replace rename with ENOTSUP. There, check the
// target is still absent and use a plain rename; the gap between the two is tiny.
fn persist(tmp: NamedTempFile, target: &Path, is_new: bool) -> Result<(), String> {
    let err = |e: io::Error| format!("{}: {e}", target.display());
    if !is_new {
        return tmp.persist(target).map(drop).map_err(|e| err(e.error));
    }
    match tmp.persist_noclobber(target) {
        Ok(_) => Ok(()),
        Err(e)
            if e.error.raw_os_error() == Some(45)
                || e.error.kind() == io::ErrorKind::Unsupported =>
        {
            if fs::symlink_metadata(target).is_ok() {
                return Err(format!("{} appeared after the preview", target.display()));
            }
            e.file.persist(target).map(drop).map_err(|e| err(e.error))
        }
        Err(e) => Err(err(e.error)),
    }
}

// The target must be a plain file (update) or absent (copy); no symlink anywhere on the way.
fn check_target(dest: &Path, target: &Path, is_new: bool) -> Result<(), String> {
    match (plain_path(dest, target)?, is_new) {
        (Some(m), _) if !m.is_file() => Err(format!("{} is not a plain file", target.display())),
        (Some(_), true) => Err(format!("{} appeared after the preview", target.display())),
        (None, false) => Err(format!("{} vanished after the preview", target.display())),
        _ => Ok(()),
    }
}

// Removes one file, then any parents it leaves empty, never above `dest`.
fn delete_file(dest: &Path, rel: &str) -> Result<(), String> {
    check_rel(rel)?;
    let target = dest.join(rel);
    let parent = target.parent().ok_or("card path has no parent")?;
    check_inside(dest, parent)?;
    if !plain_path(dest, &target)?.is_some_and(|m| m.is_file()) {
        return Err(format!("{} is not a plain file", target.display()));
    }
    fs::remove_file(&target).map_err(|e| format!("{}: {e}", target.display()))?;
    let mut dir = parent.to_path_buf();
    // remove_dir only succeeds on an empty folder; the first failure ends the climb.
    while dir != dest && dir.starts_with(dest) && fs::remove_dir(&dir).is_ok() {
        dir.pop();
    }
    Ok(())
}

fn stopped(done: &ApplyResult, rel: &str, err: &str) -> String {
    format!(
        "sync stopped at {rel}: {err} (done before the stop: {} copied, {} updated, {} deleted, {} playlists written)",
        done.copied,
        done.updated,
        done.deleted,
        done.playlists_copied + done.playlists_updated
    )
}

fn apply_plan(
    plans: &Plans,
    library: &Path,
    id: &str,
    confirm_delete: bool,
    system_dev: u64,
    progress: &dyn Fn(usize, usize, &str),
) -> Result<ApplyResult, String> {
    let plan = plans.take(id, confirm_delete)?;
    check_roots(&plan, library, system_dev)?;
    let mut done = ApplyResult::default();
    let total = plan.delete.len()
        + plan.copy.len()
        + plan.update.len()
        + plan.playlist_copy.len()
        + plan.playlist_update.len();
    let mut step = 0;
    let mut tick = |rel: &str| {
        progress(step, total, rel);
        step += 1;
    };
    // Deletes go first so a nearly full card has room for the copies.
    for rel in &plan.delete {
        tick(rel);
        delete_file(&plan.dest, rel).map_err(|e| stopped(&done, rel, &e))?;
        done.deleted += 1;
    }
    for rel in &plan.copy {
        tick(rel);
        write_file(&plan.library, &plan.dest, rel, true).map_err(|e| stopped(&done, rel, &e))?;
        done.copied += 1;
    }
    for rel in &plan.update {
        tick(rel);
        write_file(&plan.library, &plan.dest, rel, false).map_err(|e| stopped(&done, rel, &e))?;
        done.updated += 1;
    }
    for p in &plan.playlist_copy {
        tick(&p.rel);
        write_playlist(&plan.dest, &p.rel, &p.bytes, true)
            .map_err(|e| stopped(&done, &p.rel, &e))?;
        done.playlists_copied += 1;
    }
    for p in &plan.playlist_update {
        tick(&p.rel);
        write_playlist(&plan.dest, &p.rel, &p.bytes, false)
            .map_err(|e| stopped(&done, &p.rel, &e))?;
        done.playlists_updated += 1;
    }
    progress(total, total, "");
    Ok(done)
}

// Copies card-only songs into the library at the same relative path. The copy runs backwards
// through write_file, so the same checks apply: plain files only, no symlinks, never replace.
fn import_files(
    library: &Path,
    card: &Path,
    files: &[String],
    system_dev: u64,
    progress: &dyn Fn(usize, usize, &str),
) -> Result<usize, String> {
    let profile = load_profile()?;
    let library = library
        .canonicalize()
        .map_err(|e| format!("library folder: {e}"))?;
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let card = check_dest(&library, card, home.as_deref(), system_dev)?;
    for (i, rel) in files.iter().enumerate() {
        progress(i, files.len(), rel);
        if !profile.supported(Path::new(rel)) {
            return Err(format!("not a song: {rel}"));
        }
        write_file(&card, &library, rel, true)
            .map_err(|e| format!("import stopped at {rel}: {e} ({i} imported before the stop)"))?;
    }
    progress(files.len(), files.len(), "");
    Ok(files.len())
}

#[tauri::command]
pub async fn card_import(
    app: tauri::AppHandle,
    card: String,
    files: Vec<String>,
) -> Result<usize, String> {
    use tauri::Emitter;
    let system_dev = system_volume()?;
    let events = app.clone();
    blocking(app, move |_, root| {
        let progress = |done: usize, total: usize, file: &str| {
            let _ = events.emit("sync-progress", (done, total, file));
        };
        import_files(root, Path::new(&card), &files, system_dev, &progress)
    })
    .await
}

// Same picker as pick_root, but only returns the path; the card is never stored.
#[tauri::command]
pub async fn pick_card(app: tauri::AppHandle) -> Result<String, String> {
    use tauri_plugin_dialog::DialogExt;
    let picked =
        tauri::async_runtime::spawn_blocking(move || app.dialog().file().blocking_pick_folder())
            .await
            .map_err(|e| e.to_string())?;
    let path = picked.ok_or("no folder chosen")?;
    Ok(path
        .as_path()
        .ok_or("folder is not a local path")?
        .to_string_lossy()
        .into_owned())
}

// Read-only: lists what a sync would copy, update and delete, and keeps that list under plan_id.
#[tauri::command]
pub async fn sync_preview(app: tauri::AppHandle, dest_root: String) -> Result<SyncPreview, String> {
    let system_dev = system_volume()?;
    blocking(app, move |db, root| {
        preview(&PLANS, db, root, &dest_root, system_dev)
    })
    .await
}

// Runs exactly the stored preview. The plan is spent whether or not it finishes.
#[tauri::command]
pub async fn sync_apply(
    app: tauri::AppHandle,
    plan_id: String,
    confirm_delete: bool,
) -> Result<ApplyResult, String> {
    use tauri::Emitter;
    let system_dev = system_volume()?;
    let events = app.clone();
    blocking(app, move |_, root| {
        let progress = |done: usize, total: usize, file: &str| {
            // A dropped progress event only affects the bar, never the sync.
            let _ = events.emit("sync-progress", (done, total, file));
        };
        apply_plan(
            &PLANS,
            root,
            &plan_id,
            confirm_delete,
            system_dev,
            &progress,
        )
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::time::Duration;

    // A device ID no real volume has, so temp dirs are never taken for the system disk.
    const ELSEWHERE: u64 = u64::MAX;

    fn put(root: &Path, rel: &str, bytes: &[u8], secs: u64) -> String {
        let p = root.join(rel);
        fs::create_dir_all(p.parent().expect("parent")).expect("mkdir");
        fs::write(&p, bytes).expect("write");
        File::options()
            .write(true)
            .open(&p)
            .and_then(|f| f.set_modified(UNIX_EPOCH + Duration::from_secs(secs)))
            .expect("set mtime");
        p.to_string_lossy().into_owned()
    }

    // Returns (base, library, card), all canonical.
    fn dirs() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let base = tempfile::tempdir().expect("tmp");
        let lib = base.path().canonicalize().expect("canon").join("lib");
        let card = base.path().canonicalize().expect("canon").join("card");
        fs::create_dir_all(&lib).expect("lib");
        fs::create_dir_all(&card).expect("card");
        (base, lib, card)
    }

    fn tree(root: &Path) -> Vec<PathBuf> {
        let mut v: Vec<_> = WalkDir::new(root)
            .into_iter()
            .map(|e| e.expect("walk").into_path())
            .collect();
        v.sort();
        v
    }

    #[test]
    fn import_copies_card_songs_and_never_replaces() {
        let (_base, lib, card) = dirs();
        put(&card, "A/new.flac", b"card song", 5);
        put(&card, "A/both.flac", b"card copy", 5);
        put(&lib, "A/both.flac", b"library copy", 5);
        put(&card, "notes.txt", b"x", 5);
        let none = |_: usize, _: usize, _: &str| {};
        let n =
            import_files(&lib, &card, &["A/new.flac".into()], ELSEWHERE, &none).expect("import");
        assert_eq!(n, 1);
        assert_eq!(
            fs::read(lib.join("A/new.flac")).expect("read"),
            b"card song"
        );
        for bad in [
            "A/both.flac",
            "../card/A/new.flac",
            "notes.txt",
            "/etc/hosts",
        ] {
            assert!(
                import_files(&lib, &card, &[bad.into()], ELSEWHERE, &none).is_err(),
                "{bad}"
            );
        }
        assert_eq!(
            fs::read(lib.join("A/both.flac")).expect("read"),
            b"library copy"
        );
    }

    #[test]
    fn bundled_profile_loads() {
        let p = load_profile().expect("profile");
        assert_eq!(p.playlist_folder, "Playlists");
        assert_eq!(p.playlist_path_style, "absolute");
        assert!(p.case_insensitive);
        assert!(p.extensions.contains(&"flac".to_owned()));
    }

    #[test]
    fn bad_profiles_rejected() {
        let ok = SNOWSKY;
        for bad in [
            ok.replace("\"Playlists\"", "\"\""),
            ok.replace("\"Playlists\"", "\"/Playlists\""),
            ok.replace("\"Playlists\"", "\"..\""),
            ok.replace("\"Playlists\"", "\".\""),
            ok.replace("\"Playlists\"", "\"a/b\""),
            ok.replace("\"Playlists\"", "\"..\\\\x\""),
            ok.replace("\"absolute\"", "\"relative\""),
            ok.replace("\"flac\"", "\".flac\""),
            ok.replace("\"flac\"", "\"FLAC\""),
            ok.replace("extensions = [", "extensions = [] #"),
            format!("{ok}\nsurprise = 1\n"),
        ] {
            assert!(parse_profile(&bad).is_err(), "accepted:\n{bad}");
        }
    }

    #[test]
    fn dest_checks() {
        let (_base, lib, card) = dirs();
        let s = |p: &Path| p.to_string_lossy().into_owned();
        assert_eq!(
            check_dest(&lib, &s(&card), None, ELSEWHERE).expect("ok"),
            card
        );

        let inside = lib.join("card");
        fs::create_dir_all(&inside).expect("mkdir");
        let parent = lib.parent().expect("parent").to_path_buf();
        for bad in [lib.clone(), inside, parent, PathBuf::from("/")] {
            assert!(
                check_dest(&lib, &s(&bad), None, ELSEWHERE).is_err(),
                "{bad:?}"
            );
        }
        // Home root, not a directory, missing.
        assert!(check_dest(&lib, &s(&card), Some(&card), ELSEWHERE).is_err());
        let file = put(&card, "f.txt", b"x", 1);
        assert!(check_dest(&lib, &file, None, ELSEWHERE).is_err());
        assert!(check_dest(&lib, &s(&card.join("nope")), None, ELSEWHERE).is_err());
        // Only paths that exist here: a missing one fails on canonicalize, which proves nothing.
        for sys in [
            "/System", "/Library", "/usr", "/bin", "/etc", "/var", "/usr/bin",
        ] {
            if Path::new(sys).is_dir() {
                let err = check_dest(&lib, sys, None, ELSEWHERE).expect_err(sys);
                assert!(err.contains("system folder"), "{sys}: {err}");
            }
        }
        // Home root is refused, a folder inside it is fine.
        let home = tempfile::tempdir().expect("home");
        let home_path = home.path().canonicalize().expect("canon");
        let err = check_dest(&lib, &s(&home_path), Some(&home_path), ELSEWHERE).expect_err("home");
        assert!(err.contains("system folder"), "{err}");
        let sub = home_path.join("card");
        fs::create_dir_all(&sub).expect("mkdir");
        assert_eq!(
            check_dest(&lib, &s(&sub), Some(&home_path), ELSEWHERE).expect("ok"),
            sub
        );
    }

    #[cfg(unix)]
    #[test]
    fn card_on_the_system_disk_rejected() {
        let (_base, lib, card) = dirs();
        let here = volume_id(&card).expect("dev");
        let err = check_dest(&lib, &card, None, here).expect_err("same volume");
        assert!(err.contains("system disk"), "{err}");
        assert_eq!(
            check_dest(&lib, &card, None, here ^ 1).expect("other"),
            card
        );
        // Apply re-checks too, so a plan cannot outlive a card folder that moved to the system disk.
        let plans = Plans::new();
        let id = stored(&plans, &lib, &card, &[]);
        assert!(apply_plan(&plans, &lib, &id, true, here, &|_, _, _| {}).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn swapped_parent_is_noticed() {
        use std::os::unix::fs::symlink;
        let (base, _lib, card) = dirs();
        let dir = card.join("a");
        fs::create_dir_all(&dir).expect("mkdir");
        let id = checked_dir(&card, &dir).expect("plain");
        assert_eq!(checked_dir(&card, &dir).expect("same"), id);
        // Another folder under the same name.
        fs::rename(&dir, card.join("old")).expect("mv");
        fs::create_dir(&dir).expect("mkdir");
        assert_ne!(checked_dir(&card, &dir).expect("new"), id);
        // A link out of the card.
        let outside = base.path().canonicalize().expect("canon").join("outside");
        fs::create_dir_all(&outside).expect("mkdir");
        fs::remove_dir(&dir).expect("rm");
        symlink(&outside, &dir).expect("link");
        assert!(checked_dir(&card, &dir).is_err());
    }

    #[test]
    fn plan_lists_copy_update_unchanged_delete_without_writing() {
        let (_base, lib, card) = dirs();
        let tracks = vec![
            put(&lib, "z/new.flac", b"new", 10),
            put(&lib, "b/size.mp3", b"longer", 10),
            put(&lib, "b/time.mp3", b"same", 20),
            put(&lib, "d.ogg", b"same", 10),
            put(&lib, "a/Case.FLAC", b"same", 10),
            put(&lib, "a/new.opus", b"x", 10),
            put(&lib, "notes.txt", b"x", 10),
            put(&lib, "Playlists/in.mp3", b"x", 10),
            put(&lib, "profiles/in.mp3", b"x", 10),
            put(&lib, "Playlists/sub/deep.mp3", b"x", 10),
            put(&lib, "x/profiles/deep.mp3", b"x", 10),
        ];
        put(&card, "b/size.mp3", b"short", 10);
        put(&card, "b/time.mp3", b"same", 10);
        put(&card, "D.OGG", b"same", 10);
        put(&card, "a/case.flac", b"same", 10);
        put(&card, "old/gone.wav", b"x", 10);
        put(&card, "Zed.mp3", b"x", 10);
        put(&card, "readme.txt", b"x", 10);
        put(&card, "Playlists/keep.flac", b"x", 10);
        put(&card, "profiles/keep.flac", b"x", 10);
        put(&card, "Playlists/sub/deep.flac", b"x", 10);
        put(&card, "x/PLAYLISTS/deep.flac", b"x", 10);
        put(&card, "profiles/a/b/deep.flac", b"x", 10);
        put(&card, "a/._junk.flac", b"x", 10);

        let before = tree(&card);
        let profile = load_profile().expect("profile");
        let got = plan(&profile, &lib, &tracks, &card).expect("plan");
        assert_eq!(got.copy, ["a/new.opus", "z/new.flac"]);
        assert_eq!(got.update, ["b/size.mp3", "b/time.mp3"]);
        assert_eq!(got.delete, ["Zed.mp3", "old/gone.wav"]);
        assert_eq!(
            (
                got.copy_count,
                got.update_count,
                got.delete_count,
                got.unchanged_count
            ),
            (2, 2, 2, 2)
        );
        let mut reversed = tracks.clone();
        reversed.reverse();
        assert_eq!(plan(&profile, &lib, &reversed, &card).expect("plan"), got);
        assert_eq!(tree(&card), before);
    }

    #[test]
    fn preview_reads_tracks_from_the_index() {
        let (base, lib, card) = dirs();
        let a = put(&lib, "a.flac", b"x", 5);
        let db = crate::open_db(&base.path().join("crate.db")).expect("db");
        db.execute(
            "INSERT INTO tracks (path, size, mtime) VALUES (?1, 1, 5)",
            [&a],
        )
        .expect("insert");
        let plans = Plans::new();
        let got = preview(&plans, &db, &lib, &card.to_string_lossy(), ELSEWHERE).expect("preview");
        assert_eq!(got.copy, ["a.flac"]);
        assert_eq!(got.plan_id.len(), 32);
        assert!(preview(&plans, &db, &lib, &lib.to_string_lossy(), ELSEWHERE).is_err());
        assert!(tree(&card).len() == 1);
    }

    #[cfg(unix)]
    #[test]
    fn symlink_escapes_rejected() {
        use std::os::unix::fs::symlink;
        let (base, lib, card) = dirs();
        let outside = base.path().canonicalize().expect("canon").join("outside");
        fs::create_dir_all(&outside).expect("mkdir");
        let profile = load_profile().expect("profile");

        // Card subfolder links out of the card.
        let track = put(&lib, "b/c.mp3", b"x", 1);
        symlink(&outside, card.join("b")).expect("link");
        assert!(plan(&profile, &lib, std::slice::from_ref(&track), &card).is_err());
        fs::remove_file(card.join("b")).expect("unlink");

        // Card file links out of the card.
        fs::create_dir_all(card.join("b")).expect("mkdir");
        let target = put(&outside, "t.mp3", b"x", 1);
        symlink(&target, card.join("b/c.mp3")).expect("link");
        assert!(plan(&profile, &lib, std::slice::from_ref(&track), &card).is_err());
        fs::remove_file(card.join("b/c.mp3")).expect("unlink");

        // Library track links out of the library.
        symlink(&target, lib.join("evil.mp3")).expect("link");
        let evil = lib.join("evil.mp3").to_string_lossy().into_owned();
        assert!(plan(&profile, &lib, &[evil], &card).is_err());
    }

    // Same as a preview, minus the database: plan, then store.
    fn stored(plans: &Plans, lib: &Path, card: &Path, tracks: &[String]) -> String {
        previewed(plans, lib, card, tracks).0
    }

    // Preview without the database: audio plan, playlist plan, then store.
    fn previewed(
        plans: &Plans,
        lib: &Path,
        card: &Path,
        tracks: &[String],
    ) -> (String, SyncPreview) {
        let profile = load_profile().expect("profile");
        let mut p = plan(&profile, lib, tracks, card).expect("plan");
        let (playlist_copy, playlist_update) =
            plan_playlists(lib, card, &mut p).expect("playlists");
        let id = plans
            .insert(StoredPlan {
                library: lib.to_path_buf(),
                dest: card.to_path_buf(),
                copy: p.copy.clone(),
                update: p.update.clone(),
                delete: p.delete.clone(),
                playlist_copy,
                playlist_update,
                created: Instant::now(),
            })
            .expect("insert");
        (id, p)
    }

    fn modified(p: &Path) -> Duration {
        fs::metadata(p)
            .and_then(|m| m.modified())
            .expect("mtime")
            .duration_since(UNIX_EPOCH)
            .expect("epoch")
    }

    #[test]
    fn apply_copies_updates_deletes_and_spends_the_plan() {
        let (_base, lib, card) = dirs();
        let tracks = vec![
            put(&lib, "new/n.flac", b"new", 100),
            put(&lib, "u.mp3", b"updated", 200),
            put(&lib, "same.mp3", b"same", 300),
        ];
        put(&card, "u.mp3", b"old", 1);
        put(&card, "same.mp3", b"same", 300);
        put(&card, "gone/deep/g.wav", b"x", 1);
        put(&card, "keep/k.wav.txt", b"x", 1);
        let plans = Plans::new();
        let id = stored(&plans, &lib, &card, &tracks);

        let got = apply_plan(&plans, &lib, &id, true, ELSEWHERE, &|_, _, _| {}).expect("apply");
        assert_eq!(
            got,
            ApplyResult {
                copied: 1,
                updated: 1,
                deleted: 1,
                ..Default::default()
            }
        );
        assert_eq!(fs::read(card.join("new/n.flac")).expect("read"), b"new");
        assert_eq!(modified(&card.join("new/n.flac")), Duration::from_secs(100));
        assert_eq!(fs::read(card.join("u.mp3")).expect("read"), b"updated");
        assert_eq!(modified(&card.join("u.mp3")), Duration::from_secs(200));
        assert_eq!(modified(&card.join("same.mp3")), Duration::from_secs(300));
        // Empty parents go, the card root and non-audio files stay.
        assert!(!card.join("gone").exists());
        assert!(card.join("keep/k.wav.txt").exists());
        // The preview now matches the card, and the plan cannot run twice.
        let again = plan(&load_profile().expect("profile"), &lib, &tracks, &card).expect("plan");
        assert_eq!(
            (again.copy_count, again.update_count, again.delete_count),
            (0, 0, 0)
        );
        assert!(apply_plan(&plans, &lib, &id, true, ELSEWHERE, &|_, _, _| {}).is_err());
    }

    #[test]
    fn delete_needs_confirmation_and_refusal_touches_nothing() {
        let (_base, lib, card) = dirs();
        let tracks = vec![put(&lib, "a.mp3", b"a", 5)];
        put(&card, "old.mp3", b"x", 5);
        let plans = Plans::new();
        let id = stored(&plans, &lib, &card, &tracks);
        let before = tree(&card);

        let err = apply_plan(&plans, &lib, &id, false, ELSEWHERE, &|_, _, _| {}).expect_err("gate");
        assert!(err.contains("confirm"), "{err}");
        assert_eq!(tree(&card), before);
        // The refused call does not burn the plan; confirming works.
        let got = apply_plan(&plans, &lib, &id, true, ELSEWHERE, &|_, _, _| {}).expect("apply");
        assert_eq!((got.copied, got.deleted), (1, 1));
        assert!(!card.join("old.mp3").exists());

        // No deletes: no confirmation needed.
        let id = stored(&plans, &lib, &card, &tracks);
        assert_eq!(
            apply_plan(&plans, &lib, &id, false, ELSEWHERE, &|_, _, _| {}).expect("apply"),
            ApplyResult::default()
        );
    }

    #[test]
    fn apply_runs_the_preview_not_a_new_plan() {
        let (_base, lib, card) = dirs();
        let mut tracks = vec![put(&lib, "a.mp3", b"a", 5)];
        put(&card, "old.mp3", b"x", 5);
        let plans = Plans::new();
        let id = stored(&plans, &lib, &card, &tracks);
        // Changes after the preview: a new source and a new card file.
        tracks.push(put(&lib, "late.mp3", b"l", 5));
        put(&card, "later.mp3", b"x", 5);

        let got = apply_plan(&plans, &lib, &id, true, ELSEWHERE, &|_, _, _| {}).expect("apply");
        assert_eq!((got.copied, got.updated, got.deleted), (1, 0, 1));
        assert!(card.join("a.mp3").exists());
        assert!(!card.join("late.mp3").exists());
        assert!(card.join("later.mp3").exists());
        assert!(!card.join("old.mp3").exists());
    }

    #[test]
    fn unknown_and_expired_plans_rejected() {
        let (_base, lib, card) = dirs();
        let tracks = vec![put(&lib, "a.mp3", b"a", 5)];
        let plans = Plans::new();
        assert!(apply_plan(&plans, &lib, "nope", true, ELSEWHERE, &|_, _, _| {}).is_err());
        let id = stored(&plans, &lib, &card, &tracks);
        plans.list()[0].1.created = Instant::now()
            .checked_sub(PLAN_TTL + Duration::from_secs(1))
            .expect("old instant");
        let err =
            apply_plan(&plans, &lib, &id, true, ELSEWHERE, &|_, _, _| {}).expect_err("expired");
        assert!(err.contains("expired"), "{err}");
        assert!(!card.join("a.mp3").exists());
        assert!(apply_plan(&plans, &lib, &id, true, ELSEWHERE, &|_, _, _| {}).is_err());
    }

    #[test]
    fn plan_ids_are_random_hex_and_store_is_capped() {
        let (_base, lib, card) = dirs();
        let plans = Plans::new();
        let ids: Vec<_> = (0..6).map(|_| stored(&plans, &lib, &card, &[])).collect();
        for id in &ids {
            assert_eq!(id.len(), 32);
            assert!(id.chars().all(|c| c.is_ascii_hexdigit()));
        }
        assert_eq!(ids.iter().collect::<HashSet<_>>().len(), 6);
        let kept: Vec<_> = plans.list().iter().map(|(k, _)| k.clone()).collect();
        assert_eq!(kept, ids[2..]);
    }

    #[test]
    fn poisoned_store_still_works() {
        let (_base, lib, card) = dirs();
        let plans = Plans::new();
        std::thread::scope(|s| {
            let _ = s
                .spawn(|| {
                    let _guard = plans.0.lock().expect("lock");
                    panic!("poison");
                })
                .join();
        });
        assert!(plans.0.is_poisoned());
        let id = stored(&plans, &lib, &card, &[]);
        assert!(apply_plan(&plans, &lib, &id, false, ELSEWHERE, &|_, _, _| {}).is_ok());
    }

    #[test]
    fn apply_rejects_bad_roots() {
        let (base, lib, card) = dirs();
        let plans = Plans::new();
        let make = |library: &Path, dest: &Path, copy: &[&str]| {
            plans
                .insert(StoredPlan {
                    library: library.to_path_buf(),
                    dest: dest.to_path_buf(),
                    copy: copy.iter().map(|s| (*s).to_owned()).collect(),
                    update: vec![],
                    delete: vec![],
                    playlist_copy: vec![],
                    playlist_update: vec![],
                    created: Instant::now(),
                })
                .expect("insert")
        };
        put(&lib, "a.mp3", b"a", 5);

        // Card inside the library, library inside the card.
        let inside = lib.join("card");
        fs::create_dir_all(&inside).expect("mkdir");
        let id = make(&lib, &inside, &["a.mp3"]);
        assert!(apply_plan(&plans, &lib, &id, true, ELSEWHERE, &|_, _, _| {}).is_err());
        assert!(!inside.join("a.mp3").exists());
        let parent = base.path().canonicalize().expect("canon");
        let id = make(&lib, &parent, &["a.mp3"]);
        assert!(apply_plan(&plans, &lib, &id, true, ELSEWHERE, &|_, _, _| {}).is_err());
        assert!(!parent.join("a.mp3").exists());

        // System folders.
        for sys in ["/usr", "/etc", "/var"] {
            if Path::new(sys).is_dir() {
                let id = make(&lib, Path::new(sys), &["a.mp3"]);
                let err =
                    apply_plan(&plans, &lib, &id, true, ELSEWHERE, &|_, _, _| {}).expect_err(sys);
                assert!(err.contains("system folder"), "{sys}: {err}");
            }
        }

        // Library root differs from the one previewed; card folder gone.
        let id = make(&lib, &card, &["a.mp3"]);
        assert!(apply_plan(&plans, &card, &id, true, ELSEWHERE, &|_, _, _| {}).is_err());
        let id = make(&lib, &card.join("missing"), &["a.mp3"]);
        assert!(apply_plan(&plans, &lib, &id, true, ELSEWHERE, &|_, _, _| {}).is_err());
        assert!(!card.join("a.mp3").exists());
    }

    #[test]
    fn unsafe_stored_paths_rejected() {
        let (_base, lib, card) = dirs();
        let outside = put(&lib, "../escape.mp3", b"x", 5);
        for rel in ["../escape.mp3", "/etc/x.mp3", "a/../b.mp3", "./a.mp3"] {
            assert!(write_file(&lib, &card, rel, true).is_err(), "{rel}");
            assert!(delete_file(&card, rel).is_err(), "{rel}");
        }
        assert!(Path::new(&outside).exists());
    }

    #[cfg(unix)]
    #[test]
    fn apply_never_follows_symlinks() {
        use std::os::unix::fs::symlink;
        let (base, lib, card) = dirs();
        let outside = base.path().canonicalize().expect("canon").join("outside");
        fs::create_dir_all(&outside).expect("mkdir");
        let victim = put(&outside, "v.mp3", b"victim", 5);
        let tracks = vec![put(&lib, "b/c.mp3", b"new", 7)];
        put(&card, "b/c.mp3", b"old", 1);
        put(&card, "b/d.mp3", b"x", 1);
        let plans = Plans::new();

        // Card folder turned into a link after the preview: copy/update and delete both refuse.
        let id = stored(&plans, &lib, &card, &tracks);
        fs::rename(card.join("b"), card.join("b.real")).expect("mv");
        symlink(&outside, card.join("b")).expect("link");
        assert!(apply_plan(&plans, &lib, &id, true, ELSEWHERE, &|_, _, _| {}).is_err());
        assert_eq!(fs::read(&victim).expect("read"), b"victim");
        assert_eq!(fs::read_dir(&outside).expect("dir").count(), 1);
        fs::remove_file(card.join("b")).expect("unlink");
        fs::rename(card.join("b.real"), card.join("b")).expect("mv");

        // Target file turned into a link: neither overwritten nor deleted through it.
        let id = stored(&plans, &lib, &card, &tracks);
        fs::remove_file(card.join("b/c.mp3")).expect("rm");
        symlink(&victim, card.join("b/c.mp3")).expect("link");
        assert!(apply_plan(&plans, &lib, &id, true, ELSEWHERE, &|_, _, _| {}).is_err());
        assert_eq!(fs::read(&victim).expect("read"), b"victim");
        fs::remove_file(card.join("b/c.mp3")).expect("unlink");
        put(&card, "b/c.mp3", b"old", 1);
        // The plain delete of b/d.mp3 ran before the refused update; put it back.
        put(&card, "b/d.mp3", b"x", 1);

        let id = stored(&plans, &lib, &card, &tracks);
        fs::remove_file(card.join("b/d.mp3")).expect("rm");
        symlink(&victim, card.join("b/d.mp3")).expect("link");
        assert!(apply_plan(&plans, &lib, &id, true, ELSEWHERE, &|_, _, _| {}).is_err());
        assert_eq!(fs::read(&victim).expect("read"), b"victim");
        assert!(
            card.join("b/d.mp3")
                .symlink_metadata()
                .expect("meta")
                .is_symlink()
        );

        // Library source turned into a link.
        // Step above updated c.mp3 before the delete refused; put the old copy back.
        fs::remove_file(card.join("b/d.mp3")).expect("rm");
        put(&card, "b/c.mp3", b"old", 1);
        let id = stored(&plans, &lib, &card, &tracks);
        fs::remove_file(lib.join("b/c.mp3")).expect("rm");
        symlink(&victim, lib.join("b/c.mp3")).expect("link");
        let err =
            apply_plan(&plans, &lib, &id, true, ELSEWHERE, &|_, _, _| {}).expect_err("source link");
        assert!(err.contains("symlink"), "{err}");
        assert_eq!(fs::read(card.join("b/c.mp3")).expect("read"), b"old");
    }

    #[test]
    fn one_second_gap_is_unchanged_and_progress_counts_every_step() {
        let (_base, lib, card) = dirs();
        let tracks = vec![put(&lib, "a.mp3", b"a", 101), put(&lib, "b.mp3", b"b", 5)];
        put(&card, "a.mp3", b"a", 100);
        put(&card, "old.mp3", b"x", 5);
        let got = plan(&load_profile().expect("profile"), &lib, &tracks, &card).expect("plan");
        assert_eq!(got.unchanged_count, 1);
        assert!(got.update.is_empty());
        let plans = Plans::new();
        let id = stored(&plans, &lib, &card, &tracks);
        let seen = std::cell::RefCell::new(Vec::new());
        apply_plan(&plans, &lib, &id, true, ELSEWHERE, &|d, t, f| {
            seen.borrow_mut().push((d, t, f.to_owned()))
        })
        .expect("apply");
        let seen = seen.into_inner();
        // Delete first, then the copy, then the final 100%.
        assert_eq!(seen[0], (0, 2, "old.mp3".to_owned()));
        assert_eq!(seen[1], (1, 2, "b.mp3".to_owned()));
        assert_eq!(seen.last(), Some(&(2, 2, String::new())));
    }

    #[test]
    fn partial_failure_names_completed_counts_and_spends_the_plan() {
        let (_base, lib, card) = dirs();
        let tracks = vec![
            put(&lib, "a.mp3", b"a", 5),
            put(&lib, "b.mp3", b"b", 5),
            put(&lib, "c.mp3", b"c", 5),
        ];
        put(&card, "old.mp3", b"x", 5);
        let plans = Plans::new();
        let id = stored(&plans, &lib, &card, &tracks);
        // Source vanishes after the preview; copies run in sorted order, so a.mp3 lands first.
        fs::remove_file(lib.join("b.mp3")).expect("rm");

        let err =
            apply_plan(&plans, &lib, &id, true, ELSEWHERE, &|_, _, _| {}).expect_err("partial");
        assert!(err.contains("b.mp3"), "{err}");
        assert!(err.contains("1 copied, 0 updated, 1 deleted"), "{err}");
        assert!(card.join("a.mp3").exists());
        assert!(!card.join("c.mp3").exists());
        // Deletes run before copies, so the confirmed delete already happened.
        assert!(!card.join("old.mp3").exists());
        assert!(apply_plan(&plans, &lib, &id, true, ELSEWHERE, &|_, _, _| {}).is_err());
    }

    fn s(p: &Path) -> String {
        p.to_string_lossy().into_owned()
    }

    #[test]
    fn playlist_entries_map_to_absolute_card_paths_and_missing_are_reported() {
        let (_base, lib, card) = dirs();
        let a = put(&lib, "Artist/a.flac", b"a", 5);
        put(&lib, "Artist/b.flac", b"b", 5);
        let gone = s(&lib.join("Artist/gone.flac"));
        put(
            &lib,
            "Playlists/mix.m3u8",
            format!("\u{feff}#EXTM3U\n#EXTINF:1,x\n{a}\n../Artist/b.flac\n{gone}\n").as_bytes(),
            5,
        );
        put(&lib, "Playlists/notes.txt", b"x", 5);
        let before = tree(&card);

        let plans = Plans::new();
        let (_, got) = previewed(&plans, &lib, &card, &[]);
        assert_eq!(got.playlist_copy, ["mix.m3u8"]);
        assert!(got.playlist_update.is_empty());
        assert_eq!(got.playlist_unchanged_count, 0);
        assert_eq!(got.missing_playlist_entries, [format!("mix.m3u8: {gone}")]);
        // Preview alone writes nothing.
        assert_eq!(tree(&card), before);

        let (id, _) = previewed(&plans, &lib, &card, &[]);
        let r = apply_plan(&plans, &lib, &id, false, ELSEWHERE, &|_, _, _| {}).expect("apply");
        assert_eq!((r.playlists_copied, r.playlists_updated), (1, 0));
        let want = format!(
            "#EXTM3U\n#EXTINF:1,x\n{}\n{}\n{gone}\n",
            s(&card.join("Artist/a.flac")),
            s(&card.join("Artist/b.flac")),
        );
        assert_eq!(
            fs::read_to_string(card.join("Playlists/mix.m3u8")).expect("read"),
            want
        );
        // Same playlist again: unchanged.
        let (_, again) = previewed(&plans, &lib, &card, &[]);
        assert_eq!(again.playlist_unchanged_count, 1);
        assert!(again.playlist_copy.is_empty() && again.playlist_update.is_empty());
    }

    #[test]
    fn playlist_entries_outside_the_library_are_rejected() {
        let (base, lib, card) = dirs();
        let outside = put(base.path(), "other/x.flac", b"x", 5);
        let profile = load_profile().expect("profile");
        for entry in [
            outside,
            "/nonexistent/elsewhere.flac".to_owned(),
            "../../x.flac".to_owned(),
            s(&lib.join("a/../../x.flac")),
        ] {
            put(
                &lib,
                "Playlists/bad.m3u8",
                format!("#EXTM3U\n{entry}\n").as_bytes(),
                5,
            );
            let mut p = SyncPreview::default();
            assert!(plan_playlists(&lib, &card, &mut p).is_err(), "{entry}");
        }
        assert_eq!(tree(&card).len(), 1);
    }

    #[test]
    fn changed_playlist_applies_the_previewed_bytes_only() {
        let (_base, lib, card) = dirs();
        let a = put(&lib, "a.flac", b"a", 5);
        put(
            &lib,
            "Playlists/one.m3u8",
            format!("#EXTM3U\n{a}\n").as_bytes(),
            5,
        );
        put(&card, "Playlists/one.m3u8", b"#EXTM3U\nold\n", 5);
        put(&card, "Playlists/keep.m3u8", b"mine", 5);
        let plans = Plans::new();
        let (id, p) = previewed(&plans, &lib, &card, &[]);
        assert_eq!(p.playlist_update, ["one.m3u8"]);

        // Source changes and a new source playlist appear after the preview: neither is used.
        put(&lib, "Playlists/one.m3u8", b"#EXTM3U\nchanged\n", 6);
        put(&lib, "Playlists/late.m3u8", b"#EXTM3U\n", 6);
        let r = apply_plan(&plans, &lib, &id, false, ELSEWHERE, &|_, _, _| {}).expect("apply");
        assert_eq!(
            (r.playlists_copied, r.playlists_updated, r.deleted),
            (0, 1, 0)
        );
        assert_eq!(
            fs::read_to_string(card.join("Playlists/one.m3u8")).expect("read"),
            format!("#EXTM3U\n{}\n", s(&card.join("a.flac")))
        );
        assert!(!card.join("Playlists/late.m3u8").exists());
        // Card playlists with no source are never deleted.
        assert_eq!(
            fs::read(card.join("Playlists/keep.m3u8")).expect("read"),
            b"mine"
        );
    }

    #[test]
    fn playlist_that_appears_after_preview_is_not_overwritten() {
        let (_base, lib, card) = dirs();
        put(&lib, "Playlists/new.m3u8", b"#EXTM3U\n", 5);
        let plans = Plans::new();
        let (id, p) = previewed(&plans, &lib, &card, &[]);
        assert_eq!(p.playlist_copy, ["new.m3u8"]);
        put(&card, "Playlists/new.m3u8", b"user file", 5);
        let err =
            apply_plan(&plans, &lib, &id, false, ELSEWHERE, &|_, _, _| {}).expect_err("appeared");
        assert!(err.contains("appeared"), "{err}");
        assert_eq!(
            fs::read(card.join("Playlists/new.m3u8")).expect("read"),
            b"user file"
        );
    }

    #[cfg(unix)]
    #[test]
    fn playlist_symlinks_rejected() {
        use std::os::unix::fs::symlink;
        let (base, lib, card) = dirs();
        let outside = base.path().canonicalize().expect("canon").join("outside");
        fs::create_dir_all(&outside).expect("mkdir");
        let victim = put(&outside, "v.m3u8", b"victim", 5);
        put(&lib, "Playlists/p.m3u8", b"#EXTM3U\n", 5);
        let plans = Plans::new();
        let profile = load_profile().expect("profile");

        // Card Playlists folder is a link: preview refuses.
        symlink(&outside, card.join("Playlists")).expect("link");
        let mut p = SyncPreview::default();
        assert!(plan_playlists(&lib, &card, &mut p).is_err());
        fs::remove_file(card.join("Playlists")).expect("unlink");

        // Folder turned into a link after the preview: apply refuses.
        let (id, _) = previewed(&plans, &lib, &card, &[]);
        symlink(&outside, card.join("Playlists")).expect("link");
        assert!(apply_plan(&plans, &lib, &id, false, ELSEWHERE, &|_, _, _| {}).is_err());
        fs::remove_file(card.join("Playlists")).expect("unlink");

        // Target file is a link: preview refuses, and so does apply after a swap.
        fs::create_dir_all(card.join("Playlists")).expect("mkdir");
        put(&card, "Playlists/p.m3u8", b"old", 5);
        let (id, _) = previewed(&plans, &lib, &card, &[]);
        fs::remove_file(card.join("Playlists/p.m3u8")).expect("rm");
        symlink(&victim, card.join("Playlists/p.m3u8")).expect("link");
        assert!(apply_plan(&plans, &lib, &id, false, ELSEWHERE, &|_, _, _| {}).is_err());
        assert!(plan_playlists(&lib, &card, &mut p).is_err());
        assert_eq!(fs::read(&victim).expect("read"), b"victim");

        // Library playlist that is a link is skipped, never read.
        fs::remove_file(card.join("Playlists/p.m3u8")).expect("rm");
        fs::remove_file(lib.join("Playlists/p.m3u8")).expect("rm");
        let secret = put(&outside, "s.m3u8", b"#EXTM3U\n/etc/passwd\n", 5);
        symlink(&secret, lib.join("Playlists/p.m3u8")).expect("link");
        let mut q = SyncPreview::default();
        plan_playlists(&lib, &card, &mut q).expect("skip");
        assert!(q.playlist_copy.is_empty());
    }
}
