// CUE sheets: one audio file holding a whole album, split into tracks by INDEX 01 times.
// Hand-written: the format is a few line types, and the crates.io parsers are small and stale.
use crate::tagedit::TagEdits;
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Default, PartialEq)]
pub struct Sheet {
    pub title: Option<String>,
    pub performer: Option<String>,
    pub date: Option<String>,
    pub genre: Option<String>,
    pub files: Vec<String>,
    pub tracks: Vec<CueTrack>,
}

#[derive(Debug, Default, PartialEq)]
pub struct CueTrack {
    pub number: u32,
    pub title: Option<String>,
    pub performer: Option<String>,
    pub start_ms: i64,
}

// One library row per track, with the same fallbacks the scanner uses for tagged files.
pub struct Row {
    pub number: u32,
    pub title: String,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub album_artist: Option<String>,
    pub year: Option<i64>,
    pub genre: Option<String>,
    pub start_ms: i64,
    pub duration_ms: Option<i64>,
}

// Rows for CUE tracks use "<sheet>#<nn>" as their unique path.
pub fn track_path(cue: &Path, number: u32) -> String {
    format!("{}#{number:02}", cue.to_string_lossy())
}

pub fn split_track_path(path: &str) -> Option<(&str, u32)> {
    let (cue, n) = path.rsplit_once('#')?;
    Some((cue, n.parse().ok()?))
}

// Quoted value, or the rest of the line when unquoted.
fn text(rest: &str) -> String {
    let r = rest.trim();
    match r.strip_prefix('"') {
        Some(q) => q.split('"').next().unwrap_or_default().to_owned(),
        None => r.to_owned(),
    }
}

// FILE "name" TYPE: the name is quoted, or everything before the type word.
fn file_name(rest: &str) -> String {
    let r = rest.trim();
    match r.strip_prefix('"') {
        Some(_) => text(r),
        None => r.rsplit_once(' ').map_or(r, |(n, _)| n).to_owned(),
    }
}

// mm:ss:ff with 75 frames per second.
fn time_ms(s: &str) -> Option<i64> {
    let mut p = s.split(':').map(|n| n.parse::<i64>().ok());
    let (m, sec, f) = (p.next()??, p.next()??, p.next()??);
    Some((m * 60 + sec) * 1000 + f * 1000 / 75)
}

fn non_empty(s: String) -> Option<String> {
    (!s.trim().is_empty()).then_some(s)
}

pub fn parse(text_in: &str) -> Result<Sheet, String> {
    let mut sheet = Sheet::default();
    for line in text_in.trim_start_matches('\u{feff}').lines() {
        let l = line.trim();
        let (key, rest) = l.split_once(char::is_whitespace).unwrap_or((l, ""));
        let track = sheet.tracks.last_mut();
        match key.to_ascii_uppercase().as_str() {
            "FILE" => sheet.files.push(file_name(rest)),
            "TRACK" => {
                let number = rest
                    .split_whitespace()
                    .next()
                    .and_then(|n| n.parse().ok())
                    .ok_or_else(|| format!("bad line: {l}"))?;
                sheet.tracks.push(CueTrack {
                    number,
                    start_ms: -1,
                    ..Default::default()
                });
            }
            "TITLE" => match track {
                Some(t) => t.title = non_empty(text(rest)),
                None => sheet.title = non_empty(text(rest)),
            },
            "PERFORMER" => match track {
                Some(t) => t.performer = non_empty(text(rest)),
                None => sheet.performer = non_empty(text(rest)),
            },
            "INDEX" => {
                let mut p = rest.split_whitespace();
                if let (Some("01"), Some(t), Some(track)) = (p.next(), p.next(), track) {
                    track.start_ms = time_ms(t).ok_or_else(|| format!("bad line: {l}"))?;
                }
            }
            "REM" if track.is_none() => {
                let (k, v) = rest
                    .trim()
                    .split_once(char::is_whitespace)
                    .unwrap_or((rest, ""));
                match k.to_ascii_uppercase().as_str() {
                    "DATE" => sheet.date = non_empty(text(v)),
                    "GENRE" => sheet.genre = non_empty(text(v)),
                    _ => {}
                }
            }
            _ => {}
        }
    }
    if sheet.tracks.is_empty() {
        return Err("no tracks".into());
    }
    if let Some(t) = sheet.tracks.iter().find(|t| t.start_ms < 0) {
        return Err(format!("track {} has no INDEX 01", t.number));
    }
    Ok(sheet)
}

