const { invoke, convertFileSrc } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

const $ = (sel) => document.querySelector(sel);
const els = {
  pick: $("#pick"),
  rescan: $("#rescan"),
  tree: $("#tree"),
  sourceName: $("#source-name"),
  progress: $("#progress"),
  query: $("#query"),
  status: $("#status"),
  undo: $("#undo"),
  error: $("#error"),
  artists: $("#artists"),
  albums: $("#albums"),
  albumsBack: $("#albums-back"),
  tracks: $("#tracks"),
  tracksHead: $("#tracks-h"),
  panes: $("#panes"),
  artistsPane: $("#artists-pane"),
  sendOpen: $("#send-open"),
  sendDlg: $("#send-dlg"),
  sendForm: $("#send-form"),
  sendCount: $("#send-count"),
  sendTo: $("#send-to"),
  sendNew: $("#send-new"),
  sendNewRow: $("#send-new-row"),
  sendError: $("#send-error"),
  sendOk: $("#send-ok"),
  gridToggle: $("#grid-toggle"),
  cols: $("#cols"),
  tracksPane: $("#tracks-pane"),
  filterFormat: $("#filter-format"),
  filterGenre: $("#filter-genre"),
  grid: $("#grid"),
  gridRows: $("#grid-rows"),
  gridActions: $("#grid-actions"),
  gridSave: $("#grid-save"),
  gridRevert: $("#grid-revert"),
  player: $("#player"),
  now: $("#now"),
  fileInfo: $("#file-info"),
  infoBox: $("#info-box"),
  dockMenu: $("#dock-menu"),
  panelToggle: $("#panel-toggle"),
  plQ: $("#pl-q"),
  plResults: $("#pl-results"),
  tagsHint: $("#tags-hint"),
  tagBar: $("#tag-bar"),
  editForm: $("#edit-form"),
  editSave: $("#edit-save"),
  editRevert: $("#edit-revert"),
  tagCover: $("#tag-cover"),
  extraFields: $("#extra-fields"),
  addField: $("#add-field"),
  editCount: $("#edit-count"),
  editError: $("#edit-error"),
  coverPick: $("#cover-pick"),
  coverName: $("#cover-name"),
  volume: $("#volume"),
  mute: $("#mute"),
  playBtn: $("#play-btn"),
  prevBtn: $("#prev-btn"),
  nextBtn: $("#next-btn"),
  seek: $("#seek"),
  pos: $("#pos"),
  dur: $("#dur"),
  coverRemove: $("#cover-remove"),
  coverUndo: $("#cover-undo"),
  coverAlbum: $("#cover-album"),
  sideTrees: $("#side-trees"),
  renameDlg: $("#rename-dlg"),
  renameForm: $("#rename-form"),
  renamePattern: $("#rename-pattern"),
  renameRows: $("#rename-rows"),
  renameError: $("#rename-error"),
  renameApply: $("#rename-apply"),
  matchForm: $("#match-form"),
  matchArtist: $("#match-artist"),
  matchAlbum: $("#match-album"),
  matchSearch: $("#match-search"),
  fillDlg: $("#fill-dlg"),
  fillForm: $("#fill-form"),
  fillPreset: $("#fill-preset"),
  fillPattern: $("#fill-pattern"),
  fillEmpty: $("#fill-empty"),
  fillRows: $("#fill-rows"),
  fillError: $("#fill-error"),
  fillApply: $("#fill-apply"),
  barCount: $("#bar-count"),
  barTools: $("#bar-tools"),
  barPlay: $("#bar-play"),
  fixOpen: $("#fix-open"),
  fixSide: $("#fix-side"),
  issues: $("#issues"),
  matchDlg: $("#match-dlg"),
  matchStatus: $("#match-status"),
  matchList: $("#match-list"),
  matchDiff: $("#match-diff"),
  matchCoverRow: $("#match-cover-row"),
  matchCover: $("#match-cover"),
  matchNote: $("#match-note"),
  matchError: $("#match-error"),
  matchApply: $("#match-apply"),
  matchCancel: $("#match-cancel"),
  libraryView: $("#library-view"),
  plView: $("#playlists-view"),
  plNew: $("#pl-new"),
  plStatus: $("#pl-status"),
  plError: $("#pl-error"),
  plList: $("#pl-list"),
  plHint: $("#pl-hint"),
  plTable: $("#pl-table"),
  plName: $("#pl-name"),
  plEntries: $("#pl-entries"),
  plArt: $("#pl-art"),
  plSave: $("#pl-save"),
  plRemove: $("#pl-remove"),
  plSide: $("#pl-side"),
  libSide: $("#lib-side"),
  devView: $("#device-view"),
  devPick: $("#dev-pick"),
  devCard: $("#dev-card"),
  devEmpty: $("#dev-empty"),
  devChosen: $("#dev-chosen"),
  devName: $("#dev-name"),
  devChange: $("#dev-change"),
  devActions: $("#dev-actions"),
  devStatus: $("#dev-status"),
  devError: $("#dev-error"),
  devPreview: $("#dev-preview"),
  devApply: $("#dev-apply"),
  devImport: $("#dev-import"),
  devResult: $("#dev-result"),
  devCounts: $("#dev-counts"),
  devTiles: $("#dev-tiles"),
  devProgress: $("#dev-progress"),
  devBar: $("#dev-bar"),
  devPct: $("#dev-pct"),
  devFile: $("#dev-file"),
  devLists: $("#dev-lists"),
  devDlg: $("#dev-dlg"),
  devDel: $("#dev-del"),
  devCancel: $("#dev-cancel"),
  devConfirm: $("#dev-confirm"),
};

let root = "";
let artist = null;
let album = null;
let searching = false;
// A folder or cleanup list from the sidebar that fills the Tracks pane, or null while browsing.
let side = null;
// Bumped per request so a slow older response can't overwrite a newer one.
const seq = { artists: 0, albums: 0, tracks: 0 };

function el(tag, className, text) {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}

function showError(err, out = els.error) {
  out.textContent = String(err);
  out.hidden = false;
}

function clearError(out = els.error) {
  out.hidden = true;
  out.textContent = "";
}

// Run a backend call; on failure show the error (in `out`) and return undefined.
async function call(cmd, args, out = els.error) {
  try {
    return await invoke(cmd, args);
  } catch (err) {
    showError(`${cmd}: ${err}`, out);
  }
}

// The status line. `undo` offers to take back the tag save it reports.
function say(text, undo = false) {
  els.status.textContent = text;
  els.undo.hidden = !undo;
}

// Writes tags as one undo step. Returns the tracks that failed, or null when nothing was written.
async function saveTags(items, out = els.error) {
  const failed = await call("write_tags", { items }, out);
  if (!failed) return null;
  if (failed.length) showError(failed.map((f) => `${baseName(f.path)}: ${f.error}`).join("\n"), out);
  const n = items.length - failed.length;
  if (n) say(`Tags saved on ${plural(n, "track")}.`, true);
  return failed;
}

async function undoTags() {
  if (dirty.size || coverChange || gridEdits.size) return say("Save or revert your open edits first, then undo.");
  // A second click while this runs would take back the save before it as well.
  if (els.undo.disabled) return;
  els.undo.disabled = true;
  clearError();
  const done = await call("undo_tags");
  els.undo.disabled = false;
  if (!done) return;
  if (done.failures.length) showError(done.failures.map((f) => `${baseName(f.path)}: ${f.error}`).join("\n"));
  await refresh();
  await loadPanel(true);
  say(done.count ? `Put back the old tags on ${plural(done.count, "track")}.` : "Nothing to undo.");
}
els.undo.addEventListener("click", undoTags);

function fmtTime(ms) {
  if (ms == null) return "";
  const s = Math.round(ms / 1000);
  return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;
}

function empty(list, text) {
  list.replaceChildren(el("li", "empty", text));
}

// One selectable row: a <button> inside an <li>, so Tab/Enter/Space work.
function row(selected, onPick, ...children) {
  const li = el("li", "row");
  const btn = el("button", "pick");
  btn.type = "button";
  btn.setAttribute("aria-pressed", String(selected));
  btn.append(...children);
  btn.addEventListener("click", onPick);
  li.append(btn);
  return li;
}

// Audio paths (embedded art) can't be decoded by <img>; only image files get requested.
const IMAGE_EXT = /\.(jpe?g|png|bmp|gif|webp)$/i;

function cover(path) {
  const box = el("span", "cover");
  if (path && IMAGE_EXT.test(path)) {
    const img = document.createElement("img");
    img.alt = "";
    img.loading = "lazy";
    // Art that can't load falls back to the CSS placeholder.
    img.addEventListener("error", () => img.remove());
    img.src = convertFileSrc(path);
    box.append(img);
  }
  return box;
}

// Artists and albums picked for "Add to playlist". Cmd/Ctrl-click adds to the pick, a plain click opens one.
const picked = { artists: new Set(), albums: new Set() };
let scope = "tracks";

// Album rows can repeat a title across artists, so picks are keyed by both.
const albumKey = (ar, al) => JSON.stringify([ar, al]);

function pickRow(kind, name, onOpen, ...kids) {
  const li = row(picked[kind].has(name), (e) => {
    scope = kind;
    if (e.metaKey || e.ctrlKey) {
      if (!picked[kind].delete(name)) picked[kind].add(name);
      return markRows();
    }
    onOpen();
  }, ...kids);
  li.firstChild.dataset.name = name;
  return li;
}

function markRows() {
  for (const [list, kind] of [[els.artists, "artists"], [els.albums, "albums"]]) {
    for (const b of list.querySelectorAll("button[data-name]")) {
      b.setAttribute("aria-pressed", String(picked[kind].has(b.dataset.name)));
    }
  }
  updateBar();
}

const picks = () => (scope === "tracks" ? selected.size : picked[scope].size);

function updateBar() {
  const n = picks();
  const noun = { tracks: "track", albums: "album", artists: "artist" }[scope];
  els.barTools.hidden = n === 0;
  els.barCount.textContent = n ? `${plural(n, noun)} selected` : shown.length ? plural(shown.length, "track") : "";
}

function renderArtists(list) {
  if (!list.length) return empty(els.artists, "No artists yet");
  els.artists.replaceChildren(
    ...list.map((a) =>
      pickRow(
        "artists",
        a.name,
        () => selectArtist(a.name),
        el("span", "grow", a.name),
        el("span", "meta", String(a.track_count)),
      ),
    ),
  );
}

function renderAlbums(list) {
  if (!list.length) return empty(els.albums, "No albums");
  els.albums.replaceChildren(
    ...list.map((a) => {
      const sub = [a.year, `${a.track_count} tracks`].filter(Boolean).join(" · ");
      const text = el("span", "grow");
      text.append(el("span", "name", a.album || "Unknown album"), el("span", "meta", sub));
      return pickRow("albums", albumKey(artist, a.album), () => selectAlbum(a.album), cover(a.cover_path), text);
    }),
  );
}

// Tracks on screen, the selected paths, the range anchor and the keyboard-focused row.
let shown = [];
const selected = new Set();
let anchor = 0;
let cur = 0;

function syncSelection() {
  els.tracks.querySelectorAll("li.track").forEach((li, i) => {
    li.setAttribute("aria-selected", String(selected.has(shown[i].path)));
    li.tabIndex = i === cur ? 0 : -1;
  });
  updateBar();
  loadPanel();
}

function resetTracks() {
  shown = loaded = [];
  loadedKey = "";
  els.filterFormat.hidden = els.filterGenre.hidden = true;
  selected.clear();
  els.tracks.replaceChildren();
  syncSelection();
}

// The list as loaded; `shown` is what is left of it after filtering, in sorted order.
let loaded = [];
let loadedKey = "";
let withArtist = false;
let sort = { by: null, down: false };

const format = (t) => (t.audio_path ?? t.path).split(".").pop().toUpperCase();
const SORT = {
  format,
  // Disc first, so a two-disc album stays in playing order.
  track_no: (t) => (t.track_no == null ? null : (t.disc_no ?? 0) * 10000 + t.track_no),
};
const { compare } = new Intl.Collator(undefined, { numeric: true, sensitivity: "base" });

const byPath = (a, b) => compare(a.path, b.path);

function sorted(list) {
  if (!sort.by) return list;
  const get = SORT[sort.by] ?? ((t) => t[sort.by]);
  // Tracks without a value stay at the end in both directions.
  return list
    .map((t) => [get(t), t])
    .sort(([a], [b]) => {
      if (a == null || b == null) return (a == null) - (b == null);
      return (typeof a === "number" ? a - b : compare(a, b)) * (sort.down ? -1 : 1);
    })
    .map(([, t]) => t);
}

function fillFilter(select, all, values) {
  const names = [...new Set(values.filter(Boolean))].sort(compare);
  const keep = names.includes(select.value) ? select.value : "";
  select.replaceChildren(Object.assign(el("option", "", all), { value: "" }), ...names.map((n) => el("option", "", n)));
  select.value = keep;
  // Stays while it filters, or there would be no way to switch it off.
  select.hidden = names.length < 2 && !keep;
}

function renderTracks(list, artists) {
  // A different list starts unsorted and unfiltered; a reload of the same one keeps both.
  const key = JSON.stringify([side?.key, browse, searching && els.query.value, artist, album]);
  if (key !== loadedKey) {
    loadedKey = key;
    sort = { by: null, down: false };
    els.filterFormat.value = els.filterGenre.value = "";
  }
  loaded = list;
  withArtist = artists;
  fillFilter(els.filterFormat, "All formats", list.map(format));
  fillFilter(els.filterGenre, "All genres", list.map((t) => t.genre));
  arrange();
}

