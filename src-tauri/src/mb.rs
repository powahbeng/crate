// MusicBrainz release matching: `search_releases` fetches, `score_release` ranks (pure, offline).
use crate::tagedit::{TagEdits, blocking, check_path};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const REPO_URL: &str = "https://github.com/powahbeng/crate";
const MAX_CANDIDATES: usize = 5;
// Beyond this much total drift per track the durations clearly belong to another release.
const MAX_DRIFT_MS_PER_TRACK: f64 = 2000.0;
const DURATION_MISMATCH_CAP: f64 = 0.5;

// Weights of each component; only components with data on both sides count, the rest are renormalised.
struct Weights {
    titles: f64,
    duration: f64,
    count: f64,
    album: f64,
    artist: f64,
}
const WEIGHTS: Weights = Weights {
    titles: 0.30,
    duration: 0.25,
    count: 0.20,
    album: 0.15,
    artist: 0.10,
};

pub struct TrackInput {
    pub title: String,
    pub duration_ms: Option<i64>,
    pub track_no: Option<i64>,
}

pub struct AlbumInput {
    pub artist: String,
    pub album: String,
    pub tracks: Vec<TrackInput>,
}

#[derive(Deserialize, Debug)]
pub struct MbCredit {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub joinphrase: Option<String>,
}

#[derive(Deserialize, Debug)]
pub struct MbTrack {
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub length: Option<i64>,
    #[serde(default)]
    pub number: Option<String>,
}

#[derive(Deserialize, Debug)]
pub struct MbMedium {
    #[serde(rename = "track-count", default)]
    pub track_count: Option<i64>,
    // Search results say "track", lookups with inc=recordings say "tracks".
    #[serde(default, alias = "track")]
    pub tracks: Vec<MbTrack>,
}

#[derive(Deserialize, Debug)]
pub struct MbRelease {
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(rename = "artist-credit", default)]
    pub artist_credit: Vec<MbCredit>,
    #[serde(default)]
    pub date: Option<String>,
    #[serde(default)]
    pub media: Vec<MbMedium>,
}

#[derive(Deserialize)]
struct SearchResponse {
    #[serde(default)]
    releases: Vec<MbRelease>,
}

#[derive(Serialize, Debug)]
pub struct MatchCandidate {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub date: Option<String>,
    pub track_count: Option<i64>,
    pub score: f64,
}