// The one audio file the sheet names, in the sheet's folder. Rippers often write ".wav" for a
// file later compressed to FLAC, so a same-named file with another audio extension also counts.
pub fn audio_file(cue: &Path, sheet: &Sheet) -> Option<PathBuf> {
    let [name] = sheet.files.as_slice() else {
        return None;
    };
    let name = Path::new(name);
    if !matches!(
        name.components().collect::<Vec<_>>()[..],
        [Component::Normal(_)]
    ) {
        return None;
    }
    let dir = cue.parent()?;
    let exact = dir.join(name);
    if exact.is_file() {
        return Some(exact);
    }
    let stem = name.file_stem()?.to_string_lossy().to_lowercase();
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .find(|p| {
            p.is_file()
                && p.file_stem()
                    .is_some_and(|s| s.to_string_lossy().to_lowercase() == stem)
                && p.extension().is_some_and(|e| {
                    crate::index::AUDIO_EXTS.contains(&e.to_string_lossy().to_lowercase().as_str())
                })
        })
}

// A sheet that splits one audio file. Sheets for already-split albums (one FILE per track),
// non-UTF-8 sheets and broken ones return None, so their files are indexed as usual.
pub fn load(cue: &Path) -> Result<Option<(Sheet, PathBuf)>, String> {
    let bytes = std::fs::read(cue).map_err(|e| format!("{}: {e}", cue.display()))?;
    let Ok(text) = String::from_utf8(bytes) else {
        return Ok(None);
    };
    let Ok(sheet) = parse(&text) else {
        return Ok(None);
    };
    Ok(audio_file(cue, &sheet).map(|audio| (sheet, audio)))
}

pub fn rows(sheet: &Sheet, total_ms: Option<i64>) -> Vec<Row> {
    let year = sheet.date.as_deref().and_then(crate::index::leading_int);
    sheet
        .tracks
        .iter()
        .enumerate()
        .map(|(i, t)| {
            let end = sheet.tracks.get(i + 1).map(|n| n.start_ms).or(total_ms);
            let artist = t.performer.clone().or_else(|| sheet.performer.clone());
            Row {
                number: t.number,
                title: t
                    .title
                    .clone()
                    .unwrap_or_else(|| format!("Track {:02}", t.number)),
                album_artist: sheet.performer.clone().or_else(|| artist.clone()),
                artist,
                album: sheet.title.clone(),
                year,
                genre: sheet.genre.clone(),
                start_ms: t.start_ms,
                duration_ms: end.map(|e| (e - t.start_ms).max(0)),
            }
        })
        .collect()
}

fn starts_with_words(line: &str, key: &str) -> bool {
    let words: Vec<&str> = key.split(' ').collect();
    let got: Vec<&str> = line.split_whitespace().take(words.len()).collect();
    got.len() == words.len()
        && got
            .iter()
            .zip(&words)
            .all(|(a, b)| a.eq_ignore_ascii_case(b))
}

// Lines [start, end) of the header (track None) or of one TRACK block.
fn region(lines: &[String], track: Option<u32>) -> Result<(usize, usize), String> {
    let is_track = |l: &String| starts_with_words(l, "TRACK");
    let start = match track {
        None => 0,
        Some(n) => {
            lines
                .iter()
                .position(|l| {
                    is_track(l)
                        && l.split_whitespace().nth(1).and_then(|x| x.parse().ok()) == Some(n)
                })
                .ok_or_else(|| format!("track {n} is not in the sheet"))?
                + 1
        }
    };
    let end = lines[start..]
        .iter()
        .position(is_track)
        .map_or(lines.len(), |i| start + i);
    Ok((start, end))
}