function arrange() {
  const [f, g] = [els.filterFormat.value, els.filterGenre.value];
  for (const b of els.tracksPane.querySelectorAll("[data-sort]")) {
    const on = b.dataset.sort === sort.by;
    b.dataset.dir = on ? (sort.down ? "down" : "up") : "";
    const name = b.dataset.sort === "track_no" ? "Track number" : b.textContent;
    b.setAttribute("aria-label", on ? `${name}, sorted ${sort.down ? "down" : "up"}` : name);
  }
  showTracks(sorted(loaded.filter((t) => (!f || format(t) === f) && (!g || t.genre === g))));
}

// Up, then down, then back to the list's own order.
els.tracksPane.addEventListener("click", (e) => {
  const by = e.target.closest("[data-sort]")?.dataset.sort;
  if (!by) return;
  sort = sort.by !== by ? { by, down: false } : sort.down ? { by: null, down: false } : { by, down: true };
  arrange();
});
for (const s of [els.filterFormat, els.filterGenre]) s.addEventListener("change", arrange);

function showTracks(list) {
  shown = list;
  if (gridOn) renderGrid();
  const paths = new Set(list.map((t) => t.path));
  for (const p of selected) if (!paths.has(p)) selected.delete(p);
  cur = Math.min(cur, Math.max(list.length - 1, 0));
  anchor = Math.min(anchor, Math.max(list.length - 1, 0));
  if (!list.length) {
    els.tracks.replaceChildren(el("li", "empty", searching ? "No matches" : side?.none ?? "No tracks"));
    return syncSelection();
  }
  els.tracks.replaceChildren(
    ...list.map((t, i) => {
      const li = el("li", "row track");
      li.setAttribute("role", "option");
      li.dataset.i = String(i);
      const no = [t.disc_no, t.track_no].filter((n) => n != null).join("-");
      const text = el("span", "grow");
      text.append(el("span", "name", t.title || "Untitled"));
      if (withArtist) {
        const sub = [t.artist, t.album].filter(Boolean).join(" · ");
        text.append(el("span", "meta near", sub));
      }
      const far = [t.artist, t.album, t.year, t.genre, format(t)].map((v) => el("span", "meta far", String(v ?? "")));
      li.append(el("span", "no", no), text, ...far, el("span", "meta end", fmtTime(t.duration_ms)));
      return li;
    }),
  );
  syncSelection();
  markPlaying();
}

function selectRange(a, b) {
  selected.clear();
  for (let k = Math.min(a, b); k <= Math.max(a, b); k++) selected.add(shown[k].path);
}

function toggle(i) {
  const p = shown[i].path;
  if (!selected.delete(p)) selected.add(p);
  anchor = i;
}

els.tracks.addEventListener("click", (e) => {
  const li = e.target.closest("li.track");
  if (!li) return;
  const i = Number(li.dataset.i);
  cur = i;
  scope = "tracks";
  if (e.shiftKey) selectRange(anchor, i);
  else if (e.ctrlKey || e.metaKey) toggle(i);
  else {
    selected.clear();
    selected.add(shown[i].path);
    anchor = i;
  }
  syncSelection();
});

els.tracks.addEventListener("keydown", (e) => {
  if (!e.target.matches("li.track")) return;
  const i = Number(e.target.dataset.i);
  if (e.key === "ArrowDown" || e.key === "ArrowUp") {
    e.preventDefault();
    cur = Math.max(0, Math.min(shown.length - 1, i + (e.key === "ArrowDown" ? 1 : -1)));
    if (e.shiftKey) selectRange(anchor, cur);
    syncSelection();
    els.tracks.querySelectorAll("li.track")[cur].focus();
  } else if (e.key === " ") {
    e.preventDefault();
    scope = "tracks";
    toggle(i);
    syncSelection();
  } else if (e.key === "Enter") {
    e.preventDefault();
    playFrom(shown, cur);
  }
});

els.tracks.addEventListener("dblclick", (e) => {
  if (e.target.closest("li.track")) playFrom(shown, cur);
});

// The bar keeps playing while you browse: the list you started from is the queue.
// CUE tracks play a slice of the album file: seek to the start, pause at the next track.
// Our own transport over a bare <audio>, so there is one volume control, and a CUE track's
// timeline runs from its own start (offset into the album file) to its own end.
let clip = { start: 0, end: null };
const clock = (s) => fmtTime(Math.max(0, s) * 1000) || "0:00";

let queue = [];
let at = -1;
// Only a playback error is cleared by the next track; other errors stay until they are read.
let playFailed = false;

function playFrom(list, i) {
  if (!list[i]) return;
  queue = [...list];
  at = i;
  play();
}

const clipOf = (t) => {
  const start = (t.start_ms ?? 0) / 1000;
  return { start, end: t.audio_path && t.duration_ms ? start + t.duration_ms / 1000 : null };
};

function play() {
  const t = queue[at];
  if (playFailed) clearError();
  playFailed = false;
  const src = new URL(convertFileSrc(t.audio_path ?? t.path), location.href).href;
  const last = clip;
  clip = clipOf(t);
  // The next CUE track starts where this one ends, so let the file run on without a gap.
  const runsOn = els.player.src === src && last.end != null && Math.abs(last.end - clip.start) < 0.1 && Math.abs(els.player.currentTime - clip.start) < 0.5;
  // Load even when it is the same file: seeking a finished one back and playing it can leave
  // WebKit stuck at 0:00. A CUE track further in waits for the metadata before it seeks.
  if (!runsOn) {
    els.player.src = src;
    const { start } = clip;
    if (start) els.player.addEventListener("loadedmetadata", () => clip.start === start && (els.player.currentTime = start), { once: true });
  }
  els.now.textContent = [t.title || "Untitled", t.artist].filter(Boolean).join(" · ");
  els.playBtn.disabled = els.seek.disabled = els.prevBtn.disabled = false;
  els.nextBtn.disabled = at >= queue.length - 1;
  markPlaying();
  // Shows in Control Center and makes the media keys skip tracks.
  if (navigator.mediaSession) {
    navigator.mediaSession.metadata = new MediaMetadata({ title: t.title ?? "", artist: t.artist ?? "", album: t.album ?? "" });
  }
  els.player.play().catch((err) => {
    // Skipping on before a track has loaded is not an error.
    if (err.name === "AbortError") return;
    playFailed = true;
    showError(err.name === "NotSupportedError" ? `Crate can't play this ${format(t)} file.` : `play: ${err}`);
  });
}

function skip(by) {
  if (!queue.length) return;
  // Back restarts a track that is already under way, like other players do.
  if (by < 0 && (at === 0 || els.player.currentTime - clip.start > 3)) els.player.currentTime = clip.start;
  else if (queue[at + by]) {
    at += by;
    play();
  }
}

// A track finished: go on, or stop at its start when it was the last one.
function trackEnd() {
  if (queue[at + 1]) return skip(1);
  els.player.pause();
  els.player.currentTime = clip.start;
}

function markPlaying() {
  const path = queue[at]?.path;
  els.tracks.querySelectorAll("li.track").forEach((li, i) => li.classList.toggle("playing", shown[i].path === path));
  els.plEntries.querySelectorAll("tr[data-i]").forEach((tr) => tr.classList.toggle("playing", plEntries[Number(tr.dataset.i)].path === path));
}

els.prevBtn.addEventListener("click", () => skip(-1));
els.nextBtn.addEventListener("click", () => skip(1));
navigator.mediaSession?.setActionHandler("previoustrack", () => skip(-1));
navigator.mediaSession?.setActionHandler("nexttrack", () => skip(1));

function showPos() {
  const end = clip.end ?? els.player.duration;
  const len = Number.isFinite(end) ? end - clip.start : 0;
  const now = els.player.currentTime - clip.start;
  els.seek.max = String(Math.max(len, 0.1));
  if (!els.seek.matches(":active")) els.seek.value = String(Math.max(0, now));
  els.pos.textContent = clock(now);
  els.dur.textContent = clock(len);
}

els.player.addEventListener("timeupdate", () => {
  if (clip.end != null && els.player.currentTime >= clip.end && !els.player.paused) trackEnd();
  showPos();
});
// `ended` is false when timeupdate has already moved on from a CUE track at the end of its file.
els.player.addEventListener("ended", () => els.player.ended && trackEnd());
els.player.addEventListener("loadedmetadata", showPos);
for (const ev of ["play", "pause"]) {
  els.player.addEventListener(ev, () => {
    const on = !els.player.paused;
    els.playBtn.setAttribute("aria-label", on ? "Pause" : "Play");
    $("#play-shape").setAttribute("d", on ? "M7 5h3.5v14H7zM13.5 5H17v14h-3.5z" : "M8 5v14l11-7z");
  });
}
els.playBtn.addEventListener("click", () => {
  if (els.player.paused) els.player.play().catch((err) => showError(`play: ${err}`));
  else els.player.pause();
});
els.seek.addEventListener("input", () => {
  els.player.currentTime = clip.start + Number(els.seek.value);
});
// Space plays and pauses, except while typing.
document.addEventListener("keydown", (e) => {
  if (e.key !== " " || e.target.closest("input, textarea, select, button, [role=option], tr[data-i]")) return;
  if (els.playBtn.disabled) return;
  e.preventDefault();
  els.playBtn.click();
});

async function loadArtists() {
  const id = ++seq.artists;
  const list = await call("list_artists");
  if (!list || id !== seq.artists) return;
  renderArtists(list);
  return list;
}

async function selectArtist(name) {
  leaveSide();
  artist = name;
  album = null;
  picked.artists = new Set([name]);
  picked.albums.clear();
  clearError();
  markRows();
  resetTracks();
  const id = ++seq.albums;
  seq.tracks++;
  const list = await call("list_albums", { artist: name });
  if (!list || id !== seq.albums) return;
  renderAlbums(list);
  if (list.length === 1 && !searching) selectAlbum(list[0].album);
}

async function selectAlbum(name) {
  leaveSide();
  album = name;
  picked.albums = new Set([albumKey(artist, name)]);
  clearError();
  markRows();
  if (!searching) await loadAlbum();
}

async function loadAlbum() {
  const id = ++seq.tracks;
  const list = await call("list_tracks", { artist, album });
  if (!list || id !== seq.tracks || searching) return;
  renderTracks(list, false);
}

// Search fills all three panes; picking an artist or album leaves search and opens it.
const heads = { artists: $("#artists-h"), albums: $("#albums-h") };

async function runSearch(q) {
  const id = ++seq.tracks;
  seq.albums++;
  setAlbumGrid(false);
  const hits = await call("search_all", { query: q });
  if (!hits || id !== seq.tracks || !searching) return;
  heads.artists.textContent = `Artists (${hits.artists.length})`;
  heads.albums.textContent = `Albums (${hits.albums.length})`;
  els.tracksHead.textContent = `Tracks (${hits.tracks.length})`;
  if (!hits.artists.length) empty(els.artists, "No matches");
  else
    els.artists.replaceChildren(
      ...hits.artists.map((a) =>
        pickRow("artists", a.name, () => openHit(a.name), el("span", "grow", a.name), el("span", "meta", String(a.track_count))),
      ),
    );
  renderAlbumHits(hits.albums, "No matches", (a) => openHit(a.artist, a.album));
  renderTracks(hits.tracks, true);
}

function renderAlbumHits(list, none, onOpen) {
  if (!list.length) return empty(els.albums, none);
  els.albums.replaceChildren(
    ...list.map((a) => {
      const text = el("span", "grow");
      text.append(el("span", "name", a.album), el("span", "meta", [a.artist, a.year].filter(Boolean).join(" · ")));
      return pickRow("albums", albumKey(a.artist, a.album), () => onOpen(a), cover(a.cover_path), text);
    }),
  );
}

// Where browsing starts: artists (three panes), albums (all albums, then tracks) or all tracks.
let browse = "artists";

// Albums start as a grid of covers; an open album or a search shrinks it to a list beside the tracks.
let gridTop = 0;
function setAlbumGrid(on) {
  if (on === els.panes.hasAttribute("data-covers")) return;
  if (!on) gridTop = els.albums.scrollTop;
  els.panes.toggleAttribute("data-covers", on);
  if (on) els.albums.scrollTop = gridTop;
  else els.albums.querySelector("[aria-pressed=true]")?.scrollIntoView({ block: "nearest" });
}

function closeAlbum() {
  seq.tracks++;
  artist = album = null;
  picked.albums.clear();
  scope = "tracks";
  setAlbumGrid(true);
  markRows();
  resetTracks();
}
els.albumsBack.addEventListener("click", () => {
  if (searching) {
    els.query.value = "";
    searching = false;
    return setBrowse("albums");
  }
  closeAlbum();
  els.albums.querySelector("button")?.focus();
});
els.panes.addEventListener("keydown", (e) => {
  if (e.key !== "Escape" || els.panes.dataset.browse !== "albums" || album == null || searching) return;
  closeAlbum();
});

function applyBrowse(mode) {
  browse = mode;
  els.panes.dataset.browse = mode;
  for (const b of document.querySelectorAll("button[data-browse]")) {
    b.setAttribute("aria-pressed", String(b.dataset.browse === mode));
  }
  try {
    localStorage.setItem("browse", mode);
  } catch {}
}

async function setBrowse(mode) {
  applyBrowse(mode);
  if (searching) return;
  leaveSide();
  artist = album = null;
  picked.artists.clear();
  picked.albums.clear();
  scope = "tracks";
  markRows();
  resetTracks();
  await showBrowse();
}