// Lowercase, drop punctuation, collapse whitespace.
fn normalize(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_alphanumeric() {
                c.to_lowercase().next().unwrap_or(c)
            } else {
                ' '
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

// None when either side is empty: nothing to compare, so the component is dropped.
fn text_sim(a: &str, b: &str) -> Option<f64> {
    let (a, b) = (normalize(a), normalize(b));
    if a.is_empty() || b.is_empty() {
        return None;
    }
    Some(strsim::jaro_winkler(&a, &b))
}

fn credit_name(release: &MbRelease) -> String {
    release
        .artist_credit
        .iter()
        .map(|c| format!("{}{}", c.name, c.joinphrase.as_deref().unwrap_or("")))
        .collect()
}

fn release_tracks(release: &MbRelease) -> Vec<&MbTrack> {
    release.media.iter().flat_map(|m| &m.tracks).collect()
}

fn release_track_count(release: &MbRelease) -> i64 {
    release
        .media
        .iter()
        .map(|m| m.track_count.unwrap_or(m.tracks.len() as i64))
        .sum()
}

fn count_score(a: usize, b: usize) -> Option<f64> {
    let max = a.max(b);
    if a == 0 || b == 0 {
        return None;
    }
    Some(1.0 - a.abs_diff(b) as f64 / max as f64)
}

// Sum of all durations, only if every track has one (a partial sum would mislead).
fn total_ms(durations: impl Iterator<Item = Option<i64>>) -> Option<i64> {
    let mut sum = 0;
    let mut n = 0;
    for d in durations {
        sum += d?;
        n += 1;
    }
    (n > 0).then_some(sum)
}

// Returns (score 0..1, drift exceeds the per-track allowance).
fn duration_score(input_ms: i64, release_ms: i64, tracks: usize) -> (f64, bool) {
    let allowed = MAX_DRIFT_MS_PER_TRACK * tracks.max(1) as f64;
    let drift = (input_ms - release_ms).abs() as f64;
    ((1.0 - drift / allowed).clamp(0.0, 1.0), drift > allowed)
}

fn track_no(t: &MbTrack) -> Option<i64> {
    t.number.as_deref()?.trim().parse().ok()
}

// Pairs (input index, release index): by track number where both have it (and release numbers
// are unique, i.e. not multi-disc), then greedy best title similarity for the rest.
fn pair_tracks(input: &[TrackInput], release: &[&MbTrack]) -> Vec<(usize, usize)> {
    let nums: Vec<Option<i64>> = release.iter().map(|t| track_no(t)).collect();
    let mut seen = std::collections::HashSet::new();
    let unique = nums.iter().flatten().all(|n| seen.insert(*n));
    let mut pairs = Vec::new();
    let mut used_in = vec![false; input.len()];
    let mut used_rel = vec![false; release.len()];
    if unique {
        for (i, t) in input.iter().enumerate() {
            let Some(n) = t.track_no else { continue };
            if let Some(j) = nums.iter().position(|m| *m == Some(n)) {
                pairs.push((i, j));
                used_in[i] = true;
                used_rel[j] = true;
            }
        }
    }
    let mut cands: Vec<(f64, usize, usize)> = Vec::new();
    for (i, t) in input.iter().enumerate().filter(|(i, _)| !used_in[*i]) {
        for (j, r) in release.iter().enumerate().filter(|(j, _)| !used_rel[*j]) {
            cands.push((text_sim(&t.title, &r.title).unwrap_or(0.0), i, j));
        }
    }
    cands.sort_by(|a, b| b.0.total_cmp(&a.0));
    for (_, i, j) in cands {
        if !used_in[i] && !used_rel[j] {
            used_in[i] = true;
            used_rel[j] = true;
            pairs.push((i, j));
        }
    }
    pairs
}

// Mean title similarity over the longer side, so unpaired extra tracks count as misses.
fn titles_score(input: &[TrackInput], release: &[&MbTrack]) -> Option<f64> {
    let n = input.len().max(release.len());
    if input.is_empty() || release.is_empty() {
        return None;
    }
    let sum: f64 = pair_tracks(input, release)
        .into_iter()
        .map(|(i, j)| text_sim(&input[i].title, &release[j].title).unwrap_or(0.0))
        .sum();
    Some(sum / n as f64)
}

// 0.0..=1.0, higher is a better match. Pure: no I/O.
pub fn score_release(input: &AlbumInput, release: &MbRelease) -> f64 {
    let rel_tracks = release_tracks(release);
    let in_count = input.tracks.len();
    let rel_count = release_track_count(release).max(0) as usize;

    let in_total = total_ms(input.tracks.iter().map(|t| t.duration_ms));
    let rel_total = total_ms(rel_tracks.iter().map(|t| t.length));
    let duration = match (in_total, rel_total) {
        (Some(a), Some(b)) => Some(duration_score(a, b, in_count.max(rel_count))),
        _ => None,
    };

    let parts = [
        (WEIGHTS.titles, titles_score(&input.tracks, &rel_tracks)),
        (WEIGHTS.duration, duration.map(|d| d.0)),
        (WEIGHTS.count, count_score(in_count, rel_count)),
        (WEIGHTS.album, text_sim(&input.album, &release.title)),
        (
            WEIGHTS.artist,
            text_sim(&input.artist, &credit_name(release)),
        ),
    ];
    let (sum, weight) = parts
        .iter()
        .filter_map(|(w, s)| s.map(|s| (w * s, *w)))
        .fold((0.0, 0.0), |(a, b), (x, y)| (a + x, b + y));
    let score = if weight > 0.0 { sum / weight } else { 0.0 };
    match duration {
        Some((_, true)) => score.min(DURATION_MISMATCH_CAP),
        _ => score,
    }
}

// Lucene phrase: quote it and escape the characters that would end or alter it.
fn lucene_phrase(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

fn search_query(input: &AlbumInput) -> String {
    [("release", &input.album), ("artist", &input.artist)]
        .iter()
        .filter(|(_, v)| !v.trim().is_empty())
        .map(|(k, v)| format!("{k}:{}", lucene_phrase(v)))
        .collect::<Vec<_>>()
        .join(" AND ")
}

fn user_agent() -> String {
    format!("Crate/{} ( {REPO_URL} )", env!("CARGO_PKG_VERSION"))
}

static LAST_REQUEST: Mutex<Option<Instant>> = Mutex::new(None);

// MusicBrainz allows 1 request/second. Holding the lock while sleeping serialises callers.
fn wait_turn() -> std::sync::MutexGuard<'static, Option<Instant>> {
    let mut last = LAST_REQUEST.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(t) = *last {
        let since = t.elapsed();
        if since < Duration::from_secs(1) {
            std::thread::sleep(Duration::from_secs(1) - since);
        }
    }
    *last = Some(Instant::now());
    last
}

pub fn search_releases(input: &AlbumInput) -> Result<Vec<MatchCandidate>, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .build()
        .into();
    let _turn = wait_turn();
    let mut resp = agent
        .get("https://musicbrainz.org/ws/2/release/")
        .header("User-Agent", user_agent())
        .header("Accept", "application/json")
        .query("query", search_query(input))
        .query("fmt", "json")
        .query("limit", "8")
        .call()
        .map_err(|e| format!("MusicBrainz request failed: {e}"))?;
    let status = resp.status().as_u16();
    if status != 200 {
        return Err(format!("MusicBrainz returned HTTP {status}"));
    }
    let body = resp
        .body_mut()
        .read_to_string()
        .map_err(|e| format!("MusicBrainz response unreadable: {e}"))?;
    let parsed: SearchResponse =
        serde_json::from_str(&body).map_err(|e| format!("MusicBrainz response invalid: {e}"))?;
    let mut out: Vec<MatchCandidate> = parsed
        .releases
        .iter()
        .map(|r| MatchCandidate {
            id: r.id.clone(),
            title: r.title.clone(),
            artist: credit_name(r),
            date: r.date.clone(),
            track_count: Some(release_track_count(r)),
            score: score_release(input, r),
        })
        .collect();
    out.sort_by(|a, b| b.score.total_cmp(&a.score));
    out.truncate(MAX_CANDIDATES);
    Ok(out)
}

const MAX_COVER: u64 = 10 * 1024 * 1024;

// The id goes into a URL path, so only UUID shape gets through.
fn valid_mbid(s: &str) -> bool {
    s.len() == 36 && s.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
}

fn fetch_front_cover(release_mbid: &str) -> Result<Vec<u8>, String> {
    if !valid_mbid(release_mbid) {
        return Err("invalid release id".into());
    }
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .build()
        .into();
    let _turn = wait_turn();
    let mut resp = agent
        .get(format!(
            "https://coverartarchive.org/release/{release_mbid}/front-500"
        ))
        .header("User-Agent", user_agent())
        .call()
        .map_err(|e| format!("Cover Art Archive request failed: {e}"))?;
    match resp.status().as_u16() {
        200 => {}
        404 => return Err("no cover art for this release".into()),
        s => return Err(format!("Cover Art Archive returned HTTP {s}")),
    }
    resp.body_mut()
        .with_config()
        .limit(MAX_COVER)
        .read_to_vec()
        .map_err(|e| format!("Cover Art Archive response unreadable or over 10 MiB: {e}"))
}

// Temp file in the same dir, then rename, so a failed write keeps the old cover.
fn write_cover(dir: &Path, bytes: &[u8]) -> Result<PathBuf, String> {
    let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(|e| e.to_string())?;
    tmp.write_all(bytes).map_err(|e| e.to_string())?;
    let path = dir.join("cover.jpg");
    tmp.persist(&path).map_err(|e| e.to_string())?;
    Ok(path)
}

// The folder that holds these tracks and nothing else: their own, or the parent of disc folders.
// None when other music shares it, since a cover.jpg there would show on that music too.
fn album_folder(
    db: &rusqlite::Connection,
    root: &Path,
    paths: &[String],
) -> Result<Option<PathBuf>, String> {
    let mut dirs = std::collections::BTreeSet::new();
    for path in paths {
        check_path(root, path)?;
        dirs.extend(Path::new(path).parent());
    }
    let parents: std::collections::BTreeSet<_> = dirs.iter().filter_map(|d| d.parent()).collect();
    let dir = match (dirs.len(), parents.len()) {
        (1, _) => dirs.first(),
        (_, 1) => parents.first(),
        _ => None,
    };
    let Some(dir) = dir.filter(|d| **d != root && d.starts_with(root)) else {
        return Ok(None);
    };
    let ours: std::collections::HashSet<&str> = paths.iter().map(String::as_str).collect();
    let alone = crate::browse::paths_in(db, &dir.to_string_lossy())?
        .iter()
        .all(|p| ours.contains(p.as_str()));
    Ok(alone.then(|| dir.to_path_buf()))
}

#[tauri::command]
pub async fn fetch_cover(
    app: tauri::AppHandle,
    release_mbid: String,
    paths: Vec<String>,
) -> Result<String, String> {
    use tauri::Manager;
    let cache = app.path().app_cache_dir().map_err(|e| e.to_string())?;
    blocking(app, move |db, root| {
        let bytes = fetch_front_cover(&release_mbid)?;
        let dir = match album_folder(db, root, &paths)? {
            Some(dir) => dir,
            // Loose tracks: the image is only embedded, so keep it with the cached covers.
            None => {
                let dir = cache.join("covers").join(&release_mbid);
                std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
                dir
            }
        };
        let path = write_cover(&dir, &bytes)?;
        Ok(path.to_string_lossy().into_owned())
    })
    .await
}

#[tauri::command]
pub async fn match_album(
    app: tauri::AppHandle,
    paths: Vec<String>,
    artist: String,
    album: String,
) -> Result<Vec<MatchCandidate>, String> {
    if artist.trim().is_empty() && album.trim().is_empty() {
        return Err("type an artist or an album to search for".to_owned());
    }
    let conn = crate::open_db(&crate::db_path(&app)?)?;
    let tracks: Vec<TrackInput> = crate::browse::match_rows(&conn, &paths)?
        .into_iter()
        .map(|(_, t)| t)
        .collect();
    drop(conn);
    if tracks.is_empty() {
        return Err("no tracks to match".to_owned());
    }
    let input = AlbumInput {
        artist,
        album,
        tracks,
    };
    tauri::async_runtime::spawn_blocking(move || search_releases(&input))
        .await
        .map_err(|e| e.to_string())?
}

const MAX_RELEASE: u64 = 2 * 1024 * 1024;

pub fn fetch_release(mbid: &str) -> Result<MbRelease, String> {
    if !valid_mbid(mbid) {
        return Err("invalid release id".into());
    }
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .build()
        .into();
    let _turn = wait_turn();
    let mut resp = agent
        .get(format!("https://musicbrainz.org/ws/2/release/{mbid}"))
        .header("User-Agent", user_agent())
        .header("Accept", "application/json")
        .query("inc", "recordings+artist-credits")
        .query("fmt", "json")
        .call()
        .map_err(|e| format!("MusicBrainz request failed: {e}"))?;
    match resp.status().as_u16() {
        200 => {}
        404 => return Err("release not found".into()),
        s => return Err(format!("MusicBrainz returned HTTP {s}")),
    }
    let body = resp
        .body_mut()
        .with_config()
        .limit(MAX_RELEASE)
        .read_to_string()
        .map_err(|e| format!("MusicBrainz response unreadable or over 2 MiB: {e}"))?;
    serde_json::from_str(&body).map_err(|e| format!("MusicBrainz response invalid: {e}"))
}

// Some(numbers) only when every track has a number and none repeat (multi-disc repeats).
fn unique_numbers(nums: &[Option<i64>]) -> Option<std::collections::HashSet<i64>> {
    let mut seen = std::collections::HashSet::new();
    nums.iter()
        .all(|n| n.is_some_and(|n| seen.insert(n)))
        .then_some(seen)
}

// Indices in ascending track-number order; the given order when any number is missing or repeats
// (multi-disc), since sorting would then scramble the disc order.
fn sorted_order(nums: &[Option<i64>]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..nums.len()).collect();
    if unique_numbers(nums).is_some() {
        order.sort_by_key(|&i| nums[i]);
    }
    order
}