fn set(
    lines: &mut Vec<String>,
    track: Option<u32>,
    key: &str,
    value: &Option<String>,
    quote: bool,
) -> Result<(), String> {
    let Some(value) = value.as_deref().map(str::trim) else {
        return Ok(());
    };
    if value.contains(['"', '\n', '\r']) {
        return Err(format!(
            "{key} cannot contain quotes or line breaks in a CUE sheet"
        ));
    }
    let (start, end) = region(lines, track)?;
    let found = (start..end).find(|&i| starts_with_words(&lines[i], key));
    if value.is_empty() {
        if let Some(i) = found {
            lines.remove(i);
        }
        return Ok(());
    }
    let shown = if quote || value.contains(char::is_whitespace) {
        format!("\"{value}\"")
    } else {
        value.to_owned()
    };
    match found {
        Some(i) => {
            let indent: String = lines[i].chars().take_while(|c| c.is_whitespace()).collect();
            lines[i] = format!("{indent}{key} {shown}");
        }
        None if track.is_some() => lines.insert(start, format!("    {key} {shown}")),
        // Header fields go before the FILE line, where rippers put them.
        None => {
            let at = (start..end)
                .find(|&i| starts_with_words(&lines[i], "FILE"))
                .unwrap_or(end);
            lines.insert(at, format!("{key} {shown}"));
        }
    }
    Ok(())
}