// Fills the panes for the current mode, keeping the open album when there is one.
async function showBrowse() {
  if (browse === "artists") return restoreAlbumView();
  heads.artists.textContent = "Artists";
  heads.albums.textContent = "Albums";
  els.tracksHead.textContent = "Tracks";
  setAlbumGrid(browse === "albums" && album == null);
  if (browse === "tracks") {
    const id = ++seq.tracks;
    const list = await call("list_all_tracks");
    if (list && id === seq.tracks && !searching && browse === "tracks") renderTracks(list, true);
    return;
  }
  const id = ++seq.albums;
  const list = await call("list_all_albums");
  if (!list || id !== seq.albums || searching || browse !== "albums") return;
  renderAlbumHits(list, "No albums", (a) => {
    artist = a.artist;
    selectAlbum(a.album);
    setAlbumGrid(false);
  });
  markRows();
  if (album != null) await loadAlbum();
}

for (const b of document.querySelectorAll("button[data-browse]")) b.addEventListener("click", () => setBrowse(b.dataset.browse));
async function openHit(name, albumName) {
  els.query.value = "";
  searching = false;
  if (browse !== "artists") applyBrowse("artists");
  heads.artists.textContent = "Artists";
  heads.albums.textContent = "Albums";
  els.tracksHead.textContent = "Tracks";
  await loadArtists();
  await selectArtist(name);
  if (albumName != null && album !== albumName) selectAlbum(albumName);
}

async function restoreAlbumView() {
  heads.artists.textContent = "Artists";
  heads.albums.textContent = "Albums";
  els.tracksHead.textContent = "Tracks";
  await loadArtists();
  if (artist == null) {
    els.albums.replaceChildren();
    return resetTracks();
  }
  const albums = await call("list_albums", { artist });
  if (albums && !searching) renderAlbums(albums);
  markRows();
  if (album == null) return resetTracks();
  await loadAlbum();
}

let timer;
els.query.addEventListener("input", () => {
  clearTimeout(timer);
  timer = setTimeout(() => {
    const q = els.query.value.trim();
    clearError();
    searching = q !== "";
    if (searching) leaveSide();
    if (searching) runSearch(q);
    else showBrowse();
  }, 250);
});

listen("scan-progress", (e) => {
  const { done, total } = e.payload;
  els.progress.max = Math.max(total, 1);
  els.progress.value = done;
}).catch((err) => showError(`scan-progress: ${err}`));

const baseName = (p) => p.split(/[\\/]/).filter(Boolean).pop() || p;

function showRoot() {
  els.pick.textContent = root ? "Change" : "Choose folder";
  els.rescan.hidden = !root;
  els.sourceName.textContent = root ? baseName(root) : "None chosen";
  els.sourceName.title = root;
}

// Folder tree from the indexed paths: <details> per folder, a button to open it.
async function loadTree() {
  if (!root) return els.tree.replaceChildren(el("p", "meta", "No folder chosen"));
  const list = await call("list_folders");
  if (!list) return;
  const sep = root.includes("\\") ? "\\" : "/";
  const top = { path: root, kids: new Map(), count: 0 };
  for (const [dir, n] of list) {
    if (dir !== root && !dir.startsWith(root + sep)) continue;
    let node = top;
    node.count += n;
    const parts = dir.slice(root.length).split(sep).filter(Boolean);
    for (const part of parts) {
      if (!node.kids.has(part)) node.kids.set(part, { path: node.path + sep + part, kids: new Map(), count: 0 });
      node = node.kids.get(part);
      node.count += n;
    }
  }
  const open = new Set([...els.tree.querySelectorAll("details[open]")].map((d) => d.dataset.path));
  els.tree.replaceChildren(treeNode(baseName(root), top, open, true));
}

function treeNode(name, node, open, isRoot) {
  const btn = el("button", "tree-pick", name);
  btn.type = "button";
  btn.title = `${node.path} (${node.count} tracks)`;
  const it = { key: `folder:${node.path}`, cmd: "list_folder_tracks", args: { dir: node.path }, title: baseName(node.path) };
  btn.dataset.side = it.key;
  btn.setAttribute("aria-pressed", String(side?.key === it.key));
  btn.addEventListener("click", () => openSide(it));
  if (!node.kids.size) {
    const leaf = el("div", "tree-leaf");
    leaf.append(btn);
    return leaf;
  }
  const d = document.createElement("details");
  d.dataset.path = node.path;
  d.open = isRoot || open.has(node.path);
  const sum = document.createElement("summary");
  sum.append(btn);
  const kids = [...node.kids].sort(([a], [b]) => a.localeCompare(b, undefined, { numeric: true }));
  d.append(sum, ...kids.map(([n, k]) => treeNode(n, k, open, false)));
  return d;
}

const markSide = () => {
  for (const b of els.sideTrees.querySelectorAll("button[data-side]")) b.setAttribute("aria-pressed", String(b.dataset.side === side?.key));
};

async function openSide(it) {
  side = it;
  location.hash = "#library";
  els.query.value = "";
  searching = false;
  markSide();
  els.tracksHead.textContent = it.title;
  // It is its own list, so the artist and album panes step aside.
  els.panes.dataset.browse = "tracks";
  for (const b of document.querySelectorAll("button[data-browse]")) b.setAttribute("aria-pressed", "false");
  const id = ++seq.tracks;
  const list = await call(it.cmd, it.args);
  if (!list || id !== seq.tracks || side !== it) return;
  scope = "tracks";
  // Track 2 before track 10. Duplicates keep their order, twins side by side.
  if (it.key !== "issue:duplicate") list.sort(byPath);
  renderTracks(list, true);
}

function leaveSide() {
  if (side == null) return;
  side = null;
  markSide();
  applyBrowse(browse);
}

// Names match ISSUES in browse.rs. The section hides when there is nothing to fix.
const ISSUES = {
  artist: "No artist",
  album: "No album",
  track_no: "No track number",
  year: "No year",
  genre: "No genre",
  cover: "No cover",
  duplicate: "Duplicates",
};

async function loadIssues() {
  const list = await call("list_issues");
  if (!list) return;
  els.fixSide.hidden = !list.length;
  els.issues.replaceChildren(
    ...list.map(([issue, n]) => {
      const it = { key: `issue:${issue}`, cmd: "list_issue_tracks", args: { issue }, title: ISSUES[issue], none: "All fixed." };
      const btn = el("button", "tree-pick counted");
      btn.type = "button";
      btn.append(el("span", "", ISSUES[issue]), el("span", "meta", String(n)));
      btn.dataset.side = it.key;
      btn.addEventListener("click", () => openSide(it));
      const leaf = el("div", "tree-leaf");
      leaf.append(btn);
      return leaf;
    }),
  );
  markSide();
}

async function scan() {
  els.pick.disabled = els.rescan.disabled = true;
  say("Scanning…");
  els.progress.value = 0;
  els.progress.hidden = false;
  try {
    const stats = await call("scan_library");
    if (stats) {
      say(`${stats.total} tracks (${stats.added} new, ${stats.updated} updated, ${stats.removed} removed)`);
      await refresh();
    } else {
      say("");
    }
  } finally {
    els.progress.hidden = true;
    els.pick.disabled = els.rescan.disabled = false;
  }
}

async function chooseFolder() {
  if (els.pick.disabled) return;
  clearError();
  const dir = await call("pick_root");
  if (dir) {
    root = dir;
    side = null;
    applyBrowse(browse);
    showRoot();
    location.hash = "#library";
    await scan();
  }
}

els.pick.addEventListener("click", chooseFolder);
els.rescan.addEventListener("click", scan);
// Re-run the current view so edits and renames show up.
async function refresh() {
  const done = [loadArtists(), loadTree(), loadIssues()];
  if (side) done.push(openSide(side));
  else if (searching) done.push(runSearch(els.query.value.trim()));
  else if (browse !== "artists") done.push(showBrowse());
  else if (artist != null) {
    const id = ++seq.albums;
    const list = await call("list_albums", { artist });
    if (list && id === seq.albums) renderAlbums(list);
    if (album != null) done.push(restoreAlbumView());
  }
  await Promise.all(done);
}

// After files changed: reload the lists, and the tag panel unless it holds unsaved edits.
async function afterWrite() {
  await refresh();
  if (!dirty.size && !coverChange) await loadPanel(true);
}

for (const b of document.querySelectorAll("[data-close]")) {
  b.addEventListener("click", () => b.closest("dialog").close());
}

// Tag panel: always shows the selected tracks. Field names match the track objects and TagEdits.
const FIELDS = ["title", "artist", "album_artist", "album", "year", "track_no", "disc_no", "genre"];
// Keys match EXTRA in tagedit.rs.
const EXTRA = {
  composer: "Composer",
  lyricist: "Lyricist",
  conductor: "Conductor",
  remixer: "Remixer",
  label: "Label",
  isrc: "ISRC",
  copyright: "Copyright",
  comment: "Comment",
  lyrics: "Lyrics",
};
const dirty = new Set();
let editPaths = [];
// Pending cover change until Save: { path } sets one, { remove: true } removes it.
let coverChange = null;
let editTracks = [];
let coverWhole = true;
try {
  coverWhole = localStorage.getItem("coverWhole") !== "0";
} catch {}
let panelSeq = 0;
let asking = false;

// Order doesn't count: sorting the list must not look like a new selection.
const samePaths = (a, b) => a.length === b.length && new Set([...a, ...b]).size === a.length;

// Shared value, or "Mixed" when tracks differ. Only touched fields are ever written.
function fill(input, values) {
  const set = new Set(values);
  const mixed = set.size > 1;
  input.value = mixed ? "" : [...set][0];
  input.dataset.orig = input.value;
  input.placeholder = mixed ? "Mixed" : "";
  input.toggleAttribute("data-mixed", mixed);
  delete input.dataset.dirty;
}

// Each field row: a tick box, then the label with its input. Ticked rows share menu actions.
// Field row: name line (tick box, name, remove) above the input. Ticked rows share menu actions.
function fieldRow(label) {
  const input = label.querySelector("[name]");
  const name = label.firstChild.textContent.trim();
  const row = el("div", label.classList.contains("wide") ? "field wide" : "field");
  const head = el("div", "field-head");
  const tick = document.createElement("input");
  tick.type = "checkbox";
  tick.className = "tick";
  tick.setAttribute("aria-label", `Select ${name}`);
  const title = el("label", "field-name", name);
  input.id ||= `f-${input.name}`;
  title.htmlFor = input.id;
  const x = el("button", "icon-btn field-x", "×");
  x.type = "button";
  x.title = input.name in EXTRA ? `Remove ${name}` : `Clear ${name}`;
  x.setAttribute("aria-label", x.title);
  x.addEventListener("click", () => (input.name in EXTRA ? removeField(row) : clearField(row)));
  head.append(tick, title, x);
  if (label.parentNode) label.replaceWith(row);
  row.append(head, input);
  return row;
}


function extraRow(name, values) {
  const label = el("label", name === "lyrics" ? "wide" : "", EXTRA[name]);
  const input = document.createElement(name === "lyrics" ? "textarea" : "input");
  if (name === "lyrics") input.rows = 8;
  else input.type = "text";
  input.name = name;
  input.autocomplete = "off";
  fill(input, values);
  label.append(input);
  return fieldRow(label);
}

// EXTRA is declared after the built-in rows run, so wrap them here.
for (const l of [...els.editForm.querySelectorAll(".fields > label")]) fieldRow(l);

const extraInput = (name) => els.extraFields.querySelector(`[name="${name}"]`);
const addable = () => Object.keys(EXTRA).filter((n) => !extraInput(n) || extraInput(n).closest(".field").hidden);

function fillAddField() {
  els.addField.disabled = !addable().length;
}

// Native menus (Tauri): cut/copy/paste work in them, and they look like the rest of macOS.
const { Menu } = window.__TAURI__.menu;
async function popMenu(items) {
  try {
    const menu = await Menu.new({ items });
    await menu.popup();
  } catch (err) {
    showError(`menu: ${err}`);
  }
}

function markField(input) {
  dirty.add(input.name);
  input.dataset.dirty = "";
  setDirty(true);
}

function clearField(row) {
  const input = row.querySelector("[name]");
  input.value = "";
  input.placeholder = "";
  markField(input);
}

function revertField(row) {
  const input = row.querySelector("[name]");
  input.value = input.dataset.orig ?? "";
  input.placeholder = input.hasAttribute("data-mixed") ? "Mixed" : "";
  dirty.delete(input.name);
  delete input.dataset.dirty;
  if (row.parentElement === els.extraFields && input.dataset.orig === "" && !input.hasAttribute("data-mixed")) row.hidden = true;
  setDirty(dirty.size > 0 || Boolean(coverChange));
  fillAddField();
}

// Removing an extra field clears that tag on Save; the row hides until added again.
function removeField(row) {
  clearField(row);
  row.hidden = true;
  fillAddField();
}