// Pairs by track number only when both sides have the same unique set of numbers. Any other
// case (shifted, missing or repeated numbers) sorts each side with `sorted_order` and pairs by
// position. Pure: no I/O.
pub fn map_release_to_tracks(
    local: &[(String, TrackInput)],
    release: &MbRelease,
) -> Result<Vec<(String, TagEdits)>, String> {
    let mb = release_tracks(release);
    if local.len() != mb.len() {
        return Err(format!(
            "track count differs: local {}, release {}",
            local.len(),
            mb.len()
        ));
    }
    let mb_nums: Vec<Option<i64>> = mb.iter().map(|t| track_no(t)).collect();
    let local_nums: Vec<Option<i64>> = local.iter().map(|(_, t)| t.track_no).collect();
    let same_set = match (unique_numbers(&local_nums), unique_numbers(&mb_nums)) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    };
    // (local index, release index) pairs.
    let pairs: Vec<(usize, usize)> = if same_set {
        (0..local.len())
            .filter_map(|i| Some((i, mb_nums.iter().position(|n| *n == local_nums[i])?)))
            .collect()
    } else {
        sorted_order(&local_nums)
            .into_iter()
            .zip(sorted_order(&mb_nums))
            .collect()
    };
    let artist = credit_name(release);
    let year = release
        .date
        .as_deref()
        .and_then(|d| d.get(..4))
        .filter(|y| y.bytes().all(|b| b.is_ascii_digit()))
        .map(str::to_owned);
    let mut out = Vec::with_capacity(local.len());
    for (i, j) in pairs {
        let path = &local[i].0;
        let t = mb[j];
        out.push((
            path.clone(),
            TagEdits {
                title: Some(t.title.clone()),
                artist: Some(artist.clone()),
                album_artist: Some(artist.clone()),
                album: Some(release.title.clone()),
                year: year.clone(),
                track_no: Some(mb_nums[j].map_or_else(|| (j + 1).to_string(), |n| n.to_string())),
                ..Default::default()
            },
        ));
    }
    Ok(out)
}