// Applies tag edits to the sheet: album fields to the header, title and artist to each track.
// Written to a temp file and renamed over the sheet, keeping its BOM and line endings.
pub fn edit(cue: &Path, numbers: &[u32], edits: &TagEdits) -> Result<(), String> {
    if edits.extra.values().any(|v| !v.trim().is_empty()) || edits.disc_no.is_some() {
        return Err(
            "CUE tracks only support title, artist, album, album artist, year and genre".into(),
        );
    }
    if let Some(n) = edits.track_no.as_deref().map(str::trim)
        && (numbers.len() != 1 || n.parse::<u32>().ok() != Some(numbers[0]))
    {
        return Err("the track number of a CUE track comes from the sheet".into());
    }
    let raw = std::fs::read_to_string(cue).map_err(|e| e.to_string())?;
    let bom = raw.starts_with('\u{feff}');
    let body = raw.trim_start_matches('\u{feff}');
    let nl = if body.contains("\r\n") { "\r\n" } else { "\n" };
    let mut lines: Vec<String> = body.lines().map(str::to_owned).collect();
    set(&mut lines, None, "TITLE", &edits.album, true)?;
    set(&mut lines, None, "PERFORMER", &edits.album_artist, true)?;
    set(&mut lines, None, "REM DATE", &edits.year, false)?;
    set(&mut lines, None, "REM GENRE", &edits.genre, false)?;
    for &n in numbers {
        set(&mut lines, Some(n), "TITLE", &edits.title, true)?;
        set(&mut lines, Some(n), "PERFORMER", &edits.artist, true)?;
    }
    let mut out = if bom {
        "\u{feff}".to_owned()
    } else {
        String::new()
    };
    out.push_str(&lines.join(nl));
    if body.ends_with('\n') {
        out.push_str(nl);
    }
    parse(&out)?;
    let dir = cue.parent().ok_or("sheet has no folder")?;
    let tmp = tempfile::NamedTempFile::new_in(dir).map_err(|e| e.to_string())?;
    std::fs::write(tmp.path(), out).map_err(|e| e.to_string())?;
    tmp.persist(cue).map_err(|e| e.error.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHEET: &str = "\u{feff}REM GENRE Pop\r\nREM DATE 2006\r\nPERFORMER \"Teresa Teng\"\r\nTITLE \"Chinese Best\"\r\nFILE \"Album.wav\" WAVE\r\n  TRACK 01 AUDIO\r\n    TITLE \"One\"\r\n    INDEX 01 00:00:00\r\n  TRACK 02 AUDIO\r\n    TITLE \"Two\"\r\n    PERFORMER \"Guest\"\r\n    INDEX 00 03:48:70\r\n    INDEX 01 03:51:70\r\n";

    #[test]
    fn parses_times_fallbacks_and_audio_with_other_extension() {
        let sheet = parse(SHEET).expect("parse");
        assert_eq!(sheet.files, ["Album.wav"]);
        assert_eq!(sheet.tracks[1].start_ms, 231_933);
        let rows = rows(&sheet, Some(300_000));
        assert_eq!(rows[0].artist.as_deref(), Some("Teresa Teng"));
        assert_eq!(rows[1].artist.as_deref(), Some("Guest"));
        assert_eq!(rows[1].album_artist.as_deref(), Some("Teresa Teng"));
        assert_eq!(rows[0].duration_ms, Some(231_933));
        assert_eq!(rows[1].duration_ms, Some(68_067));
        assert_eq!(rows[0].year, Some(2006));

        let dir = tempfile::tempdir().expect("dir");
        let cue = dir.path().join("Album.cue");
        std::fs::write(&cue, SHEET).expect("write");
        assert!(load(&cue).expect("load").is_none(), "no audio yet");
        std::fs::write(dir.path().join("Album.flac"), b"x").expect("write");
        let (_, audio) = load(&cue).expect("load").expect("sheet");
        assert_eq!(audio, dir.path().join("Album.flac"));

        let split = "FILE \"01.wav\" WAVE\n TRACK 01 AUDIO\n INDEX 01 00:00:00\nFILE \"02.wav\" WAVE\n TRACK 02 AUDIO\n INDEX 01 00:00:00\n";
        assert!(audio_file(&cue, &parse(split).expect("parse")).is_none());
        let escape = "FILE \"../x.flac\" WAVE\n TRACK 01 AUDIO\n INDEX 01 00:00:00\n";
        assert!(audio_file(&cue, &parse(escape).expect("parse")).is_none());
        assert_eq!(split_track_path(&track_path(&cue, 2)).map(|x| x.1), Some(2));
    }

    #[test]
    fn edit_rewrites_fields_and_keeps_bom_and_crlf() {
        let dir = tempfile::tempdir().expect("dir");
        let cue = dir.path().join("Album.cue");
        std::fs::write(&cue, SHEET).expect("write");
        let edits = TagEdits {
            title: Some("Second".into()),
            artist: Some(String::new()),
            album: Some("New Album".into()),
            genre: Some("City Pop".into()),
            ..Default::default()
        };
        edit(&cue, &[2], &edits).expect("edit");
        let out = std::fs::read_to_string(&cue).expect("read");
        assert!(out.starts_with('\u{feff}'));
        assert!(!out.replace("\r\n", "").contains('\n'), "line endings kept");
        let sheet = parse(&out).expect("parse");
        assert_eq!(sheet.title.as_deref(), Some("New Album"));
        assert_eq!(sheet.genre.as_deref(), Some("City Pop"));
        assert_eq!(sheet.tracks[0].title.as_deref(), Some("One"));
        assert_eq!(sheet.tracks[1].title.as_deref(), Some("Second"));
        assert_eq!(sheet.tracks[1].performer, None);
        assert_eq!(sheet.tracks[1].start_ms, 231_933);

        // A field the track lacks is added inside its own block.
        let artist = TagEdits {
            artist: Some("Solo".into()),
            ..Default::default()
        };
        edit(&cue, &[1], &artist).expect("edit");
        let sheet = parse(&std::fs::read_to_string(&cue).expect("read")).expect("parse");
        assert_eq!(sheet.tracks[0].performer.as_deref(), Some("Solo"));
        assert_eq!(sheet.performer.as_deref(), Some("Teresa Teng"));

        let quote = TagEdits {
            title: Some("a \"b\"".into()),
            ..Default::default()
        };
        assert!(edit(&cue, &[1], &quote).is_err());
        let disc = TagEdits {
            disc_no: Some("2".into()),
            ..Default::default()
        };
        assert!(edit(&cue, &[1], &disc).is_err());
        let same_no = TagEdits {
            track_no: Some("1".into()),
            ..Default::default()
        };
        assert!(edit(&cue, &[1], &same_no).is_ok());
    }
}