function fieldMenu(row) {
  const ticked = [...els.editForm.querySelectorAll(".tick:checked")].map((t) => t.closest(".field"));
  const targets = ticked.includes(row) ? ticked : [row];
  const n = targets.length;
  const many = (one, more) => (n > 1 ? `${more} ${n} fields` : one);
  const extra = targets.every((r) => r.parentElement === els.extraFields);
  const ticks = [...els.editForm.querySelectorAll(".field:not([hidden]) .tick")];
  popMenu([
    { text: many("Clear", "Clear"), action: () => targets.forEach(clearField) },
    { text: many("Revert", "Revert"), enabled: targets.some((r) => r.querySelector("[data-dirty]")), action: () => targets.forEach(revertField) },
    ...(extra ? [{ text: many("Remove field", "Remove"), action: () => targets.forEach(removeField) }] : []),
    { item: "Separator" },
    { text: "Select all fields", action: () => ticks.forEach((t) => (t.checked = true)) },
    { text: "Clear selection", enabled: ticked.length > 0, action: () => ticks.forEach((t) => (t.checked = false)) },
    { item: "Separator" },
    { item: "Cut" },
    { item: "Copy" },
    { item: "Paste" },
  ]);
}

els.editForm.addEventListener("contextmenu", (e) => {
  const row = e.target.closest(".field");
  if (!row) return;
  e.preventDefault();
  fieldMenu(row);
});
// Double-click on the field's name (not inside the text box, where it selects a word).
els.editForm.addEventListener("dblclick", (e) => {
  const row = e.target.closest(".field");
  if (row && !e.target.closest("input, textarea")) fieldMenu(row);
});

function setDirty(on) {
  els.editSave.disabled = els.editRevert.disabled = !on;
}

async function loadPanel(force = false) {
  const current = () => shown.filter((t) => selected.has(t.path)).map((t) => t.path);
  if (!force && samePaths(current(), editPaths)) return;
  if (!force && (dirty.size || coverChange)) {
    if (asking) return;
    asking = true;
    const drop = await window.__TAURI__.dialog.ask("Discard unsaved tag changes?", { kind: "warning" });
    asking = false;
    if (!drop) {
      // Go back to the edited tracks, or keep the panel on them when the list no longer has them.
      if (editPaths.every((p) => shown.some((t) => t.path === p))) {
        selected.clear();
        for (const p of editPaths) selected.add(p);
        return syncSelection();
      }
      els.editCount.textContent = `${plural(editPaths.length, "track")}, not in this list`;
      return;
    }
  }
  const sel = shown.filter((t) => selected.has(t.path));
  const paths = sel.map((t) => t.path);
  const id = ++panelSeq;
  editPaths = paths;
  editTracks = sel;
  coverChange = null;
  dirty.clear();
  setDirty(false);
  clearError(els.editError);
  els.tagsHint.hidden = sel.length > 0;
  els.editForm.hidden = sel.length === 0;
  els.tagBar.hidden = els.editForm.hidden;
  const one = sel.length === 1 ? sel[0].path : "";
  els.infoBox.hidden = true;
  if (!sel.length) return;
  els.editCount.textContent = `${sel.length} ${sel.length === 1 ? "track" : "tracks"}`;
  els.coverName.textContent = "";
  for (const f of FIELDS) fill(els.editForm.elements[f], sel.map((t) => String(t[f] ?? "")));
  showCurrentCover();
  els.extraFields.replaceChildren();
  const [extras, info] = await Promise.all([
    call("read_tags", { paths }, els.editError),
    one ? call("file_info", { path: one }, els.editError) : null,
  ]);
  if (id !== panelSeq) return;
  if (info) renderInfo(one, info);
  if (!extras) return fillAddField();
  const rows = Object.keys(EXTRA)
    .filter((n) => extras.some((x) => x[n] != null))
    .map((n) => extraRow(n, extras.map((x) => x[n] ?? "")));
  els.extraFields.replaceChildren(...rows);
  fillAddField();
}

const when = (s) => (s == null ? "" : new Date(s * 1000).toLocaleString());

function renderInfo(path, i) {
  const rows = [
    ["File", path.split(/[\\/]/).pop()],
    ["Format", i.format],
    ["Tag", i.tag],
    ["Bitrate", i.bitrate && `${i.bitrate} kbps`],
    ["Sample rate", i.sample_rate && `${i.sample_rate / 1000} kHz`],
    ["Bit depth", i.bit_depth && `${i.bit_depth}-bit`],
    ["Channels", i.channels],
    ["Size", `${(i.size / 1048576).toFixed(1)} MB`],
    ["Modified", when(i.modified)],
    ["Folder modified", when(i.folder_modified)],
  ].filter(([, v]) => v);
  els.fileInfo.replaceChildren(
    ...rows.map(([k, v]) => {
      const d = el("div");
      d.append(el("dt", "", k), el("dd", "", String(v)));
      return d;
    }),
  );
  els.infoBox.hidden = false;
}

function addField(name) {
  let input = extraInput(name);
  if (input) input.closest(".field").hidden = false;
  else {
    els.extraFields.append(extraRow(name, [""]));
    input = extraInput(name);
  }
  fillAddField();
  input.focus();
}

els.addField.addEventListener("click", () => popMenu(addable().map((n) => ({ text: EXTRA[n], action: () => addField(n) }))));

// A flag per field, not a string compare: typing then clearing a Mixed field means "clear it".
els.editForm.addEventListener("input", (e) => {
  const name = e.target.name;
  if (!FIELDS.includes(name) && !(name in EXTRA)) return;
  dirty.add(name);
  e.target.dataset.dirty = "";
  setDirty(true);
});

els.editRevert.addEventListener("click", () => loadPanel(true));

const COVER_EXT = ["jpg", "jpeg", "png", "gif", "bmp", "tif", "tiff"];

// Shows the new image in the cover box right away; it is written on Save.
function stageCover(file) {
  coverChange = { path: file };
  els.coverName.textContent = `New: ${file.split(/[\\/]/).pop()}`;
  const img = document.createElement("img");
  img.alt = "";
  img.src = convertFileSrc(file);
  els.tagCover.replaceChildren(img);
  setDirty(true);
  coverButtons();
}

function showCurrentCover() {
  const covers = new Set(editTracks.map((t) => t.cover_path ?? ""));
  els.tagCover.replaceChildren(...cover(covers.size === 1 ? [...covers][0] : null).childNodes);
  coverButtons();
}

function coverButtons() {
  const has = editTracks.some((t) => t.has_cover || t.cover_path);
  els.coverRemove.disabled = coverChange?.remove || (!has && !coverChange?.path);
  els.coverUndo.hidden = !coverChange;
  els.coverPick.setAttribute("aria-label", has ? "Change cover image" : "Choose cover image");
  els.coverPick.title = has ? "Change image" : "Choose image";
}

els.coverPick.addEventListener("click", pickCover);
els.coverRemove.addEventListener("click", () => {
  coverChange = { remove: true };
  els.tagCover.replaceChildren();
  els.coverName.textContent = "Cover will be removed";
  setDirty(true);
  coverButtons();
});
els.coverUndo.addEventListener("click", () => {
  coverChange = null;
  showCurrentCover();
  els.coverName.textContent = "";
  setDirty(dirty.size > 0);
  coverButtons();
});
els.coverAlbum.checked = coverWhole;
els.coverAlbum.addEventListener("change", () => {
  coverWhole = els.coverAlbum.checked;
  try {
    localStorage.setItem("coverWhole", coverWhole ? "1" : "0");
  } catch {}
});

async function pickCover() {
  clearError(els.editError);
  try {
    const file = await window.__TAURI__.dialog.open({
      multiple: false,
      directory: false,
      filters: [{ name: "Images", extensions: COVER_EXT }],
    });
    if (file) stageCover(file);
  } catch (err) {
    showError(`open: ${err}`, els.editError);
  }
}

// Files dropped from Finder arrive as Tauri window events with real paths, not HTML drop events.
function overCover(pos) {
  if (els.editForm.hidden) return false;
  const r = els.tagCover.closest(".art-box").getBoundingClientRect();
  const x = pos.x / devicePixelRatio;
  const y = pos.y / devicePixelRatio;
  return x >= r.left && x <= r.right && y >= r.top && y <= r.bottom;
}
const dropZone = () => els.tagCover.closest(".art-box");
listen("tauri://drag-over", (e) => dropZone().classList.toggle("drop", overCover(e.payload.position)));
listen("tauri://drag-leave", () => dropZone().classList.remove("drop"));
listen("tauri://drag-drop", (e) => {
  dropZone().classList.remove("drop");
  if (!overCover(e.payload.position)) return;
  const file = (e.payload.paths ?? []).find((p) => COVER_EXT.includes(p.split(".").pop().toLowerCase()));
  clearError(els.editError);
  if (file) stageCover(file);
  else showError("Drop a JPG, PNG, GIF, BMP or TIFF image.", els.editError);
});

els.editForm.addEventListener("submit", async (e) => {
  e.preventDefault();
  const edits = { extra: {} };
  for (const f of dirty) {
    if (f in EXTRA) edits.extra[f] = els.editForm.elements[f].value;
    else edits[f] = els.editForm.elements[f].value;
  }
  if (!dirty.size && !coverChange) return;
  els.editSave.disabled = true;
  clearError(els.editError);
  let ok = true;
  if (dirty.size) {
    ok = (await saveTags(editPaths.map((path) => ({ path, edits })), els.editError))?.length === 0;
  }
  if (ok && coverChange) {
    const n = await call("set_cover", { paths: editPaths, imagePath: coverChange.path ?? null, wholeAlbum: coverWhole }, els.editError);
    ok = n !== undefined;
    if (ok) say(`Cover ${coverChange.path ? "set on" : "removed from"} ${plural(n, "track")}.`, dirty.size > 0);
  }
  if (!ok) return (els.editSave.disabled = false);
  dirty.clear();
  coverChange = null;
  await refresh();
  await loadPanel(true);
});

// Table view: one row per track, one cell per tag. Edits stay in gridEdits until Save.
const LABELS = { title: "Title", artist: "Artist", album_artist: "Album artist", album: "Album", year: "Year", track_no: "Track", disc_no: "Disc", genre: "Genre" };
const NUMS = new Set(["year", "track_no", "disc_no"]);
const gridEdits = new Map();
let gridOn = false;

function gridCount() {
  const n = gridEdits.size;
  els.gridSave.disabled = els.gridRevert.disabled = n === 0;
  els.gridSave.textContent = n ? `Save ${n} ${n === 1 ? "track" : "tracks"}` : "Save";
}

function renderGrid() {
  els.gridRows.replaceChildren(
    ...shown.map((t) => {
      const tr = document.createElement("tr");
      for (const f of FIELDS) {
        const input = document.createElement("input");
        input.type = "text";
        input.name = f;
        input.autocomplete = "off";
        input.dataset.path = t.path;
        if (NUMS.has(f)) {
          input.inputMode = "numeric";
          input.className = "num";
        }
        input.setAttribute("aria-label", `${LABELS[f]}, ${t.title || "Untitled"}`);
        const edited = gridEdits.get(t.path)?.[f];
        input.value = edited ?? String(t[f] ?? "");
        if (edited != null) input.dataset.dirty = "";
        const td = document.createElement("td");
        td.append(input);
        tr.append(td);
      }
      return tr;
    }),
  );
  gridCount();
}

els.gridRows.addEventListener("input", (e) => {
  const { path } = e.target.dataset;
  const edits = gridEdits.get(path) ?? {};
  edits[e.target.name] = e.target.value;
  gridEdits.set(path, edits);
  e.target.dataset.dirty = "";
  gridCount();
});

els.gridToggle.addEventListener("click", () => {
  gridOn = !gridOn;
  els.gridToggle.setAttribute("aria-pressed", String(gridOn));
  els.gridToggle.textContent = gridOn ? "Table ✓" : "Table";
  els.panes.classList.toggle("wide", gridOn);
  els.tracks.hidden = els.cols.hidden = gridOn;
  els.grid.hidden = els.gridActions.hidden = !gridOn;
  if (gridOn) renderGrid();
});

els.gridRevert.addEventListener("click", () => {
  gridEdits.clear();
  renderGrid();
});

// A failed track keeps its edits so nothing typed is lost.
els.gridSave.addEventListener("click", async () => {
  els.gridSave.disabled = true;
  clearError();
  const items = [...gridEdits].map(([path, edits]) => ({ path, edits: { ...edits } }));
  const failed = await saveTags(items);
  if (!failed) return gridCount();
  const keep = new Set(failed.map((f) => f.path));
  for (const { path, edits } of items) {
    const open = gridEdits.get(path);
    if (keep.has(path) || !open) continue;
    // Anything typed while saving is still open.
    for (const f in edits) if (open[f] === edits[f]) delete open[f];
    if (!Object.keys(open).length) gridEdits.delete(path);
  }
  await refresh();
  gridCount();
});

// Add picked artists, albums or tracks to a playlist.
let sendPaths = [];

async function scopePaths() {
  if (scope === "tracks") return shown.filter((t) => selected.has(t.path)).map((t) => t.path);
  let albums = [...picked.albums].map((k) => JSON.parse(k));
  if (scope === "artists") {
    const lists = await Promise.all([...picked.artists].map((ar) => call("list_albums", { artist: ar })));
    if (lists.some((l) => !l)) return null;
    albums = [...picked.artists].flatMap((ar, k) => lists[k].map((a) => [ar, a.album]));
  }
  const lists = await Promise.all(albums.map(([ar, al]) => call("list_tracks", { artist: ar, album: al })));
  if (lists.some((l) => !l)) return null;
  return lists.flat().map((t) => t.path);
}

function openSend(paths, names, preferNew = false) {
  sendPaths = paths;
  clearError(els.sendError);
  els.sendCount.textContent = plural(paths.length, "track");
  const fresh = el("option", "", "New playlist…");
  fresh.value = "";
  els.sendTo.replaceChildren(...names.map((n) => el("option", "", n)), fresh);
  if (preferNew) els.sendTo.value = "";
  els.sendNew.value = "";
  els.sendNewRow.hidden = els.sendTo.value !== "";
  els.sendDlg.showModal();
  if (!els.sendNewRow.hidden) els.sendNew.focus();
}