#[derive(Serialize, Debug)]
pub struct ProposedTrack {
    path: String,
    edits: TagEdits,
}

#[tauri::command]
pub async fn release_tags(
    app: tauri::AppHandle,
    paths: Vec<String>,
    release_mbid: String,
) -> Result<Vec<ProposedTrack>, String> {
    let conn = crate::open_db(&crate::db_path(&app)?)?;
    let local = crate::browse::match_rows(&conn, &paths)?;
    drop(conn);
    if local.is_empty() {
        return Err("no tracks to match".to_owned());
    }
    tauri::async_runtime::spawn_blocking(move || {
        let release = fetch_release(&release_mbid)?;
        Ok(map_release_to_tracks(&local, &release)?
            .into_iter()
            .map(|(path, edits)| ProposedTrack { path, edits })
            .collect())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load(name: &str) -> MbRelease {
        let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
        let body = std::fs::read_to_string(&path).expect("read fixture");
        let mut resp: SearchResponse = serde_json::from_str(&body).expect("parse fixture");
        resp.releases.remove(0)
    }

    fn album() -> AlbumInput {
        let rows = [
            ("Neon Highway", 214200),
            ("Midnight Radio", 187300),
            ("Glass Rain", 242900),
            ("Slow Burn", 198100),
            ("Parking Lot Stars", 226000),
            ("Last Exit Home", 305400),
        ];
        AlbumInput {
            artist: "The Lanterns".into(),
            album: "Night Drive".into(),
            tracks: rows
                .iter()
                .enumerate()
                .map(|(i, (t, d))| TrackInput {
                    title: t.to_string(),
                    duration_ms: Some(*d),
                    track_no: Some(i as i64 + 1),
                })
                .collect(),
        }
    }

    #[test]
    fn good_match_wins() {
        let input = album();
        let good = score_release(&input, &load("release_good.json"));
        let extra = score_release(&input, &load("release_extra_tracks.json"));
        let shifted = score_release(&input, &load("release_shifted.json"));
        assert!(good > 0.8, "good = {good}");
        assert!(good > extra + 0.2, "good {good} extra {extra}");
        assert!(good > shifted + 0.2, "good {good} shifted {shifted}");
    }

    #[test]
    fn duration_mismatch_is_capped() {
        let shifted = score_release(&album(), &load("release_shifted.json"));
        assert!(shifted <= DURATION_MISMATCH_CAP, "shifted = {shifted}");
    }

    #[test]
    fn scores_stay_in_range() {
        for f in [
            "release_good.json",
            "release_extra_tracks.json",
            "release_shifted.json",
        ] {
            let s = score_release(&album(), &load(f));
            assert!((0.0..=1.0).contains(&s), "{f} = {s}");
        }
        let empty = AlbumInput {
            artist: String::new(),
            album: String::new(),
            tracks: vec![],
        };
        let s = score_release(&empty, &load("release_good.json"));
        assert!((0.0..=1.0).contains(&s));
    }

    #[test]
    fn missing_durations_do_not_panic_or_zero() {
        let mut release = load("release_good.json");
        for m in &mut release.media {
            for t in &mut m.tracks {
                t.length = None;
            }
        }
        let s = score_release(&album(), &release);
        assert!(s > 0.8, "release without lengths = {s}");

        let mut input = album();
        for t in &mut input.tracks {
            t.duration_ms = None;
        }
        let s = score_release(&input, &load("release_good.json"));
        assert!(s > 0.8, "input without durations = {s}");
    }

    #[test]
    fn pairs_by_title_without_track_numbers() {
        let mut input = album();
        for t in &mut input.tracks {
            t.track_no = None;
        }
        input.tracks.reverse();
        let s = score_release(&input, &load("release_good.json"));
        assert!(s > 0.8, "shuffled, no numbers = {s}");
    }

    #[test]
    fn normalize_strips_punctuation_and_case() {
        assert_eq!(normalize("  Don't  Stop (Live)! "), "don t stop live");
    }

    #[test]
    fn query_escapes_quotes() {
        let input = AlbumInput {
            artist: "A".into(),
            album: "The \"Best\"".into(),
            tracks: vec![],
        };
        assert_eq!(
            search_query(&input),
            "release:\"The \\\"Best\\\"\" AND artist:\"A\""
        );
    }

    #[test]
    fn user_agent_format() {
        assert_eq!(
            user_agent(),
            format!(
                "Crate/{} ( https://github.com/powahbeng/crate )",
                env!("CARGO_PKG_VERSION")
            )
        );
    }

    #[test]
    fn mbid_shape() {
        assert!(valid_mbid("76df3287-6cda-33eb-8e9a-044b5e15ffdd"));
        assert!(!valid_mbid("../x"));
        assert!(!valid_mbid(""));
        assert!(!valid_mbid("76df3287-6cda-33eb-8e9a-044b5e15ffdd0"));
    }

    #[test]
    fn write_cover_replaces_existing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = write_cover(dir.path(), b"one").expect("write");
        assert_eq!(path, dir.path().join("cover.jpg"));
        assert_eq!(std::fs::read(&path).expect("read"), b"one");
        write_cover(dir.path(), b"second").expect("overwrite");
        assert_eq!(std::fs::read(&path).expect("read"), b"second");
        assert_eq!(std::fs::read_dir(dir.path()).expect("ls").count(), 1);
    }

    #[test]
    fn cover_file_only_goes_where_the_album_is_alone() {
        let db = crate::open_db(Path::new(":memory:")).expect("db");
        for p in [
            "/m/LP/CD1/1.mp3",
            "/m/LP/CD2/1.mp3",
            "/m/Mix/a.mp3",
            "/m/Mix/b.mp3",
            "/m/loose.mp3",
        ] {
            db.execute(
                "INSERT INTO tracks (path, size, mtime) VALUES (?1, 0, 0)",
                [p],
            )
            .expect("insert");
        }
        let dir = |paths: &[&str]| {
            let paths: Vec<String> = paths.iter().map(|p| p.to_string()).collect();
            album_folder(&db, Path::new("/m"), &paths)
        };
        let lp = Some(PathBuf::from("/m/LP"));
        assert_eq!(dir(&["/m/LP/CD1/1.mp3", "/m/LP/CD2/1.mp3"]), Ok(lp));
        let mix = Some(PathBuf::from("/m/Mix"));
        assert_eq!(dir(&["/m/Mix/a.mp3", "/m/Mix/b.mp3"]), Ok(mix));
        // Shares its folder, sits in the library folder itself, or spans two albums.
        assert_eq!(dir(&["/m/Mix/a.mp3"]), Ok(None));
        assert_eq!(dir(&["/m/loose.mp3"]), Ok(None));
        assert_eq!(dir(&["/m/Mix/a.mp3", "/m/LP/CD1/1.mp3"]), Ok(None));
        assert!(dir(&["/other/a.mp3"]).is_err());
    }

    fn local(nums: &[Option<i64>]) -> Vec<(String, TrackInput)> {
        album()
            .tracks
            .into_iter()
            .zip(nums)
            .enumerate()
            .map(|(i, (mut t, n))| {
                t.track_no = *n;
                (format!("/m/{i}.mp3"), t)
            })
            .collect()
    }

    #[test]
    fn maps_by_track_number() {
        // Rows in reverse order: numbers, not position, decide.
        let nums: Vec<_> = (1..=6).rev().map(Some).collect();
        let got = map_release_to_tracks(&local(&nums), &load("release_good.json")).expect("map");
        assert_eq!(got[0].0, "/m/0.mp3");
        let e = &got[0].1;
        assert_eq!(e.title.as_deref(), Some("Last Exit Home"));
        assert_eq!(e.track_no.as_deref(), Some("6"));
        assert_eq!(e.artist.as_deref(), Some("The Lanterns"));
        assert_eq!(e.album_artist.as_deref(), Some("The Lanterns"));
        assert_eq!(e.album.as_deref(), Some("Night Drive"));
        assert_eq!(e.year.as_deref(), Some("2019"));
        assert_eq!(got[5].1.title.as_deref(), Some("Neon Highway"));
    }

    #[test]
    fn maps_by_position_when_unnumbered_or_shifted() {
        let release = load("release_shifted.json");
        for nums in [
            [None; 6],
            [Some(2), Some(3), Some(4), Some(5), Some(6), Some(7)],
        ] {
            let got = map_release_to_tracks(&local(&nums), &release).expect("map");
            let titles: Vec<_> = got.iter().map(|(_, e)| e.title.clone().unwrap()).collect();
            assert_eq!(titles[0], "Neon Highway");
            assert_eq!(titles[5], "Last Exit Home");
            assert_eq!(got[2].1.track_no.as_deref(), Some("3"));
        }
    }

    #[test]
    fn count_mismatch_is_an_error() {
        let nums = [Some(1), Some(2), Some(3), Some(4), Some(5), Some(6)];
        let err = map_release_to_tracks(&local(&nums), &load("release_extra_tracks.json"))
            .expect_err("mismatch");
        assert_eq!(err, "track count differs: local 6, release 9");
    }

    #[test]
    fn unequal_number_sets_pair_by_position() {
        let nums = [Some(1), Some(2), Some(3), Some(4), Some(5), Some(7)];
        let got = map_release_to_tracks(&local(&nums), &load("release_good.json")).expect("map");
        assert_eq!(got[5].0, "/m/5.mp3");
        assert_eq!(got[5].1.title.as_deref(), Some("Last Exit Home"));
        assert_eq!(got[5].1.track_no.as_deref(), Some("6"));
    }

    #[test]
    fn shifted_numbers_out_of_order_pair_by_sorted_position() {
        // Local numbers 7..2 (reversed rows, shifted by one): lowest number gets track 1.
        let nums: Vec<_> = (2..=7).rev().map(Some).collect();
        let got = map_release_to_tracks(&local(&nums), &load("release_shifted.json")).expect("map");
        let title = |path: &str| {
            let (_, e) = got.iter().find(|(p, _)| p == path).expect("path");
            e.title.clone().expect("title")
        };
        // /m/5.mp3 holds the lowest number (2), /m/0.mp3 the highest (7).
        assert_eq!(title("/m/5.mp3"), "Neon Highway");
        assert_eq!(title("/m/0.mp3"), "Last Exit Home");
    }
}