els.sendOpen.addEventListener("click", async () => {
  clearError();
  const [paths, names] = await Promise.all([scopePaths(), call("list_playlists")]);
  if (paths && names) openSend(paths, names);
});

els.sendTo.addEventListener("change", () => {
  els.sendNewRow.hidden = els.sendTo.value !== "";
  if (!els.sendNewRow.hidden) els.sendNew.focus();
});

// Appends to a saved playlist (or creates it), skipping songs already in it.
async function addToPlaylist(name, paths, isNew = false, out = els.error) {
  const entries = isNew ? [] : await call("read_playlist", { name }, out);
  if (!entries) return false;
  const have = new Set(entries.map((x) => x.path));
  const add = paths.filter((p) => !have.has(p) && have.add(p));
  const ok = (await call("save_playlist", { name, paths: [...entries.map((x) => x.path), ...add] }, out)) !== undefined;
  if (!ok) return false;
  const msg = add.length ? `Added ${plural(add.length, "track")} to ${name}` : `Already in ${name}`;
  say(msg);
  els.plStatus.textContent = msg;
  if (plName === name && !plDirty) {
    plName = null;
    plSelect(name);
  }
  plLoadList();
  return true;
}

els.sendForm.addEventListener("submit", async (e) => {
  e.preventDefault();
  clearError(els.sendError);
  const existing = [...els.sendTo.options].map((o) => o.value).filter(Boolean);
  let name = els.sendTo.value;
  const isNew = !name;
  if (isNew) {
    name = els.sendNew.value.trim();
    if (!name) return showError("Give the playlist a name.", els.sendError);
    if (existing.includes(name)) return showError(`"${name}" already exists. Pick it from the list.`, els.sendError);
  }
  els.sendOk.disabled = true;
  const ok = await addToPlaylist(name, sendPaths, isNew, els.sendError);
  els.sendOk.disabled = false;
  if (ok) els.sendDlg.close();
});

// Ways to fix the tags of whatever is picked. Shared by the bar and the right-click menus.
const tagActions = () => [
  { text: "Match album online…", enabled: scope === "tracks" || (scope === "albums" && picked.albums.size === 1), action: openMatch },
  { text: "Tags from file names…", action: openFill },
  { text: "Number tracks in this order", enabled: scope === "tracks" && selected.size > 1, action: numberTracks },
  { item: "Separator" },
  { text: "Rename files from tags…", action: openRename },
];
const editTags = () => {
  setPanel(true);
  els.editForm.elements.title.focus();
};
els.fixOpen.addEventListener("click", () => popMenu(tagActions()));

async function numberTracks() {
  const paths = await scopePaths();
  clearError();
  if (paths && (await saveTags(paths.map((path, i) => ({ path, edits: { track_no: String(i + 1) } }))))) await afterWrite();
}

// Play what is picked. One track plays on through the list it sits in.
async function playPicked() {
  if (scope === "tracks" && selected.size === 1) return playFrom(shown, shown.findIndex((t) => selected.has(t.path)));
  const paths = await scopePaths();
  const tracks = paths && (await call("lookup_tracks", { paths }));
  if (tracks) playFrom(tracks.filter(Boolean), 0);
}
els.barPlay.addEventListener("click", playPicked);

async function playlistSubmenu(paths, exclude = null) {
  const names = ((await call("list_playlists")) ?? []).filter((n) => n !== exclude);
  return {
    text: exclude == null ? "Add to playlist" : "Add to another playlist",
    items: [
      ...names.map((n) => ({ text: n, action: () => addToPlaylist(n, paths) })),
      ...(names.length ? [{ item: "Separator" }] : []),
      { text: "New playlist…", action: () => openSend(paths, names, true) },
    ],
  };
}

// Right-click menus. A right-click outside the selection selects just that row first.
// Right-click on a row outside the selection picks that row; anywhere else in the list
// (or on a selected row) acts on the whole selection.
async function trackMenu(e) {
  const li = e.target.closest("li.track");
  if (!li && !selected.size) return;
  e.preventDefault();
  if (li) {
    const i = Number(li.dataset.i);
    if (!selected.has(shown[i].path)) {
      selected.clear();
      selected.add(shown[i].path);
      anchor = i;
    }
    cur = i;
  }
  scope = "tracks";
  syncSelection();
  const paths = shown.filter((t) => selected.has(t.path)).map((t) => t.path);
  const n = paths.length;
  popMenu([
    { text: n > 1 ? `Play ${n} tracks` : "Play", action: playPicked },
    await playlistSubmenu(paths),
    { item: "Separator" },
    { text: n > 1 ? `Edit tags of ${n} tracks` : "Edit tags", action: editTags },
    ...tagActions(),
  ]);
}
els.tracks.addEventListener("contextmenu", trackMenu);
// Double-click on empty space below the rows opens the same menu for the selection.
els.tracks.addEventListener("dblclick", (e) => {
  if (!e.target.closest("li.track") && selected.size) trackMenu(e);
});

for (const [list, kind] of [[els.artists, "artists"], [els.albums, "albums"]]) {
  list.addEventListener("contextmenu", async (e) => {
    const b = e.target.closest("button[data-name]");
    if (!b) return;
    e.preventDefault();
    scope = kind;
    if (!picked[kind].has(b.dataset.name)) picked[kind] = new Set([b.dataset.name]);
    markRows();
    const paths = await scopePaths();
    if (paths) popMenu([{ text: "Play", action: playPicked }, await playlistSubmenu(paths), { item: "Separator" }, ...tagActions()]);
  });
}

// Rename files. Nothing moves until Apply.
const DEFAULT_PATTERN = "%{albumartist}/%{year} - %{album}/%{track} %{title}";
let renamePaths = [];
let renameSeq = 0;
let renameTimer;

const rel = (p) => (root && p.startsWith(root) ? p.slice(root.length).replace(/^[\\/]+/, "") : p);

async function previewRename() {
  const id = ++renameSeq;
  clearError(els.renameError);
  const rows = await call(
    "preview_rename",
    { paths: renamePaths, pattern: els.renamePattern.value },
    els.renameError,
  );
  if (id !== renameSeq) return;
  if (!rows) {
    els.renameRows.replaceChildren();
    els.renameApply.disabled = true;
    return;
  }
  els.renameRows.replaceChildren(
    ...rows.map((r) => {
      const tr = el("tr", r.conflict ? "conflict" : "");
      tr.append(el("td", "", rel(r.from)), el("td", "", rel(r.to) + (r.conflict ? " (conflict, skipped)" : "")));
      return tr;
    }),
  );
  els.renameApply.disabled = rows.every((r) => r.from === r.to);
}

async function openRename() {
  renamePaths = (await scopePaths()) ?? [];
  if (!renamePaths.length) return;
  if (!els.renamePattern.value) els.renamePattern.value = DEFAULT_PATTERN;
  els.renameRows.replaceChildren();
  els.renameApply.disabled = true;
  els.renameDlg.showModal();
  previewRename();
}

els.renamePattern.addEventListener("input", () => {
  els.renameApply.disabled = true;
  clearTimeout(renameTimer);
  renameTimer = setTimeout(previewRename, 250);
});

// Enter in the pattern box must not apply the rename.
els.renamePattern.addEventListener("keydown", (e) => {
  if (e.key === "Enter") e.preventDefault();
});

els.renameForm.addEventListener("submit", async (e) => {
  e.preventDefault();
  clearTimeout(renameTimer);
  els.renameApply.disabled = true;
  const pattern = els.renamePattern.value;
  try {
    await invoke("apply_rename", { paths: renamePaths, pattern });
  } catch (err) {
    // Some files may have moved: reload, then preview the ones still at their old path.
    await refresh();
    const left = await call("lookup_tracks", { paths: renamePaths }, els.renameError);
    if (left) renamePaths = renamePaths.filter((_, i) => left[i]);
    await previewRename();
    return showError(`apply_rename: ${err}`, els.renameError);
  }
  await refresh();
  els.renameDlg.close();
});

// Tags from file names, for files that came without any. Most specific pattern first.
const NAME_PATTERNS = [
  ["Artist / Album / 01 - Title", "%{artist}/%{album}/%{track} - %{title}"],
  ["Artist / Album / 01. Title", "%{artist}/%{album}/%{track}. %{title}"],
  ["Artist / Album / 01 Title", "%{artist}/%{album}/%{track} %{title}"],
  ["01 - Artist - Title", "%{track} - %{artist} - %{title}"],
  ["01 - Title", "%{track} - %{title}"],
  ["01. Title", "%{track}. %{title}"],
  ["01 Title", "%{track} %{title}"],
  ["Artist - Title", "%{artist} - %{title}"],
  ["Artist / Album / Title", "%{artist}/%{album}/%{title}"],
];
els.fillPreset.replaceChildren(
  ...NAME_PATTERNS.map(([text, pattern]) => {
    const o = el("option", "", text);
    o.value = pattern;
    return o;
  }),
  Object.assign(el("option", "", "Something else"), { value: "" }),
);

const UNKNOWN = /^\s*(unknown( artist| album)?)?\s*$/i;
const stem = (p) => baseName(p).replace(/\.[^.]*$/, "");
// A title equal to the file name is the scanner's stand-in for a missing one.
const isEmptyTag = (t, f) => UNKNOWN.test(String(t[f] ?? "")) || (f === "title" && t.title === stem(t.path));

let fillTracks = [];
let fillItems = [];
let fillSeq = 0;
let fillTimer;

async function previewFill() {
  const id = ++fillSeq;
  clearError(els.fillError);
  els.fillApply.disabled = true;
  const pattern = els.fillPattern.value;
  els.fillPreset.value = NAME_PATTERNS.some(([, p]) => p === pattern) ? pattern : "";
  const found = await call("tags_from_names", { paths: fillTracks.map((t) => t.path), pattern }, els.fillError);
  if (id !== fillSeq) return;
  fillItems = [];
  els.fillRows.replaceChildren(
    ...(found ?? []).map(({ path, edits }, i) => {
      const t = fillTracks[i];
      const keep = FIELDS.filter((f) => edits?.[f] != null && (!els.fillEmpty.checked || isEmptyTag(t, f)) && edits[f] !== String(t[f] ?? ""));
      if (keep.length) fillItems.push({ path, edits: Object.fromEntries(keep.map((f) => [f, edits[f]])) });
      const tr = el("tr", keep.length ? "" : "same");
      const text = keep.map((f) => `${LABELS[f]}: ${edits[f]}`).join(" · ");
      tr.append(el("td", "", rel(path)), el("td", "", text || (edits ? "Nothing to fill" : "Name doesn't fit")));
      return tr;
    }),
  );
  els.fillApply.disabled = !fillItems.length;
  els.fillApply.textContent = fillItems.length ? `Save tags on ${plural(fillItems.length, "track")}` : "Save tags";
}

async function openFill() {
  const paths = await scopePaths();
  const tracks = paths && (await call("lookup_tracks", { paths }));
  fillTracks = (tracks ?? []).filter(Boolean);
  if (!fillTracks.length) return;
  // Start with the pattern that fits the most files.
  const fits = await Promise.all(
    NAME_PATTERNS.map(async ([, pattern]) => ((await call("tags_from_names", { paths, pattern })) ?? []).filter((x) => x.edits).length),
  );
  els.fillPattern.value = NAME_PATTERNS[fits.indexOf(Math.max(...fits))][1];
  els.fillEmpty.checked = true;
  els.fillRows.replaceChildren();
  els.fillDlg.showModal();
  previewFill();
}

els.fillPreset.addEventListener("change", () => {
  if (!els.fillPreset.value) return els.fillPattern.focus();
  els.fillPattern.value = els.fillPreset.value;
  previewFill();
});
els.fillEmpty.addEventListener("change", previewFill);
els.fillPattern.addEventListener("input", () => {
  els.fillApply.disabled = true;
  clearTimeout(fillTimer);
  fillTimer = setTimeout(previewFill, 250);
});
els.fillPattern.addEventListener("keydown", (e) => {
  if (e.key === "Enter") e.preventDefault();
});
els.fillForm.addEventListener("submit", async (e) => {
  e.preventDefault();
  els.fillApply.disabled = true;
  const failed = await saveTags(fillItems, els.fillError);
  if (!failed) return (els.fillApply.disabled = false);
  await afterWrite();
  if (!failed.length) els.fillDlg.close();
});

// Match an album to MusicBrainz. Nothing is written until Apply, and Apply waits for the diff.
let matchTracks = [];
let matchMbid = "";
let matchBusy = false;
let matchSeq = 0;
let matchRows = [];

const base = (p) => p.slice(Math.max(p.lastIndexOf("/"), p.lastIndexOf("\\")) + 1);

function setMatchBusy(on) {
  matchBusy = on;
  els.matchCancel.disabled = on;
  els.matchCover.disabled = els.matchSearch.disabled = on;
  for (const b of els.matchList.querySelectorAll("button")) b.disabled = on;
  els.matchApply.disabled = on || !matchRows.length;
}

function resetMatch() {
  matchSeq++;
  matchRows = [];
  matchMbid = "";
  els.matchList.replaceChildren();
  els.matchDiff.replaceChildren();
  els.matchDiff.hidden = els.matchCoverRow.hidden = els.matchNote.hidden = true;
  els.matchNote.textContent = "";
  els.matchStatus.textContent = "";
  els.matchCover.checked = true;
  clearError(els.matchError);
  setMatchBusy(false);
}

// The picked tracks. When they all belong to one known album, the whole album is matched, since
// a release only fits a complete set.
async function openMatch() {
  if (matchBusy) return;
  const paths = await scopePaths();
  const found = paths && (await call("lookup_tracks", { paths }));
  if (!found?.length) return;
  matchTracks = found.filter(Boolean);
  const same = (get) => {
    const all = new Set(matchTracks.map(get));
    const v = all.size === 1 ? ([...all][0] ?? "") : "";
    return UNKNOWN.test(v) ? "" : v;
  };
  const by = same((t) => t.album_artist || t.artist);
  const name = same((t) => t.album);
  if (by && name) matchTracks = (await call("list_tracks", { artist: by, album: name })) ?? matchTracks;
  // Without track numbers the backend pairs by position, so use file order, not the list's sorting.
  if (matchTracks.some((t) => t.track_no == null)) matchTracks.sort(byPath);
  resetMatch();
  els.matchArtist.value = by;
  els.matchAlbum.value = name;
  els.matchDlg.showModal();
  if (name) return searchMatch();
  els.matchStatus.textContent = `Type the album these ${plural(matchTracks.length, "track")} belong to, then search.`;
  (by ? els.matchAlbum : els.matchArtist).focus();
}

els.matchForm.addEventListener("submit", (e) => {
  e.preventDefault();
  if (!matchBusy) searchMatch();
});

async function searchMatch() {
  resetMatch();
  const id = matchSeq;
  setMatchBusy(true);
  els.matchStatus.textContent = "Searching MusicBrainz...";
  const cands = await call(
    "match_album",
    { paths: matchTracks.map((t) => t.path), artist: els.matchArtist.value, album: els.matchAlbum.value },
    els.matchError,
  );
  if (id !== matchSeq) return;
  setMatchBusy(false);
  els.matchStatus.textContent = "";
  if (!cands) return;
  if (!cands.length) return void (els.matchStatus.textContent = "No matches");
  els.matchStatus.textContent = `Pick the release that matches these ${plural(matchTracks.length, "track")}.`;
  els.matchList.replaceChildren(
    ...cands.map((c) => {
      const text = el("span", "grow");
      const sub = [c.artist, c.date, c.track_count != null ? `${c.track_count} tracks` : ""].filter(Boolean).join(" · ");
      text.append(el("span", "name", c.title || "Untitled"), el("span", "meta", sub));
      const li = row(false, () => pickRelease(c.id, li), text, el("span", "meta", `${Math.round(c.score * 100)}%`));
      return li;
    }),
  );
}

async function pickRelease(mbid, li) {
  if (matchBusy) return;
  const id = ++matchSeq;
  matchRows = [];
  matchMbid = mbid;
  for (const b of els.matchList.querySelectorAll("button")) b.setAttribute("aria-pressed", String(b.parentNode === li));
  els.matchDiff.hidden = els.matchCoverRow.hidden = els.matchNote.hidden = true;
  clearError(els.matchError);
  setMatchBusy(true);
  const proposed = await call("release_tags", { paths: matchTracks.map((t) => t.path), releaseMbid: mbid }, els.matchError);
  if (id !== matchSeq) return;
  const rows = proposed && (await buildDiff(proposed));
  if (id !== matchSeq) return;
  if (rows) {
    matchRows = rows;
    renderDiff(rows);
  }
  setMatchBusy(false);
}

// Only fields the release supplies are compared; the rest stay untouched.
async function buildDiff(proposed) {
  const byPath = new Map(matchTracks.map((t) => [t.path, t]));
  const rows = [];
  for (const p of proposed) {
    const t = byPath.get(p.path);
    if (!t) continue;
    const fields = FIELDS.filter((f) => p.edits[f] != null);
    const current = {};
    const next = {};
    for (const f of fields) {
      current[f] = t[f] == null ? null : String(t[f]);
      next[f] = p.edits[f];
    }
    const diffs = await call("diff_tags", { current, proposed: next }, els.matchError);
    if (!diffs) return null;
    rows.push({ path: p.path, diffs: diffs.filter((d) => fields.includes(d.field)) });
  }
  return rows;
}

function renderDiff(rows) {
  const table = el("table");
  const head = el("tr");
  for (const h of ["Track", "Field", "Old", "New"]) {
    const th = el("th", "", h);
    th.scope = "col";
    head.append(th);
  }
  const thead = el("thead");
  thead.append(head);
  table.append(thead);
  const body = el("tbody");
  for (const r of rows) {
    r.diffs
      .filter((d) => d.changed)
      .forEach((d, i) => {
        const tr = el("tr");
        tr.append(el("td", "", i ? "" : base(r.path)), el("td", "", LABELS[d.field]), el("td", "meta", d.old ?? ""), el("td", "changed", d.new ?? ""));
        body.append(tr);
      });
  }
  if (!body.children.length) {
    const td = el("td", "", "The tags already match this release.");
    td.colSpan = 4;
    body.append(el("tr"));
    body.firstChild.append(td);
  }
  table.append(body);
  els.matchDiff.replaceChildren(table);
  els.matchDiff.hidden = els.matchCoverRow.hidden = false;
  els.matchApply.disabled = false;
}

els.matchApply.addEventListener("click", async () => {
  if (matchBusy || !matchRows.length) return;
  setMatchBusy(true);
  clearError(els.matchError);
  els.matchNote.hidden = true;
  const items = matchRows
    .filter((r) => r.diffs.some((d) => d.changed))
    .map((r) => ({ path: r.path, edits: Object.fromEntries(r.diffs.filter((d) => d.changed).map((d) => [d.field, d.new ?? ""])) }));
  const failed = items.length ? await saveTags(items, els.matchError) : [];
  const ok = failed?.length === 0;
  let note = "";
  if (failed?.length) note = `${plural(failed.length, "track")} of ${items.length} could not be written.`;
  if (ok && els.matchCover.checked) {
    const paths = matchTracks.map((t) => t.path);
    // Tags are written by now: any cover failure is a note, never a failed apply.
    let image;
    try {
      image = await invoke("fetch_cover", { releaseMbid: matchMbid, paths });
    } catch (err) {
      note = `Tags written. Cover skipped: ${err}`;
    }
    if (image) {
      try {
        await invoke("set_cover", { paths, imagePath: image, wholeAlbum: false });
      } catch (err) {
        note = `Tags written. Cover saved to ${image} but not embedded: ${err}`;
      }
    }
  }
  // Files may have changed even when a step failed.
  await afterWrite();
  if (ok && !note) return els.matchDlg.close();
  // Stale diff: hide it, and reload the tracks so picking a release again diffs against disk.
  matchRows = [];
  els.matchDiff.replaceChildren();
  els.matchDiff.hidden = els.matchCoverRow.hidden = true;
  const now = await call("lookup_tracks", { paths: matchTracks.map((t) => t.path) }, els.matchError);
  if (now) matchTracks = now.filter(Boolean);
  if (note) {
    els.matchNote.textContent = note;
    els.matchNote.hidden = false;
  }
  setMatchBusy(false);
});

els.matchCancel.addEventListener("click", () => els.matchDlg.close());
// Esc must not close the panel mid-request.
els.matchDlg.addEventListener("cancel", (e) => {
  if (matchBusy) e.preventDefault();
});
els.matchDlg.addEventListener("close", resetMatch);

// Playlists. plName is the saved name (null for a new one); entries are {path, missing, track}.
// Edits stay here until Save; the name saves on its own when you leave the field.
let plName = null;
let plEntries = [];
let plSel = new Set();
let plDirty = false;
let plReq = 0;
let plDrag = null;

function plSync() {
  els.plRemove.disabled = plSel.size === 0;
  els.plSave.disabled = !plDirty;
  els.plSave.textContent = plName == null ? "Create" : "Save";
  els.plEntries.querySelectorAll("tr").forEach((tr, i) => tr.setAttribute("aria-selected", String(plSel.has(i))));
}

function plCount() {
  const ms = plEntries.reduce((t, e) => t + (e.track?.duration_ms ?? 0), 0);
  const missing = plEntries.filter((e) => e.missing).length;
  const parts = [plural(plEntries.length, "song")];
  if (ms) parts.push(`${Math.round(ms / 60000)} min`);
  if (missing) parts.push(`${missing} missing`);
  if (plDirty) parts.push("unsaved changes");
  els.plStatus.textContent = parts.join(" · ");
}

function plRender() {
  els.plHint.hidden = true;
  els.plTable.hidden = false;
  const art = plEntries.find((e) => e.track?.cover_path)?.track.cover_path;
  els.plArt.replaceChildren(...cover(art).childNodes);
  if (!plEntries.length) {
    const tr = document.createElement("tr");
    const td = el("td", "empty", "No songs yet. Use Add songs, or Add to playlist in the Library.");
    td.colSpan = 4;
    tr.append(td);
    els.plEntries.replaceChildren(tr);
  } else {
    els.plEntries.replaceChildren(
      ...plEntries.map((e, i) => {
        const t = e.track;
        const tr = document.createElement("tr");
        tr.tabIndex = 0;
        tr.draggable = true;
        tr.dataset.i = String(i);
        tr.classList.toggle("is-missing", Boolean(e.missing));
        const title = el("td", "pl-song");
        const text = el("span", "grow");
        text.append(
          el("span", "name", t?.title || e.path.split(/[\\/]/).pop()),
          el("span", e.missing ? "missing" : "meta", e.missing ? "Missing file" : t?.artist ?? ""),
        );
        title.append(cover(t?.cover_path), text);
        tr.append(el("td", "n meta", String(i + 1)), title, el("td", "meta", t?.album ?? ""), el("td", "n meta", fmtTime(t?.duration_ms)));
        return tr;
      }),
    );
  }
  plSync();
  plCount();
  markPlaying();
}

function plMark(name) {
  for (const b of els.plList.querySelectorAll("button[data-name]")) b.setAttribute("aria-pressed", String(b.dataset.name === name));
}

async function plOpen(name, list) {
  const paths = list.map((e) => e.path);
  const tracks = paths.length ? await call("lookup_tracks", { paths }, els.plError) : [];
  if (!tracks) return;
  plName = name;
  plEntries = list.map((e, i) => ({ ...e, track: tracks[i] }));
  plSel = new Set();
  plDirty = false;
  els.plName.disabled = false;
  els.plName.value = name ?? "";
  plMark(name);
  plRender();
}

let plListReq = 0;
async function plLoadList() {
  const id = ++plListReq;
  const list = await call("list_playlists", undefined, els.plError);
  if (!list || id !== plListReq) return;
  if (!list.length) return els.plList.replaceChildren(el("p", "meta", "No playlists yet"));
  els.plList.replaceChildren(
    ...list.map((name) => {
      const btn = el("button", "tree-pick", name);
      btn.type = "button";
      btn.dataset.name = name;
      btn.setAttribute("aria-pressed", String(name === plName));
      btn.addEventListener("click", () => plSelect(name));
      const leaf = el("div", "tree-leaf");
      leaf.append(btn);
      return leaf;
    }),
  );
}

async function plLeave() {
  if (!plDirty) return true;
  return window.__TAURI__.dialog.ask("Discard unsaved playlist changes?", { kind: "warning" });
}

async function plSelect(name) {
  location.hash = "#playlists";
  if (name === plName && !plDirty) return;
  if (!(await plLeave())) return plMark(plName);
  const id = ++plReq;
  clearError(els.plError);
  const entries = await call("read_playlist", { name }, els.plError);
  if (!entries || id !== plReq) return;
  await plOpen(name, entries);
}

els.plNew.addEventListener("click", async (e) => {
  // The + sits in the section's <summary>; don't let it fold the section.
  e.preventDefault();
  if (!(await plLeave())) return;
  plReq++;
  clearError(els.plError);
  location.hash = "#playlists";
  await plOpen(null, []);
  plDirty = true;
  plSync();
  plCount();
  els.plName.focus();
});

function plAddPaths(paths) {
  const have = new Set(plEntries.map((x) => x.path));
  const add = paths.filter((p) => !have.has(p) && have.add(p));
  if (!add.length) return (els.plStatus.textContent = "Already in the playlist");
  call("lookup_tracks", { paths: add }, els.plError).then((tracks) => {
    if (!tracks) return;
    plEntries.push(...add.map((path, i) => ({ path, missing: false, track: tracks[i] })));
    plDirty = true;
    plRender();
  });
}

let plFindTimer;
let plFindSeq = 0;
els.plQ.addEventListener("input", () => {
  clearTimeout(plFindTimer);
  plFindTimer = setTimeout(async () => {
    const id = ++plFindSeq;
    const q = els.plQ.value.trim();
    if (!q) return els.plResults.replaceChildren();
    const list = await call("search", { query: q }, els.plError);
    if (!list || id !== plFindSeq) return;
    if (!list.length) return empty(els.plResults, "No matches");
    els.plResults.replaceChildren(
      ...list.map((t) => {
        const text = el("span", "grow");
        text.append(el("span", "name", t.title || "Untitled"), el("span", "meta", [t.artist, t.album].filter(Boolean).join(" · ")));
        return row(false, () => plAddPaths([t.path]), cover(t.cover_path), text, el("span", "meta", "Add"));
      }),
    );
  }, 250);
});

// Click picks a row; Shift and Cmd/Ctrl extend. Drag rows to reorder, Delete removes.
let plAnchor = 0;
els.plEntries.addEventListener("click", (e) => {
  const tr = e.target.closest("tr[data-i]");
  if (!tr) return;
  const i = Number(tr.dataset.i);
  if (e.shiftKey) {
    plSel = new Set();
    for (let k = Math.min(plAnchor, i); k <= Math.max(plAnchor, i); k++) plSel.add(k);
  } else if (e.metaKey || e.ctrlKey) {
    if (!plSel.delete(i)) plSel.add(i);
    plAnchor = i;
  } else {
    plSel = new Set([i]);
    plAnchor = i;
  }
  plSync();
});

function plMoveTo(from, to) {
  if (from === to) return;
  const [moved] = plEntries.splice(from, 1);
  plEntries.splice(to, 0, moved);
  plSel = new Set([to]);
  plDirty = true;
  plRender();
  els.plEntries.querySelector(`tr[data-i="${to}"]`)?.focus();
}

els.plEntries.addEventListener("keydown", (e) => {
  const tr = e.target.closest("tr[data-i]");
  if (!tr) return;
  const i = Number(tr.dataset.i);
  if ((e.key === "ArrowUp" || e.key === "ArrowDown") && e.altKey) {
    e.preventDefault();
    const j = i + (e.key === "ArrowDown" ? 1 : -1);
    if (j >= 0 && j < plEntries.length) plMoveTo(i, j);
  } else if (e.key === "ArrowUp" || e.key === "ArrowDown") {
    e.preventDefault();
    const j = Math.max(0, Math.min(plEntries.length - 1, i + (e.key === "ArrowDown" ? 1 : -1)));
    plSel = new Set([j]);
    plAnchor = j;
    plSync();
    els.plEntries.querySelector(`tr[data-i="${j}"]`)?.focus();
  } else if (e.key === "Enter") {
    e.preventDefault();
    plPlay(i);
  } else if (e.key === "Delete" || e.key === "Backspace") {
    e.preventDefault();
    els.plRemove.click();
  }
});

els.plEntries.addEventListener("dragstart", (e) => {
  const tr = e.target.closest("tr[data-i]");
  if (!tr) return;
  plDrag = Number(tr.dataset.i);
  e.dataTransfer.effectAllowed = "move";
});
els.plEntries.addEventListener("dragover", (e) => {
  if (plDrag == null || !e.target.closest("tr[data-i]")) return;
  e.preventDefault();
  for (const r of els.plEntries.querySelectorAll(".drop-before")) r.classList.remove("drop-before");
  e.target.closest("tr[data-i]").classList.add("drop-before");
});
els.plEntries.addEventListener("drop", (e) => {
  const tr = e.target.closest("tr[data-i]");
  if (plDrag == null || !tr) return;
  e.preventDefault();
  const to = Number(tr.dataset.i);
  const from = plDrag;
  plDrag = null;
  // Drop lands before the row under the pointer.
  plMoveTo(from, from < to ? to - 1 : to);
});
els.plEntries.addEventListener("dragend", () => {
  plDrag = null;
  for (const r of els.plEntries.querySelectorAll(".drop-before")) r.classList.remove("drop-before");
});

// Missing songs are left out of the queue.
function plPlay(i) {
  const list = plEntries.map((e) => e.track).filter(Boolean);
  playFrom(list, list.indexOf(plEntries[i].track));
}

async function plMenu(e) {
  const tr = e.target.closest("tr[data-i]");
  if (!tr && !plSel.size) return;
  e.preventDefault();
  const i = tr ? Number(tr.dataset.i) : Math.min(...plSel);
  if (!plSel.has(i)) {
    plSel = new Set([i]);
    plAnchor = i;
    plSync();
  }
  const picks = [...plSel].sort((a, b) => a - b).map((k) => plEntries[k]);
  const n = picks.length;
  popMenu([
    { text: "Play", enabled: Boolean(plEntries[i].track), action: () => plPlay(i) },
    await playlistSubmenu(picks.map((x) => x.path), plName),
    { item: "Separator" },
    { text: n > 1 ? `Remove ${n} from playlist` : "Remove from playlist", action: () => els.plRemove.click() },
  ]);
}
// The whole track area, so empty space under the rows works too.
const plArea = els.plTable.closest(".pl-tracks");
plArea.addEventListener("contextmenu", plMenu);
plArea.addEventListener("dblclick", (e) => {
  const tr = e.target.closest("tr[data-i]");
  if (tr) plPlay(Number(tr.dataset.i));
  else plMenu(e);
});

els.plRemove.addEventListener("click", () => {
  if (!plSel.size) return;
  plEntries = plEntries.filter((_, i) => !plSel.has(i));
  plSel = new Set();
  plDirty = true;
  plRender();
});

// The name field renames a saved playlist straight away; for a new one it is used on Create.
async function plRename() {
  const name = els.plName.value.trim();
  clearError(els.plError);
  if (plName == null || name === plName) return;
  if (!name) {
    els.plName.value = plName;
    return showError("A playlist needs a name.", els.plError);
  }
  const ok = (await call("rename_playlist", { from: plName, to: name }, els.plError)) !== undefined;
  if (!ok) return (els.plName.value = plName);
  plName = name;
  await plLoadList();
  els.plStatus.textContent = `Renamed to ${name}`;
}
els.plName.addEventListener("change", plRename);
els.plName.addEventListener("keydown", (e) => {
  if (e.key === "Enter") {
    e.preventDefault();
    els.plName.blur();
  } else if (e.key === "Escape") {
    els.plName.value = plName ?? "";
    els.plName.blur();
  }
});

els.plSave.addEventListener("click", async () => {
  clearError(els.plError);
  const name = els.plName.value.trim();
  if (!name) {
    els.plName.focus();
    return showError("Give the playlist a name.", els.plError);
  }
  // A new playlist must not silently overwrite a saved one.
  if (plName == null && [...els.plList.querySelectorAll("button[data-name]")].some((b) => b.dataset.name === name)) {
    return showError(`"${name}" already exists. Pick another name.`, els.plError);
  }
  els.plSave.disabled = true;
  const ok = (await call("save_playlist", { name, paths: plEntries.map((x) => x.path) }, els.plError)) !== undefined;
  if (!ok) return plSync();
  plName = name;
  plDirty = false;
  await plLoadList();
  plMark(name);
  plSync();
  plCount();
});

// Volume, remembered per machine; the slider and the player's own control stay in step.
try {
  const v = Number(localStorage.getItem("volume"));
  if (localStorage.getItem("volume") != null && v >= 0 && v <= 1) els.player.volume = v;
} catch {}
function showVol() {
  const off = els.player.muted || els.player.volume === 0;
  els.volume.value = String(els.player.muted ? 0 : els.player.volume);
  els.mute.setAttribute("aria-pressed", String(off));
  els.mute.setAttribute("aria-label", off ? "Unmute" : "Mute");
  els.mute.title = off ? "Unmute" : "Mute";
  $("#vol-waves").toggleAttribute("hidden", off);
  $("#vol-x").toggleAttribute("hidden", !off);
}
showVol();
els.volume.addEventListener("input", () => {
  els.player.volume = Number(els.volume.value);
  els.player.muted = els.player.volume === 0;
});
els.mute.addEventListener("click", () => {
  // Unmuting from 0 comes back at a usable level.
  if (els.player.muted || els.player.volume === 0) {
    if (els.player.volume === 0) els.player.volume = 0.5;
    els.player.muted = false;
  } else els.player.muted = true;
});
els.player.addEventListener("volumechange", () => {
  showVol();
  try {
    localStorage.setItem("volume", String(els.player.volume));
  } catch {}
});

// The WebView's own menu (Reload, Inspect Element) is for debugging, not users. Text boxes keep
// it so cut, copy and paste work; everything else gets ours or nothing.
document.addEventListener("contextmenu", (e) => {
  if (e.defaultPrevented || e.target.closest("textarea, input:not([type=checkbox], [type=range])")) return;
  e.preventDefault();
});

// Sidebar sections remember whether they are folded; storage can be blocked, so default open.
for (const d of [els.plSide, els.fixSide, els.libSide, els.infoBox]) {
  try {
    const saved = localStorage.getItem(`fold:${d.id}`);
    if (saved) d.open = saved === "0";
  } catch {}
  d.addEventListener("toggle", () => {
    try {
      localStorage.setItem(`fold:${d.id}`, d.open ? "0" : "1");
    } catch {}
  });
}

// Drag the bars between Artists, Albums and Tracks to resize; widths are remembered.
// Arrow keys on a focused bar move it too.
const colW = [null, null];
try {
  const saved = JSON.parse(localStorage.getItem("cols") ?? "null");
  if (Array.isArray(saved)) saved.slice(0, 2).forEach((w, i) => (colW[i] = Number(w) || null));
} catch {}
// A constructed stylesheet, not style="" on the element, keeps the strict CSP rule intact.
const colSheet = new CSSStyleSheet();
document.adoptedStyleSheets = [...document.adoptedStyleSheets, colSheet];
function applyCols() {
  const vars = colW.map((w, i) => (w ? `--col${i}: min(${w}px, 35%);` : "")).join(" ");
  colSheet.replaceSync(`#panes { ${vars} }`);
  try {
    localStorage.setItem("cols", JSON.stringify(colW));
  } catch {}
}
applyCols();
for (const bar of els.panes.querySelectorAll(".split")) {
  const i = Number(bar.dataset.col);
  const pane = bar.previousElementSibling;
  const set = (w) => {
    colW[i] = Math.round(Math.max(120, Math.min(w, 600)));
    applyCols();
  };
  bar.addEventListener("pointerdown", (e) => {
    e.preventDefault();
    bar.setPointerCapture(e.pointerId);
    const x0 = e.clientX;
    const w0 = pane.getBoundingClientRect().width;
    const move = (ev) => set(w0 + ev.clientX - x0);
    bar.addEventListener("pointermove", move);
    bar.addEventListener("pointerup", () => bar.removeEventListener("pointermove", move), { once: true });
  });
  bar.addEventListener("dblclick", () => {
    colW[i] = null;
    applyCols();
  });
  bar.addEventListener("keydown", (e) => {
    if (e.key !== "ArrowLeft" && e.key !== "ArrowRight") return;
    e.preventDefault();
    set(pane.getBoundingClientRect().width + (e.key === "ArrowRight" ? 20 : -20));
  });
}

// Tag panel: on or off, and its side. Both are remembered per machine; storage can be blocked,
// so default to on, at the right. A narrow window puts it on top, where the lists keep their width.
let dock = "right";
let panelOn = true;
const narrow = matchMedia("(max-width: 1240px)");
function showDock() {
  document.body.dataset.dock = !panelOn ? "off" : narrow.matches ? "top" : dock;
  els.panelToggle.setAttribute("aria-expanded", String(panelOn));
  els.dockMenu.hidden = narrow.matches;
}
function setDock(side) {
  dock = side;
  showDock();
  try {
    localStorage.setItem("dock", side);
  } catch {}
}
function setPanel(on) {
  panelOn = on;
  showDock();
  try {
    localStorage.setItem("panel", on ? "1" : "0");
  } catch {}
}
els.panelToggle.addEventListener("click", () => setPanel(!panelOn));
els.dockMenu.addEventListener("click", () =>
  popMenu(
    [["Left", "left"], ["Top", "top"], ["Right", "right"]].map(([text, side]) => ({
      text,
      checked: dock === side,
      action: () => setDock(side),
    })),
  ),
);
narrow.addEventListener("change", showDock);
try {
  const saved = localStorage.getItem("dock");
  if (["left", "top", "right"].includes(saved)) dock = saved;
  panelOn = localStorage.getItem("panel") !== "0";
} catch {}
showDock();

// Hash routing: #playlists and #sync show their views, anything else the library.
function route() {
  const view = { "#playlists": "#playlists", "#sync": "#sync", "#device": "#sync" }[location.hash] || "#library";
  els.libraryView.hidden = view !== "#library";
  document.body.dataset.view = view.slice(1);
  els.sideTrees.hidden = view === "#sync";
  els.plView.hidden = view !== "#playlists";
  els.devView.hidden = view !== "#sync";
  els.plSide.querySelector("summary").classList.toggle("here", view === "#playlists");
  for (const a of document.querySelectorAll(".sidebar a")) {
    if (a.hash === view) a.setAttribute("aria-current", "page");
    else a.removeAttribute("aria-current");
  }
  if (view === "#playlists") {
    plLoadList();
  }
}

// Device sync. The plan id lives only here; any card change or new preview drops it.
let card = "";
let plan = "";
let devBusy = false;
let devDeletes = [];
let shownPlan = "";

function devSync() {
  els.devPick.disabled = els.devChange.disabled = devBusy;
  els.devPreview.disabled = devBusy || !card;
  els.devApply.disabled = devBusy || !plan;
  els.devImport.hidden = !devDeletes.length;
  els.devImport.disabled = devBusy;
  els.devImport.textContent = `Import ${plural(devDeletes.length, "song")} to library`;
}

function devClear() {
  plan = "";
  devDeletes = [];
  els.devResult.hidden = true;
  els.devLists.replaceChildren();
  clearError(els.devError);
  devSync();
}

const plural = (n, one, many = `${one}s`) => `${n} ${n === 1 ? one : many}`;

// One number per box. `kind` sets the colour: add, change, remove or none.
function devTile(n, label, kind) {
  const box = el("div", `tile ${n ? kind : "none"}`);
  box.append(el("span", "num", String(n)), el("span", "", label));
  return box;
}

// Folded list, shown only when it has files. Name first, folder after it.
function devList(title, hint, files) {
  if (!files.length) return "";
  const box = document.createElement("details");
  box.className = "dev-list";
  const sum = document.createElement("summary");
  sum.append(el("span", "", title), el("span", "meta", ` ${files.length}`));
  box.append(sum);
  if (hint) box.append(el("p", "meta", hint));
  const ul = el("ul", "files");
  for (const f of [...files].sort()) {
    const parts = f.split(/[\\/]/);
    const li = el("li", "", parts.pop());
    if (parts.length) li.append(el("span", "meta", `  ${parts.join("/")}`));
    ul.append(li);
  }
  box.append(ul);
  return box;
}

function devSummary(p) {
  const songs = p.copy_count + p.update_count + p.delete_count;
  const lists = p.playlist_copy.length + p.playlist_update.length;
  if (!songs && !lists) return "The card is up to date. Nothing to sync.";
  const parts = [];
  if (p.copy_count) parts.push(`add ${plural(p.copy_count, "new song")}`);
  if (p.update_count) parts.push(`replace ${plural(p.update_count, "changed song")}`);
  if (p.delete_count) parts.push(`remove ${plural(p.delete_count, "song")} that ${p.delete_count === 1 ? "is" : "are"} no longer in your library`);
  if (lists) parts.push(`update ${plural(lists, "playlist")}`);
  const text = parts.join(", ").replace(/, ([^,]*)$/, " and $1");
  return `Apply will ${text}.`;
}

async function devRun(fn) {
  if (devBusy) return;
  devBusy = true;
  devSync();
  try {
    await fn();
  } finally {
    devBusy = false;
    devSync();
  }
}

function pickCard() {
  return devRun(async () => {
    try {
      card = await invoke("pick_card");
    } catch (err) {
      // A cancelled picker also lands here and leaves the card as it was.
      showError(`pick_card: ${err}`, els.devError);
      return;
    }
    els.devCard.textContent = card;
    els.devName.textContent = baseName(card);
    els.devEmpty.hidden = true;
    els.devChosen.hidden = els.devActions.hidden = false;
    els.devStatus.textContent = "";
    devClear();
  });
}
els.devPick.addEventListener("click", pickCard);
els.devChange.addEventListener("click", pickCard);

els.devPreview.addEventListener("click", () =>
  devRun(async () => {
    devClear();
    els.devStatus.textContent = "Reading card...";
    try {
      const p = await invoke("sync_preview", { destRoot: card });
      plan = p.plan_id;
      devDeletes = [...p.delete].sort();
      els.devCounts.textContent = devSummary(p);
      els.devTiles.replaceChildren(
        devTile(p.copy_count, "New songs", "add"),
        devTile(p.update_count, "Changed songs", "change"),
        devTile(p.delete_count, "To remove", "remove"),
        devTile(p.unchanged_count, "Already on card", "none"),
        devTile(p.playlist_copy.length + p.playlist_update.length, "Playlists to update", "change"),
      );
      els.devLists.replaceChildren(
        devList("New songs", "Not on the card yet. They will be copied.", p.copy),
        devList("Changed songs", "Edited since the last sync. The card copy will be replaced.", p.update),
        devList("To remove", "On the card but no longer in your library. You will be asked before anything is deleted.", p.delete),
        devList("New playlists", "", p.playlist_copy),
        devList("Changed playlists", "", p.playlist_update),
        devList("Songs missing from playlists", "These playlist entries point to files that are not in your library. They stay in the playlist as they are.", p.missing_playlist_entries),
      );
      els.devResult.hidden = false;
      els.devStatus.textContent = "";
    } catch (err) {
      plan = "";
      els.devStatus.textContent = "";
      showError(`sync_preview: ${err}`, els.devError);
    }
  }),
);

listen("sync-progress", (e) => {
  const [done, total, file] = e.payload;
  const pct = total ? Math.floor((done / total) * 100) : 100;
  els.devBar.max = Math.max(total, 1);
  els.devBar.value = done;
  els.devPct.textContent = `${pct}%`;
  els.devFile.textContent = file ? `${done + 1} of ${total}: ${file.split("/").pop()}` : "";
}).catch((err) => showError(`sync-progress: ${err}`, els.devError));

function devApply(confirmDelete) {
  return devRun(async () => {
    const planId = plan;
    plan = ""; // The backend spends the plan on any attempt, so never reuse it.
    devSync();
    els.devStatus.textContent = "Syncing. Keep the card plugged in.";
    els.devBar.value = 0;
    els.devPct.textContent = "0%";
    els.devFile.textContent = "";
    els.devProgress.hidden = false;
    els.devResult.hidden = true;
    try {
      const r = await invoke("sync_apply", { planId, confirmDelete });
      devClear();
      const lists = r.playlists_copied + r.playlists_updated;
      const did = [
        r.copied && `added ${plural(r.copied, "song")}`,
        r.updated && `replaced ${plural(r.updated, "song")}`,
        r.deleted && `removed ${plural(r.deleted, "song")}`,
        lists && `updated ${plural(lists, "playlist")}`,
      ].filter(Boolean);
      els.devStatus.textContent = did.length
        ? `Sync done: ${did.join(", ").replace(/, ([^,]*)$/, " and $1")}.`
        : "Sync done. Nothing needed to change.";
    } catch (err) {
      devClear();
      els.devStatus.textContent = "";
      showError(`sync_apply: ${err}`, els.devError);
    } finally {
      els.devProgress.hidden = true;
    }
  });
}

els.devApply.addEventListener("click", () => {
  if (devBusy || !plan) return;
  if (!devDeletes.length) return devApply(false);
  els.devDel.replaceChildren(...devDeletes.map((f) => el("li", "", f)));
  els.devDlg.querySelector("h2").textContent = `Remove ${plural(devDeletes.length, "song")} from the card?`;
  shownPlan = plan;
  els.devDlg.showModal();
});
els.devCancel.addEventListener("click", () => els.devDlg.close());

// Songs only on the card go into the library instead of being removed, then the preview reruns.
let imported = false;
els.devImport.addEventListener("click", () =>
  devRun(async () => {
    imported = false;
    const files = devDeletes;
    devClear();
    els.devStatus.textContent = "Importing. Keep the card plugged in.";
    els.devBar.value = 0;
    els.devPct.textContent = "0%";
    els.devProgress.hidden = false;
    try {
      const n = await invoke("card_import", { card, files });
      els.devStatus.textContent = `Imported ${plural(n, "song")}. Rescanning...`;
      imported = true;
    } catch (err) {
      els.devStatus.textContent = "";
      showError(`card_import: ${err}`, els.devError);
    } finally {
      els.devProgress.hidden = true;
    }
    if (imported) await scan();
  }).then(() => imported && els.devPreview.click()),
);
els.devConfirm.addEventListener("click", () => {
  els.devDlg.close();
  // Only the plan whose paths the dialog listed may be confirmed.
  if (!plan || plan !== shownPlan) return;
  return devApply(true);
});
// The menu bar, and the shortcut list drawn from the same table. An item: [text, keys, what it does].
const pickedOnly = (run) => () => (els.libraryView.hidden || !picks() ? say("Pick some tracks first.") : run());
const tracksOnly = (run) => () => (scope === "tracks" ? run() : say("Pick single tracks for this."));
const inLibrary = (run) => () => {
  if (els.libraryView.hidden) {
    location.hash = "#library";
    route();
  }
  return run();
};
const MENUS = [
  ["File", [
    ["Choose Music Folder…", "CmdOrCtrl+O", chooseFolder],
    ["Rescan Library", "CmdOrCtrl+R", () => root && !els.rescan.disabled && scan()],
    null,
    ["New Playlist", "CmdOrCtrl+N", () => els.plNew.click()],
    ["Save", "CmdOrCtrl+S", save],
  ]],
  ["Edit", [
    { item: "Undo" }, { item: "Redo" }, null,
    { item: "Cut" }, { item: "Copy" }, { item: "Paste" },
    ["Select All", "CmdOrCtrl+A", selectAll],
    null,
    ["Undo Last Tag Save", "CmdOrCtrl+Alt+Z", inLibrary(undoTags)],
    ["Find", "CmdOrCtrl+F", inLibrary(() => els.query.select())],
  ]],
  ["View", [
    ["Artists", "CmdOrCtrl+1", inLibrary(() => setBrowse("artists"))],
    ["Albums", "CmdOrCtrl+2", inLibrary(() => setBrowse("albums"))],
    ["Tracks", "CmdOrCtrl+3", inLibrary(() => setBrowse("tracks"))],
    ["Sync", "CmdOrCtrl+4", () => (location.hash = "#sync")],
    null,
    ["Edit Tags in a Table", "CmdOrCtrl+T", inLibrary(() => els.gridToggle.click())],
    ["Show or Hide Tag Panel", "CmdOrCtrl+I", inLibrary(() => setPanel(!panelOn))],
  ]],
  ["Tags", [
    ["Edit Tags", "CmdOrCtrl+E", pickedOnly(tracksOnly(editTags))],
    ["Match Album Online…", "CmdOrCtrl+Shift+M", pickedOnly(openMatch)],
    ["Tags from File Names…", "CmdOrCtrl+Shift+F", pickedOnly(openFill)],
    ["Number Tracks in This Order", "", pickedOnly(tracksOnly(numberTracks))],
    ["Rename Files from Tags…", "CmdOrCtrl+Shift+R", pickedOnly(openRename)],
    null,
    ["Add to Playlist…", "CmdOrCtrl+Shift+P", pickedOnly(() => els.sendOpen.click())],
  ]],
  ["Playback", [
    ["Play or Pause", "CmdOrCtrl+P", () => els.playBtn.click()],
    ["Next Track", "CmdOrCtrl+Alt+Right", () => skip(1)],
    ["Previous Track", "CmdOrCtrl+Alt+Left", () => skip(-1)],
  ]],
];

function save() {
  if (!els.plView.hidden) return els.plSave.click();
  if (els.libraryView.hidden) return;
  if (gridOn && gridEdits.size) return els.gridSave.click();
  if (!els.editSave.disabled) els.editForm.requestSubmit();
}

function selectAll() {
  const box = document.activeElement;
  if (box?.matches("textarea, input:not([type=checkbox], [type=range])")) return box.select();
  if (!els.plView.hidden) {
    plSel = new Set(plEntries.keys());
    return plSync();
  }
  if (els.libraryView.hidden || gridOn || !shown.length) return;
  scope = "tracks";
  selectRange(0, shown.length - 1);
  syncSelection();
}

function showKeys() {
  const key = (k) => k.split("+").map((x) => ({ CmdOrCtrl: "⌘", Shift: "⇧", Alt: "⌥", Right: "→", Left: "←" })[x] ?? x).join(" ");
  const lists = [
    ...MENUS.map(([title, items]) => [title, items.filter((i) => Array.isArray(i) && i[1]).map(([text, k]) => [text, key(k)])]),
    ["In a list", [
      ["Play", "Return"], ["Play or pause", "Space"], ["Pick more", "⌘ click"], ["Pick a range", "⇧ click"],
      ["Move a playlist song", "⌥ ↑ ↓"], ["Remove from playlist", "Delete"], ["Back to all albums", "Esc"],
    ]],
  ];
  $("#keys").replaceChildren(
    ...lists.map(([title, items]) => {
      const box = el("section");
      const dl = el("dl");
      for (const [text, k] of items) {
        const line = el("div");
        line.append(el("dt", "", text), el("dd", "", k));
        dl.append(line);
      }
      box.append(el("h3", "", title), dl);
      return box;
    }),
  );
  $("#keys-dlg").showModal();
}

async function buildMenuBar() {
  // A dialog is waiting for an answer: only Select All still makes sense.
  const guard = (run) => () => (run !== selectAll && document.querySelector("dialog[open]") ? undefined : run());
  const line = (i) => {
    if (!i) return { item: "Separator" };
    if (!Array.isArray(i)) return i;
    const [text, accelerator, run] = i;
    return { text, ...(accelerator && { accelerator }), action: guard(run) };
  };
  const menu = await Menu.new({
    items: [
      { text: "Crate", items: ["About", null, "Services", null, "Hide", "HideOthers", "ShowAll", null, "Quit"].map((i) => ({ item: i === "About" ? { About: null } : (i ?? "Separator") })) },
      ...MENUS.map(([text, items]) => ({ text, items: items.map(line) })),
      { text: "Window", items: ["Minimize", "Maximize", "Fullscreen", "Separator", "CloseWindow"].map((item) => ({ item })) },
      { text: "Help", items: [{ text: "Keyboard Shortcuts", accelerator: "CmdOrCtrl+/", action: guard(showKeys) }] },
    ],
  });
  await menu.setAsAppMenu();
}
buildMenuBar().catch((err) => showError(`menu: ${err}`));

window.addEventListener("hashchange", route);
route();

(async () => {
  root = (await call("get_root")) || "";
  showRoot();
  loadTree();
  loadIssues();
  plLoadList();
  // The browse mode is remembered per machine; storage can be blocked, so default to artists.
  let saved = null;
  try {
    saved = localStorage.getItem("browse");
  } catch {}
  applyBrowse(["albums", "tracks"].includes(saved) ? saved : "artists");
  if (!root) {
    say("Choose the folder that holds your music.");
    return empty(els.artists, "No library yet");
  }
  say(root);
  await showBrowse();
  // Pick up files changed outside the app; unchanged files are skipped, so this is quick.
  await scan();
})();
