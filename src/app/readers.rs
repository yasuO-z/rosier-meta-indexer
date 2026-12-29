//! What is read from the library's files in the background: how long videos
//! are, when pictures were taken and their shapes, and how many pages books
//! have.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::atomic::{AtomicBool, AtomicU32};
use std::time::{Duration, Instant};

use gpui::Context;

use super::{Mark, Rosier};
use crate::library::{KindFilter, SortBy};
use crate::media::{Entry, Kind, Version};
use crate::{db, thumb};

/// Videos whose length is read at once (each in a helper process).
const PROBE_WORKERS: usize = 3;
/// How long lengths that arrive are gathered before one save and redraw.
#[cfg(not(test))]
const PROBE_BATCH: Duration = Duration::from_millis(200);
/// The pause before a video whose length could not be read is tried again.
const PROBE_RETRY: Duration = Duration::from_secs(1);
/// Books whose pages are counted before one save and redraw.
const PAGES_BATCH: usize = 8;

/// Reads a video's length with `probe`, and when that fails, once more after
/// `pause`.
///
/// A failure can be temporary, when the file is still being written or a busy
/// machine ran past the read's deadline. A video that fails twice is left
/// without a length until its file changes.
pub(super) fn probe_with_retry(probe: impl Fn() -> Option<f64>, pause: impl FnOnce()) -> Option<f64> {
    probe().or_else(|| {
        pause();
        probe()
    })
}

/// Lets the thumbnails being made read their files first, when `path` is on a
/// hard disk.
///
/// It gives its thread back while it waits. On a computer with two cores the
/// stars and favorites are written on one of the same threads.
async fn after_the_thumbnails(path: &std::path::Path) {
    if let Some(line) = crate::disk::line_of(path) {
        line.when_free().await;
    }
}

/// Reads a value from each file of `batch` (off the UI thread) and keeps it in
/// the library database in one transaction. Returns the files with what was
/// read.
///
/// A value is kept only while the item is still the file read. The background
/// readers of dates taken and picture sizes use this.
pub(super) async fn read_and_keep<T>(
    db_path: &std::path::Path,
    batch: Vec<Entry>,
    read: impl Fn(&Entry) -> T,
    keep: impl Fn(&rusqlite::Connection, &Entry, &T) -> anyhow::Result<bool>,
) -> Vec<(Entry, T)> {
    let mut values: Vec<(Entry, T)> = Vec::with_capacity(batch.len());
    for e in batch {
        after_the_thumbnails(&e.path).await;
        let v = read(&e);
        values.push((e, v));
    }
    keep_values(db_path, &values, keep);
    values
}

/// `read_and_keep`, off the UI thread.
async fn read_and_keep_off<T: Send + 'static>(
    cx: &gpui::AsyncApp,
    db_path: &std::path::Path,
    batch: Vec<Entry>,
    read: impl Fn(&Entry) -> T + Send + Sync + 'static,
    keep: impl Fn(&rusqlite::Connection, &Entry, &T) -> anyhow::Result<bool> + Send + Sync + 'static,
) -> Vec<(Entry, T)> {
    let db_path = db_path.to_path_buf();
    cx.background_executor().spawn(async move { read_and_keep(&db_path, batch, read, keep).await }).await
}

/// Keeps `values` with `keep`, one transaction for all.
fn keep_values<T>(
    db_path: &std::path::Path,
    values: &[(Entry, T)],
    keep: impl Fn(&rusqlite::Connection, &Entry, &T) -> anyhow::Result<bool>,
) {
    // The lock to write comes first, so that nothing is deleted between what
    // `keep` looks at and what it writes. Without it (another program keeps the
    // database busy) nothing is kept, and it is read again another time.
    if let Ok(conn) = db::open(db_path)
        && conn.execute_batch("BEGIN IMMEDIATE").is_ok()
    {
        // A file only looked at has no row to keep it in.
        for (e, v) in values.iter().filter(|(e, _)| crate::library::kept(e.id)) {
            let _ = keep(&conn, e, v);
        }
        let _ = conn.execute_batch("COMMIT");
    }
}

/// Reads the prompts of `batch` for the search, and keeps those of `keep`.
///
/// One of a file that could not be opened is None. None is kept once `wanted` is false: they were deleted
/// or are being, and a quit does not wait for this.
async fn prompts_of(
    db_path: &std::path::Path,
    batch: Vec<Entry>,
    keep: &std::collections::HashSet<i64>,
    wanted: impl Fn() -> bool,
) -> Vec<(Entry, Option<String>)> {
    read_and_keep(
        db_path,
        batch,
        |e| crate::ai_meta::searched(&e.path),
        |conn, e, text| match text {
            Some(text) if keep.contains(&e.id) && wanted() => db::set_prompt_if_unchanged(conn, e, text),
            _ => Ok(false),
        },
    )
    .await
}

/// What was read of the picture `e`, or `none` where it says nothing. None when
/// the file cannot be opened, which tells nothing about it.
fn told<T>(e: &Entry, read: Option<T>, none: T) -> Option<T> {
    read.or_else(|| std::fs::File::open(&e.path).is_ok().then_some(none))
}

/// What is under way of the reading here, and what of it failed.
pub(crate) struct Readers {
    /// Lengths of videos are being read, dates taken, shapes, and counts of
    /// pages.
    pub(crate) lengths: bool,
    pub(crate) taken: bool,
    pub(crate) shapes: bool,
    pub(crate) pages: bool,
    /// How many pictures are still to be looked in for a prompt, while prompts
    /// are read or deleted, one of these at a time.
    pub(crate) prompts: Option<usize>,
    /// The prompts kept in the database were read, or are being.
    prompts_loaded: bool,
    /// The prompts kept in the database are to be deleted.
    prompts_to_forget: bool,
    /// Goes up each time the search in prompts is turned off, so that a read
    /// under way then gives nothing and writes nothing.
    prompts_turn: Arc<AtomicU32>,
    /// How many files' shapes are still to be read for the orientation filter.
    pub(crate) sizes: Option<usize>,
    /// The kind of file they are read of, and what stops the reading.
    size_reader: Option<(KindFilter, Arc<AtomicBool>)>,
    /// When the files were last listed as shapes came in, and how long to wait
    /// with the next time.
    sizes_listed: Option<(Instant, Duration)>,
    pub(crate) failed: Failed,
}

impl Default for Readers {
    fn default() -> Self {
        Readers {
            lengths: false,
            taken: false,
            shapes: false,
            pages: false,
            prompts: None,
            prompts_loaded: false,
            // Unless the setting is on (see `read_prompts`). A start with it off
            // finishes a deletion that the last one did not get to.
            prompts_to_forget: true,
            prompts_turn: Default::default(),
            sizes: None,
            size_reader: None,
            sizes_listed: None,
            failed: Failed::default(),
        }
    }
}

/// What is read of a file that can fail for good.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum Part {
    Length,
    Pages,
    Size,
}

/// The files something could not be read of, so that they are not tried over
/// and over.
#[derive(Default)]
pub(crate) struct Failed {
    /// Those that could not be opened, as with their drive out.
    away: HashSet<i64>,
    /// Those that opened and did not say it, as they were then.
    broken: HashMap<(Part, i64), Version>,
}

impl Failed {
    /// `part` of `e` could not be read. It is tried again once the file
    /// changes, or if it was `away`, once the library is read again.
    pub(crate) fn note(&mut self, part: Part, e: &Entry, away: bool) {
        if away {
            self.away.insert(e.id);
        } else {
            self.broken.insert((part, e.id), e.version());
        }
    }

    /// Whether `part` of `e` is still to be read.
    pub(crate) fn to_read(&self, part: Part, e: &Entry) -> bool {
        !self.is_away(e) && self.broken.get(&(part, e.id)).is_none_or(|v| !v.same_as(e.version()))
    }

    fn is_away(&self, e: &Entry) -> bool {
        self.away.contains(&e.id)
    }

    /// Has those that were away tried again. Returns whether there were any.
    pub(crate) fn try_away_again(&mut self) -> bool {
        !std::mem::take(&mut self.away).is_empty()
    }
}

fn away(e: &Entry) -> bool {
    std::fs::File::open(&e.path).is_err()
}

impl Rosier {
    /// Reads, in the background, the length of every video that does not
    /// have one yet, for the tiles.
    pub(crate) fn probe_durations(&mut self, cx: &mut Context<Self>) {
        if self.reading.lengths {
            log::info!("lengths: a read is under way, the rest wait for it");
            return;
        }
        let todo: Vec<Entry> =
            self.lib.without_duration().into_iter().filter(|e| self.reading.failed.to_read(Part::Length, e)).collect();
        if todo.is_empty() {
            return;
        }
        log::info!("lengths: reading {} video(s)", todo.len());
        self.reading.lengths = true;
        let path = self.db_path.clone();
        let queue = Arc::new(std::sync::Mutex::new(todo.into_iter().collect::<std::collections::VecDeque<_>>()));
        let (one_tx, one_rx) = async_channel::unbounded::<(Entry, Result<f64, bool>)>();
        // A few at a time: each waits mostly on its helper process. Fewer
        // than the thumbnail workers, which the screen waits for.
        for _ in 0..PROBE_WORKERS {
            let queue = queue.clone();
            let one_tx = one_tx.clone();
            cx.background_executor()
                .spawn(async move {
                    // libmpv is loaded only once there are videos to measure,
                    // and here: loading it takes the main thread tens of ms.
                    if !crate::mpv::can_load() {
                        return;
                    }
                    loop {
                        let next = queue.lock().unwrap_or_else(|e| e.into_inner()).pop_front();
                        let Some(e) = next else { return };
                        after_the_thumbnails(&e.path).await;
                        let d = probe_with_retry(
                            || {
                                crate::mpv::probe_duration(&e.path)
                                    .inspect_err(|err| {
                                        log::warn!("could not read the length of {}: {err:#}", e.path.display());
                                    })
                                    .ok()
                            },
                            || std::thread::sleep(PROBE_RETRY),
                        )
                        .ok_or_else(|| away(&e));
                        if one_tx.send((e, d)).await.is_err() {
                            return;
                        }
                    }
                })
                .detach();
        }
        drop(one_tx);
        // Saved and shown in batches: one transaction and one redraw for
        // what arrived in the last moment, not one per video.
        let (tx, rx) = async_channel::unbounded::<Vec<(Entry, Result<f64, bool>)>>();
        #[cfg(not(test))]
        let timer = cx.background_executor().clone();
        cx.background_executor()
            .spawn(async move {
                let conn = db::open(&path).ok();
                while let Ok(first) = one_rx.recv().await {
                    // Tests run on a clock that only moves when told to.
                    #[cfg(not(test))]
                    timer.timer(PROBE_BATCH).await;
                    let mut batch = vec![first];
                    while let Ok(more) = one_rx.try_recv() {
                        batch.push(more);
                    }
                    if let Some(c) = &conn {
                        let _ = c.execute_batch("BEGIN");
                        for (e, d) in batch.iter().filter(|(e, _)| crate::library::kept(e.id)) {
                            if let Ok(d) = d {
                                let _ = db::set_duration_if_unchanged(c, e, *d);
                            }
                        }
                        let _ = c.execute_batch("COMMIT");
                    }
                    if tx.send(batch).await.is_err() {
                        return;
                    }
                }
            })
            .detach();
        cx.spawn(async move |this, cx| {
            while let Ok(batch) = rx.recv().await {
                let alive = this.update(cx, |this, cx| this.apply_probes(batch, cx)).is_ok();
                if !alive {
                    return;
                }
            }
            let _ = this.update(cx, |this, cx| {
                this.reading.lengths = false;
                // Files that arrived while reading get their turn (libmpv
                // is loaded by now, or known to be missing).
                if crate::mpv::can_load() {
                    this.probe_durations(cx);
                }
            });
        })
        .detach();
    }

    /// Takes in the lengths read for `batch` (each video as it was when its
    /// read began), or where reading failed, whether it is away.
    pub(crate) fn apply_probes(&mut self, batch: Vec<(Entry, Result<f64, bool>)>, cx: &mut Context<Self>) {
        for (e, d) in batch {
            // Replaced while it was read (a copy heard of half written):
            // the answer is for the old file. The new one is read in turn.
            if self.lib.unchanged_with_id(&e).is_none() {
                log::info!("lengths: {} changed while read, answer {d:?} left out", e.path.display());
                continue;
            }
            log::info!("lengths: {} is {d:?}", e.path.display());
            match d {
                Ok(d) => self.lib.set_duration(e.id, d),
                Err(away) => self.reading.failed.note(Part::Length, &e, away),
            }
        }
        cx.notify();
    }

    /// Reads, in the background, when each picture not seen before was
    /// taken, a batch at a time, and keeps it in the database. Sorting by
    /// date taken picks the dates up as they come.
    pub(super) fn read_taken(&mut self, cx: &mut Context<Self>) {
        if self.reading.taken {
            return;
        }
        let mut todo = self.lib.without_taken();
        todo.retain(|e| !self.reading.failed.is_away(e));
        if todo.is_empty() {
            return;
        }
        self.reading.taken = true;
        let path = self.db_path.clone();
        cx.spawn(async move |this, cx| {
            // Sorted by date taken or with bursts, the grid is listed again at most
            // twice a second and once at the end. Every 256 dates, a large
            // folder being read sorted the whole library hundreds of times.
            const EVERY: Duration = Duration::from_millis(500);
            let mut sorted: Option<Instant> = None;
            let mut unsorted = false;
            for batch in todo.chunks(256).map(<[Entry]>::to_vec) {
                let read = read_and_keep_off(
                    cx,
                    &path,
                    batch,
                    |e| told(e, crate::camera::taken(&e.path), 0),
                    |conn, e, at| at.map_or(Ok(false), |at| db::set_taken_if_unchanged(conn, e, at)),
                )
                .await;
                let alive = this
                    .update(cx, |this, cx| {
                        // Read from the file as it was: a scan that found it
                        // edited since has the date read again.
                        for (e, at) in read {
                            // Written over since, it is read again as it is now.
                            if this.lib.unchanged_with_id(&e).is_none() {
                                continue;
                            }
                            let Some(at) = at else {
                                this.reading.failed.away.insert(e.id);
                                continue;
                            };
                            this.lib.taken.insert(e.id, at);
                            // One without a date changes nothing.
                            unsorted |= at != 0;
                        }
                        if unsorted && this.lists_by_taken() && sorted.is_none_or(|t| t.elapsed() >= EVERY) {
                            this.reshow();
                            sorted = Some(Instant::now());
                            unsorted = false;
                        }
                        cx.notify();
                    })
                    .is_ok();
                if !alive {
                    return;
                }
            }
            let _ = this.update(cx, |this, cx| {
                this.reading.taken = false;
                if unsorted && this.lists_by_taken() {
                    this.reshow();
                    cx.notify();
                }
                // Files that arrived while reading get their turn.
                this.read_taken(cx);
            });
        })
        .detach();
    }

    /// Whether the dates taken say what the grid lists, or in which order.
    fn lists_by_taken(&self) -> bool {
        self.sort == SortBy::Taken || self.settings.stack_bursts
    }

    /// Reads the prompts for the search, once something is searched for with
    /// the setting on. A start of rosier waits for none of it.
    ///
    /// Those kept in the database come first, then those of pictures not looked
    /// in yet, a batch at a time. The matches show as they come. With the
    /// setting off it deletes those kept, if that is still to be done. Only one
    /// of these runs at a time, and it calls this again at its end.
    pub(super) fn read_prompts(&mut self, cx: &mut Context<Self>) {
        if self.reading.prompts.is_some() || !self.loaded {
            return;
        }
        let on = self.settings.search_prompts;
        // Turned off and on again, those kept from before go first.
        if self.reading.prompts_to_forget && (!on || self.reading.prompts_turn.load(Relaxed) > 0) {
            return self.forget_prompts(cx);
        }
        if !on || !self.query.needs_prompts() {
            return;
        }
        let load = !std::mem::replace(&mut self.reading.prompts_loaded, true);
        // Those kept are taken first, and leave fewer to look in.
        let mut todo = if load { Vec::new() } else { self.prompts_to_read() };
        if !load && todo.is_empty() {
            return;
        }
        self.reading.prompts = Some(0);
        let turn = self.reading.prompts_turn.load(Relaxed);
        let turns = self.reading.prompts_turn.clone();
        let path = self.db_path.clone();
        cx.spawn(async move |this, cx| {
            if load {
                let path = path.clone();
                let kept = cx.background_executor().spawn(async move { db::prompts(&db::open(&path)?) }).await;
                todo = this
                    .update(cx, |this, cx| {
                        if this.reading.prompts_turn.load(Relaxed) != turn {
                            return Vec::new();
                        }
                        this.lib.take_prompts(kept.unwrap_or_default());
                        this.show_prompts_found(cx);
                        this.prompts_to_read()
                    })
                    .unwrap_or_default();
            }
            // As often as the dates taken are put in order.
            const EVERY: Duration = Duration::from_millis(500);
            let mut left = todo.len();
            let mut shown = Instant::now();
            for batch in todo.chunks(256) {
                let asked = this.update(cx, |this, cx| {
                    this.reading.prompts = Some(left);
                    cx.notify();
                    // In private mode nothing is kept, nor of a folder added
                    // in it.
                    let keep = |e: &Entry| !this.private && !this.in_private_source(&e.path);
                    (this.reading.prompts_turn.load(Relaxed) == turn)
                        .then(|| batch.iter().filter(|e| keep(e)).map(|e| e.id).collect())
                });
                let Ok(Some(keep)) = asked else { break };
                let keep: std::collections::HashSet<i64> = keep;
                let (path, batch, turns) = (path.clone(), batch.to_vec(), turns.clone());
                left -= batch.len();
                let keep_bg = keep.clone();
                let read = cx
                    .background_executor()
                    .spawn(async move { prompts_of(&path, batch, &keep_bg, || turns.load(Relaxed) == turn).await })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    if this.reading.prompts_turn.load(Relaxed) != turn {
                        return;
                    }
                    for (e, text) in read {
                        if this.lib.unchanged_with_id(&e).is_none() {
                            continue;
                        }
                        match text {
                            Some(folded) => {
                                if this.settings.auto_tag_nsfw
                                    && !folded.is_empty()
                                    && crate::nsfw::Matcher::new(&this.nsfw_tags).matches_folded(&folded)
                                {
                                    this.maybe_auto_flag_nsfw(e.id, keep.contains(&e.id), cx);
                                }
                                this.lib.prompts.insert(e.id, folded.into());
                            }
                            None => {
                                this.reading.failed.away.insert(e.id);
                            }
                        }
                    }
                    if shown.elapsed() >= EVERY {
                        this.show_prompts_found(cx);
                        shown = Instant::now();
                    }
                });
            }
            let _ = this.update(cx, |this, cx| {
                this.reading.prompts = None;
                this.show_prompts_found(cx);
                // Files that arrived while reading get their turn, or the
                // deletion that waited for this.
                this.read_prompts(cx);
            });
        })
        .detach();
    }

    /// The pictures to look in for a prompt. One that could not be opened waits
    /// until the library is read again.
    fn prompts_to_read(&self) -> Vec<Entry> {
        let mut todo = self.lib.without_prompt();
        todo.retain(|e| !self.reading.failed.is_away(e));
        todo
    }

    fn show_prompts_found(&mut self, cx: &mut Context<Self>) {
        if !self.query.is_empty() {
            // As in `list_sizes`, a picture made meanwhile is found now.
            let following = self.following();
            self.reshow();
            self.take_in_new(following, cx);
        }
        cx.notify();
    }

    /// Has the search look in prompts too, or no longer. The prompts kept go
    /// then.
    pub(crate) fn toggle_search_prompts(&mut self, cx: &mut Context<Self>) {
        self.settings.search_prompts ^= true;
        if !self.settings.search_prompts {
            self.reading.prompts_turn.fetch_add(1, Relaxed);
            self.reading.prompts_to_forget = true;
            self.reading.prompts_loaded = false;
            // At once, while a read under way or the database takes longer.
            self.lib.prompts = Default::default();
            self.show_prompts_found(cx);
        }
        self.read_prompts(cx);
        cx.notify();
    }

    /// Deletes the prompts kept, then goes on with what `read_prompts` has to
    /// do.
    fn forget_prompts(&mut self, cx: &mut Context<Self>) {
        self.reading.prompts = Some(0);
        self.reading.prompts_to_forget = false;
        let path = self.db_path.clone();
        cx.spawn(async move |this, cx| {
            let gone = cx.background_executor().spawn(async move { db::forget_prompts(&db::open(&path)?) }).await;
            let _ = this.update(cx, |this, cx| {
                this.reading.prompts = None;
                match gone {
                    Ok(()) => this.read_prompts(cx),
                    // Tried again the next time this is called, or at quit.
                    Err(e) => {
                        log::warn!("deleting the prompts kept: {e:#}");
                        this.reading.prompts_to_forget = true;
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Re-parses AI generation metadata for every supported item in the library,
    /// preserving user marks (favorites, ratings, nsfw, tags, hidden items).
    pub(crate) fn rebuild_all_metadata(&mut self, cx: &mut Context<Self>) {
        if self.rebuilding_meta.is_some() {
            return;
        }
        let turn = self.rebuild_turn.fetch_add(1, Relaxed) + 1;
        let turns = self.rebuild_turn.clone();
        let todo: Vec<Entry> = self
            .lib
            .entries
            .iter()
            .filter(|e| {
                crate::library::kept(e.id) && !self.in_private_source(&e.path) && crate::ai_meta::may_have(&e.path)
            })
            .cloned()
            .collect();
        let total = todo.len();
        self.rebuilding_meta = Some((0, total));
        self.browse_info = None;
        self.browse_info_reading = None;
        for p in &mut self.panes {
            p.info = None;
        }
        let path = self.db_path.clone();
        let ffprobe_fallback = self.settings.ffprobe_fallback;
        let store_workflow = self.settings.store_workflow;
        let search_prompts = self.settings.search_prompts;
        let auto_tag_nsfw = self.settings.auto_tag_nsfw;
        let nsfw_matcher = crate::nsfw::Matcher::new(&self.nsfw_tags);
        let debug = crate::debug_log::enabled();
        if debug {
            let (mut png, mut exif, mut video) = (0usize, 0usize, 0usize);
            for e in &todo {
                match crate::ai_meta::kind_of(&e.path) {
                    crate::ai_meta::ReadKind::Png => png += 1,
                    crate::ai_meta::ReadKind::Exif => exif += 1,
                    crate::ai_meta::ReadKind::Video => video += 1,
                    crate::ai_meta::ReadKind::Other => {}
                }
            }
            crate::debug_log::log_fmt(
                "rebuild",
                format_args!(
                    "start total={total} (png={png}, exif={exif}, video={video}) ffprobe_fallback={ffprobe_fallback} store_workflow={store_workflow} search_prompts={search_prompts} auto_tag_nsfw={auto_tag_nsfw}"
                ),
            );
        }
        cx.spawn(async move |this, cx| {
            let rebuild_start = debug.then(std::time::Instant::now);
            let db_path = path.clone();
            let clear_us = cx
                .background_executor()
                .spawn(async move {
                    let t0 = debug.then(std::time::Instant::now);
                    let conn = db::open(&db_path)?;
                    db::clear_all_ai_meta(&conn)?;
                    Ok::<u64, anyhow::Error>(t0.map_or(0, |s| s.elapsed().as_micros().try_into().unwrap_or(u64::MAX)))
                })
                .await
                .unwrap_or(0);
            if debug {
                crate::debug_log::log_fmt(
                    "rebuild",
                    format_args!("clear_all_ai_meta took {:.1}ms", clear_us as f64 / 1000.0),
                );
            }
            let mut totals = RebuildProfile { clear_us, ..Default::default() };
            let mut done = 0usize;
            let mut cancelled = false;
            for batch in todo.chunks(128).map(<[Entry]>::to_vec) {
                if turns.load(Relaxed) != turn {
                    cancelled = true;
                    break;
                }
                let db_path = path.clone();
                let batch_len = batch.len();
                let batch_matcher = nsfw_matcher.clone();
                let batch_wall_start = debug.then(std::time::Instant::now);
                let (read, batch_stats) = cx
                    .background_executor()
                    .spawn(async move {
                        let mut stats = BatchProfile::default();
                        let read_one = |e: Entry| {
                            if debug {
                                let (g, t) = crate::ai_meta::read_with_options_timed(&e.path, ffprobe_fallback);
                                (e, g, Some(t))
                            } else {
                                let g = crate::ai_meta::read_with_options(&e.path, ffprobe_fallback);
                                (e, g, None)
                            }
                        };
                        // Pictures are read side by side: most of the time goes to
                        // the disk and the inflating of the text. Videos are
                        // probed by one helper process, so they go one by one.
                        let (videos, others): (Vec<Entry>, Vec<Entry>) = batch
                            .into_iter()
                            .partition(|e| crate::ai_meta::kind_of(&e.path) == crate::ai_meta::ReadKind::Video);
                        let mut read: Vec<_> = match rebuild_pool() {
                            Some(pool) => {
                                use rayon::prelude::*;
                                pool.install(|| others.into_par_iter().map(read_one).collect())
                            }
                            None => others.into_iter().map(read_one).collect(),
                        };
                        read.extend(videos.into_iter().map(read_one));
                        let mut parsed: Vec<(Entry, Option<crate::ai_meta::Generation>)> = Vec::with_capacity(read.len());
                        for (e, g, t) in read {
                            if let Some(t) = t {
                                stats.record_read(&e, g.as_ref(), t);
                            }
                            parsed.push((e, g));
                        }
                        let open_t0 = debug.then(std::time::Instant::now);
                        if let Ok(conn) = db::open(&db_path) {
                            if let Some(s) = open_t0 {
                                stats.db_open_us += elapsed_us_u64(s);
                            }
                            if conn.execute_batch("BEGIN IMMEDIATE").is_ok() {
                                for (e, g) in &parsed {
                                    let t0 = debug.then(std::time::Instant::now);
                                    let _ = db::set_ai_meta_if_unchanged(&conn, e, g.as_ref(), store_workflow);
                                    if let Some(s) = t0 {
                                        stats.ai_meta_write_us += elapsed_us_u64(s);
                                    }
                                    if search_prompts && crate::ai_meta::may_have_image(&e.path) {
                                        let t0 = debug.then(std::time::Instant::now);
                                        let folded = g.as_ref().map_or_default(|m| crate::query::fold(&m.prompt));
                                        let _ = db::set_prompt_if_unchanged(&conn, e, &folded);
                                        if let Some(s) = t0 {
                                            stats.prompt_write_us += elapsed_us_u64(s);
                                        }
                                    }
                                    if auto_tag_nsfw && !batch_matcher.is_empty() {
                                        let t0 = debug.then(std::time::Instant::now);
                                        let matched = g
                                            .as_ref()
                                            .is_some_and(|m| batch_matcher.matches_prompt(&m.prompt));
                                        let _ = db::set_auto_nsfw(&conn, e.id, matched);
                                        if let Some(s) = t0 {
                                            stats.nsfw_write_us += elapsed_us_u64(s);
                                        }
                                    }
                                }
                                let t0 = debug.then(std::time::Instant::now);
                                let _ = conn.execute_batch("COMMIT");
                                if let Some(s) = t0 {
                                    stats.commit_us += elapsed_us_u64(s);
                                }
                            }
                        } else if let Some(s) = open_t0 {
                            stats.db_open_us += elapsed_us_u64(s);
                        }
                        (parsed, stats)
                    })
                    .await;
                done += batch_len;
                let ui_matcher = nsfw_matcher.clone();
                let mut ui_us = 0u64;
                let alive = this
                    .update(cx, |this, cx| {
                        let ui_t0 = debug.then(std::time::Instant::now);
                        if this.rebuild_turn.load(Relaxed) != turn {
                            return;
                        }
                        let mut changed_tiles = Vec::new();
                        for (e, g) in read {
                            if this.lib.unchanged_with_id(&e).is_none() {
                                continue;
                            }
                            this.lib.ai_meta.insert(e.id, crate::ai_meta::to_item_meta(g.as_ref()));
                            if auto_tag_nsfw && !ui_matcher.is_empty() {
                                let matched = g
                                    .as_ref()
                                    .is_some_and(|m| ui_matcher.matches_prompt(&m.prompt));
                                if this.lib.apply_auto_nsfw(e.id, matched)
                                    && let Some(i) = this.lib.find_id(e.id)
                                {
                                    changed_tiles.push(i);
                                }
                            }
                            if search_prompts && crate::ai_meta::may_have_image(&e.path) {
                                let folded = g.map_or_default(|m| crate::query::fold(&m.prompt));
                                this.lib.prompts.insert(e.id, folded.into_boxed_str());
                            }
                        }
                        if !changed_tiles.is_empty() {
                            this.invalidate_nsfw_tiles(&changed_tiles, cx);
                            if this.settings.hide_nsfw {
                                this.reshow();
                            }
                        }
                        this.rebuilding_meta = Some((done, total));
                        cx.notify();
                        if let Some(s) = ui_t0 {
                            ui_us = elapsed_us_u64(s);
                        }
                    })
                    .is_ok();
                if debug {
                    let wall_us = batch_wall_start.map_or(0, elapsed_us_u64);
                    let rate = if wall_us > 0 { batch_len as f64 / (wall_us as f64 / 1_000_000.0) } else { 0.0 };
                    crate::debug_log::log_fmt(
                        "rebuild",
                        format_args!(
                            "batch {done}/{total} wall={:.1}ms ({rate:.1} files/s) found={} empty={} comfy_nodes={} comfy_props={} | png_info={:.1}ms png_finish={:.1}ms exif={:.1}ms stealth={:.1}ms mpv={:.1}ms ffprobe={:.1}ms parse={:.1}ms | db_open={:.1}ms ai_write={:.1}ms prompt_write={:.1}ms nsfw_write={:.1}ms commit={:.1}ms ui={:.1}ms",
                            wall_us as f64 / 1000.0,
                            batch_stats.found,
                            batch_stats.empty,
                            batch_stats.comfy_nodes,
                            batch_stats.comfy_props,
                            batch_stats.png_info_us as f64 / 1000.0,
                            batch_stats.png_finish_us as f64 / 1000.0,
                            batch_stats.exif_us as f64 / 1000.0,
                            batch_stats.stealth_us as f64 / 1000.0,
                            batch_stats.video_mpv_us as f64 / 1000.0,
                            batch_stats.video_ffprobe_us as f64 / 1000.0,
                            batch_stats.parse_us as f64 / 1000.0,
                            batch_stats.db_open_us as f64 / 1000.0,
                            batch_stats.ai_meta_write_us as f64 / 1000.0,
                            batch_stats.prompt_write_us as f64 / 1000.0,
                            batch_stats.nsfw_write_us as f64 / 1000.0,
                            batch_stats.commit_us as f64 / 1000.0,
                            ui_us as f64 / 1000.0,
                        ),
                    );
                    totals.merge(batch_stats, ui_us);
                }
                if !alive {
                    return;
                }
            }
            if debug {
                let total_us = rebuild_start.map_or(0, elapsed_us_u64);
                totals.log_summary(done, total, total_us, cancelled);
            }
            let _ = this.update(cx, |this, cx| {
                if this.rebuild_turn.load(Relaxed) != turn {
                    return;
                }
                this.rebuilding_meta = None;
                this.flash_note(crate::i18n::tf("status.rebuild_done", &[("n", total.to_string())]), cx);
                if this.filter.has_node_rules() {
                    this.refresh_node_matches(cx);
                } else if !this.query.is_empty() || !this.filter.is_empty() {
                    this.reshow();
                }
                if this.inspector_visible {
                    this.read_browse_info(cx);
                }
                if this.show_info {
                    for ix in 0..this.panes.len() {
                        this.read_info(ix, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Re-evaluates automatic NSFW keyword flags across all non-manual items
    /// in the library. Manual NSFW (`1`) and manual SFW (`-1`) marks are never
    /// overwritten.
    pub(crate) fn reevaluate_nsfw(&mut self, cx: &mut Context<Self>) {
        if self.reevaluating_nsfw.is_some() {
            return;
        }
        let turn = self.reeval_nsfw_turn.fetch_add(1, Relaxed) + 1;
        let turns = self.reeval_nsfw_turn.clone();
        let todo: Vec<Entry> = self
            .lib
            .entries
            .iter()
            .filter(|e| {
                crate::library::kept(e.id)
                    && !self.in_private_source(&e.path)
                    && !self.lib.nsfw.get(&e.id).is_some_and(|s| s.is_manual())
            })
            .cloned()
            .collect();
        let total = todo.len();
        self.reevaluating_nsfw = Some((0, total));
        let path = self.db_path.clone();
        let matcher = crate::nsfw::Matcher::new(&self.nsfw_tags);
        cx.spawn(async move |this, cx| {
            let db_path = path.clone();
            let stored = cx
                .background_executor()
                .spawn(async move {
                    let conn = db::open(&db_path).ok()?;
                    db::stored_prompts_for_nsfw(&conn).ok()
                })
                .await
                .unwrap_or_default();
            let stored = Arc::new(stored);
            let mut done = 0usize;
            let mut flagged = 0usize;
            for batch in todo.chunks(128).map(<[Entry]>::to_vec) {
                if turns.load(Relaxed) != turn {
                    break;
                }
                let db_path = path.clone();
                let batch_len = batch.len();
                let matcher = matcher.clone();
                let stored = stored.clone();
                let results = cx
                    .background_executor()
                    .spawn(async move {
                        let out: Vec<(Entry, bool)> = batch
                            .into_iter()
                            .map(|e| {
                                let matched = if matcher.is_empty() {
                                    false
                                } else if let Some((raw, folded)) = stored.get(&e.id) {
                                    raw.as_deref().is_some_and(|p| matcher.matches_prompt(p))
                                        || folded.as_deref().is_some_and(|p| matcher.matches_folded(p))
                                } else if crate::ai_meta::may_have_image(&e.path) {
                                    crate::ai_meta::searched(&e.path).is_some_and(|p| matcher.matches_folded(&p))
                                } else {
                                    false
                                };
                                (e, matched)
                            })
                            .collect();
                        if let Ok(conn) = db::open(&db_path)
                            && conn.execute_batch("BEGIN IMMEDIATE").is_ok()
                        {
                            for (e, matched) in &out {
                                let _ = db::set_auto_nsfw(&conn, e.id, *matched);
                            }
                            let _ = conn.execute_batch("COMMIT");
                        }
                        out
                    })
                    .await;
                done += batch_len;
                let alive = this
                    .update(cx, |this, cx| {
                        if this.reeval_nsfw_turn.load(Relaxed) != turn {
                            return;
                        }
                        let mut changed_tiles = Vec::new();
                        for (e, matched) in results {
                            if matched {
                                flagged += 1;
                            }
                            if this.lib.unchanged_with_id(&e).is_some()
                                && this.lib.apply_auto_nsfw(e.id, matched)
                                && let Some(i) = this.lib.find_id(e.id)
                            {
                                changed_tiles.push(i);
                            }
                        }
                        if !changed_tiles.is_empty() {
                            this.invalidate_nsfw_tiles(&changed_tiles, cx);
                            if this.settings.hide_nsfw {
                                this.reshow();
                            }
                        }
                        this.reevaluating_nsfw = Some((done, total));
                        cx.notify();
                    })
                    .is_ok();
                if !alive {
                    return;
                }
            }
            let _ = this.update(cx, |this, cx| {
                if this.reeval_nsfw_turn.load(Relaxed) != turn {
                    return;
                }
                this.reevaluating_nsfw = None;
                this.flash_note(crate::i18n::tf("status.nsfw_eval_done", &[("n", flagged.to_string())]), cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Has the writer that quitting waits for delete the prompts, in case the
    /// background did not get to it.
    pub(crate) fn forget_prompts_at_quit(&mut self) {
        let turned_off = self.reading.prompts_turn.load(Relaxed) > 0;
        if (turned_off || self.reading.prompts_to_forget) && self.loaded && !self.settings.search_prompts {
            self.save(Mark::ForgetPrompts);
        }
    }

    /// Packs the justified rows again for shapes that came in, at most twice a
    /// second. A shape that comes sooner waits for the next turn.
    ///
    /// Thumbnails arriving one per frame each packed 200,000 tiles on the UI
    /// thread.
    pub(super) fn reflow_soon(&mut self, cx: &mut Context<Self>) {
        const EVERY: Duration = Duration::from_millis(500);
        let since = self.last_reflow.map_or(EVERY, |t| t.elapsed());
        if since >= EVERY {
            self.rows_dirty = true;
            self.reflow = true;
            return;
        }
        if std::mem::replace(&mut self.reflow_waiting, true) {
            return;
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(EVERY - since).await;
            let _ = this.update(cx, |this, cx| {
                this.reflow_waiting = false;
                this.rows_dirty = true;
                this.reflow = true;
                cx.notify();
            });
        })
        .detach();
    }

    /// Reads in the background the width and height of the pictures not
    /// measured yet, a batch at a time.
    ///
    /// It does so only while the grid is justified, so the square grid's index
    /// never waits on it. Each batch packs the rows again.
    pub(crate) fn read_shapes(&mut self, cx: &mut Context<Self>) {
        let filtered = self.orientation != crate::library::Orientation::All;
        if self.reading.shapes || !(self.justified || filtered) {
            return;
        }
        let mut todo = self.lib.without_shape();
        todo.retain(|e| !self.reading.failed.is_away(e));
        if todo.is_empty() {
            self.read_sizes(cx);
            return;
        }
        self.reading.shapes = true;
        let path = self.db_path.clone();
        cx.spawn(async move |this, cx| {
            // Packing 200,000 tiles again after every batch kept the UI
            // thread busy enough to double the time to the first screen:
            // at most twice a second, and once at the end.
            let batches = todo.len().div_ceil(512);
            let mut packed = Instant::now();
            let mut owed = false;
            for (n, batch) in todo.chunks(512).map(<[Entry]>::to_vec).enumerate() {
                let last = n + 1 == batches;
                let read = read_and_keep_off(
                    cx,
                    &path,
                    batch,
                    |e| told(e, thumb::header_shape(e), (0, 0)),
                    |conn, e, wh| wh.map_or(Ok(false), |wh| db::set_shape_if_unchanged(conn, e, wh)),
                )
                .await;
                let go_on = this
                    .update(cx, |this, cx| {
                        let mut moved = false;
                        for (e, wh) in read {
                            let Some(i) = this.lib.unchanged_with_id(&e) else { continue };
                            let Some(wh) = wh else {
                                this.reading.failed.away.insert(e.id);
                                continue;
                            };
                            let before = this.lib.shape(i);
                            // A thumbnail may have told it meanwhile.
                            this.lib
                                .shapes
                                .entry(e.id)
                                .and_modify(|v| {
                                    if wh.0 > 0 {
                                        *v = wh;
                                    }
                                })
                                .or_insert(wh);
                            moved |= (this.lib.shape(i) - before).abs() > 0.01;
                        }
                        this.list_sizes(false, cx);
                        // Packed again only when a tile changes shape: a
                        // batch of squares, or of headers that said
                        // nothing, leaves the rows as they are.
                        owed |= moved;
                        if owed && this.justified && (last || packed.elapsed() >= Duration::from_millis(500)) {
                            this.rows_dirty = true;
                            this.reflow = true;
                            owed = false;
                            packed = Instant::now();
                            cx.notify();
                        }
                        this.justified || this.orientation != crate::library::Orientation::All
                    })
                    .unwrap_or(false);
                if !go_on {
                    break;
                }
            }
            let _ = this.update(cx, |this, cx| {
                this.reading.shapes = false;
                this.list_sizes(true, cx);
                // Files that arrived while reading get their turn.
                this.read_shapes(cx);
            });
        })
        .detach();
    }

    /// Counts in the background the pages of books on screen whose tiles do not
    /// know them yet, and keeps the counts in the library database outside
    /// private mode.
    ///
    /// The archive's directory says it, except for a book inside a book, which
    /// may have to be read whole.
    pub(crate) fn count_pages(&mut self, cx: &mut Context<Self>) {
        if self.reading.pages {
            return;
        }
        let mut on_screen: Vec<usize> = self.thumbs.visible.iter().copied().collect();
        on_screen.sort_unstable();
        let todo: Vec<Entry> = on_screen
            .into_iter()
            .filter(|&i| self.lib.duration(i).is_none())
            .filter_map(|i| self.lib.entries.get(i))
            .filter(|e| e.kind == Kind::Book && self.reading.failed.to_read(Part::Pages, e))
            .take(PAGES_BATCH)
            .cloned()
            .collect();
        if todo.is_empty() {
            return;
        }
        self.reading.pages = true;
        let path = self.db_path.clone();
        let keep = !self.private;
        cx.spawn(async move |this, cx| {
            let counted = read_and_keep_off(
                cx,
                &path,
                todo,
                |e| crate::book::pages(&e.path).map(|pages| pages.len()).map_err(|_| away(e)),
                move |conn, e, n| match n {
                    Ok(n) if keep => db::set_duration_if_unchanged(conn, e, *n as f64),
                    _ => Ok(false),
                },
            )
            .await;
            let _ = this.update(cx, |this, cx| {
                this.reading.pages = false;
                for (e, n) in counted {
                    // Counted in the file as it was: a scan that found it
                    // edited since has it counted again.
                    if this.lib.unchanged_with_id(&e).is_none() {
                        continue;
                    }
                    match n {
                        Ok(n) => this.lib.watch.entry(e.id).or_default().duration = Some(n as f64),
                        Err(away) => this.reading.failed.note(Part::Pages, &e, away),
                    }
                }
                // The next books on screen are counted after the redraw.
                cx.notify();
            });
        })
        .detach();
    }

    /// Reads, for the orientation filter, the shape of the files it could let
    /// through that no header told it of, videos and books among them. It is
    /// kept, so each is read once.
    ///
    /// Threads of its own do it. Opening a file can take seconds, and what is
    /// saved as rosier quits waits for the shared ones.
    pub(crate) fn read_sizes(&mut self, cx: &mut Context<Self>) {
        // Another filter asks for other files.
        if let Some((kind, stop)) = &self.reading.size_reader {
            if *kind == self.kind && self.orientation != crate::library::Orientation::All {
                return;
            }
            stop.store(true, Relaxed);
            self.reading.size_reader = None;
            self.reading.sizes = None;
        }
        if self.orientation == crate::library::Orientation::All {
            return;
        }
        let mut todo = self.lib.without_size(self.kind);
        todo.retain(|e| self.reading.failed.to_read(Part::Size, e));
        if todo.is_empty() {
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        self.reading.size_reader = Some((self.kind, stop.clone()));
        let mut left = todo.len();
        self.reading.sizes = Some(left);
        let queue = Arc::new(std::sync::Mutex::new(std::collections::VecDeque::from(todo)));
        // What could not be read says whether the file is away.
        let (tx, rx) = async_channel::unbounded::<(Entry, Result<(u32, u32), bool>)>();
        for _ in 0..PROBE_WORKERS {
            let (queue, tx, stop) = (queue.clone(), tx.clone(), stop.clone());
            std::thread::spawn(move || {
                while !stop.load(Relaxed) {
                    let next = queue.lock().unwrap_or_else(|e| e.into_inner()).pop_front();
                    let Some(e) = next else { return };
                    let wh = thumb::decoded_shape(&e).map_err(|_| away(&e));
                    if tx.send_blocking((e, wh)).is_err() {
                        return;
                    }
                }
            });
        }
        drop(tx);
        let path = self.db_path.clone();
        cx.spawn(async move |this, cx| {
            while let Ok(first) = rx.recv().await {
                let mut values = vec![first];
                while values.len() < 256
                    && let Ok(more) = rx.try_recv()
                {
                    values.push(more);
                }
                left -= values.len();
                let path = path.clone();
                let values = cx
                    .background_executor()
                    .spawn(async move {
                        keep_values(&path, &values, |conn, e, wh: &Result<(u32, u32), bool>| {
                            wh.map_or(Ok(false), |wh| db::set_shape_if_unchanged(conn, e, wh))
                        });
                        values
                    })
                    .await;
                let go_on = this.update(cx, |this, cx| {
                    for (e, wh) in values {
                        // Written over since, it is read again as it is now.
                        if this.lib.unchanged_with_id(&e).is_none() {
                            continue;
                        }
                        match wh {
                            Ok(wh) => _ = this.lib.shapes.insert(e.id, wh),
                            Err(away) => this.reading.failed.note(Part::Size, &e, away),
                        }
                    }
                    if stop.load(Relaxed) {
                        return false;
                    }
                    this.reading.sizes = Some(left);
                    this.list_sizes(false, cx);
                    cx.notify();
                    true
                });
                if !go_on.unwrap_or(false) {
                    return;
                }
            }
            let _ = this.update(cx, |this, cx| {
                if stop.load(Relaxed) {
                    return;
                }
                this.reading.size_reader = None;
                this.reading.sizes = None;
                this.list_sizes(true, cx);
                // Files that arrived while reading get their turn.
                this.read_shapes(cx);
            });
        })
        .detach();
    }

    /// Lists again what the orientation filter lets through, as shapes come in,
    /// at most twice a second but for the last. In a library where that takes long
    /// it is a tenth of the time at most.
    pub(crate) fn list_sizes(&mut self, last: bool, cx: &mut Context<Self>) {
        const EVERY: Duration = Duration::from_millis(500);
        if self.orientation == crate::library::Orientation::All {
            return;
        }
        if last || self.reading.sizes_listed.is_none_or(|(at, wait)| at.elapsed() >= wait) {
            let began = Instant::now();
            // A file that came is let through now that its shape is known.
            let following = self.following();
            // Still on the first file, it stays on the first as others come in
            // before it. That is where a new list starts.
            if self.selected == self.shown.first().copied() {
                self.recompute_shown();
                self.selected = self.shown.first().copied();
            } else {
                self.reshow();
            }
            self.take_in_new(following, cx);
            self.reading.sizes_listed = Some((Instant::now(), EVERY.max(began.elapsed() * 9)));
            cx.notify();
        }
    }
}

const SLOW_FILE_US: u64 = 100_000;
const TOP_SLOW_LIMIT: usize = 10;

fn elapsed_us_u64(start: std::time::Instant) -> u64 {
    start.elapsed().as_micros().try_into().unwrap_or(u64::MAX)
}

fn format_stages(t: crate::ai_meta::ReadTiming) -> String {
    let mut parts = Vec::new();
    for (name, us) in [
        ("png_info", t.png_info_us),
        ("png_finish", t.png_finish_us),
        ("exif", t.exif_us),
        ("stealth", t.stealth_us),
        ("mpv", t.video_mpv_us),
        ("ffprobe", t.video_ffprobe_us),
        ("parse", t.parse_us),
    ] {
        if us > 0 {
            parts.push(format!("{name}={:.1}ms", us as f64 / 1000.0));
        }
    }
    if parts.is_empty() { "none".into() } else { parts.join(" ") }
}

/// The threads that read the metadata of a library. Half the cores, at most
/// six: the disk is the limit before the processor is, and the pictures being
/// shown need the rest.
fn rebuild_pool() -> Option<&'static rayon::ThreadPool> {
    static POOL: std::sync::OnceLock<Option<rayon::ThreadPool>> = std::sync::OnceLock::new();
    POOL.get_or_init(|| {
        let cores = std::thread::available_parallelism().map_or(2, std::num::NonZero::get);
        rayon::ThreadPoolBuilder::new()
            .num_threads((cores / 2).clamp(2, 6))
            .thread_name(|i| format!("rosier-meta-{i}"))
            .build()
            .ok()
    })
    .as_ref()
}

#[derive(Clone)]
struct SlowFile {
    path: std::path::PathBuf,
    size: u64,
    timing: crate::ai_meta::ReadTiming,
}

#[derive(Default)]
struct BatchProfile {
    found: usize,
    empty: usize,
    comfy_nodes: usize,
    comfy_props: usize,
    png_info_us: u64,
    png_finish_us: u64,
    exif_us: u64,
    stealth_us: u64,
    video_mpv_us: u64,
    video_ffprobe_us: u64,
    parse_us: u64,
    db_open_us: u64,
    ai_meta_write_us: u64,
    prompt_write_us: u64,
    nsfw_write_us: u64,
    commit_us: u64,
    sources: [usize; 7],
    top_slow: Vec<SlowFile>,
}

fn source_index(source: crate::ai_meta::ReadSource) -> usize {
    match source {
        crate::ai_meta::ReadSource::None => 0,
        crate::ai_meta::ReadSource::PngText => 1,
        crate::ai_meta::ReadSource::PngExif => 2,
        crate::ai_meta::ReadSource::PngStealth => 3,
        crate::ai_meta::ReadSource::Exif => 4,
        crate::ai_meta::ReadSource::VideoMpv => 5,
        crate::ai_meta::ReadSource::VideoFfprobe => 6,
    }
}

fn push_top_slow(top: &mut Vec<SlowFile>, candidate: SlowFile) {
    if top.len() >= TOP_SLOW_LIMIT && top.last().is_some_and(|last| last.timing.total_us >= candidate.timing.total_us) {
        return;
    }
    top.push(candidate);
    top.sort_by_key(|a| std::cmp::Reverse(a.timing.total_us));
    top.truncate(TOP_SLOW_LIMIT);
}

impl BatchProfile {
    fn record_read(&mut self, entry: &Entry, g: Option<&crate::ai_meta::Generation>, t: crate::ai_meta::ReadTiming) {
        if let Some(m) = g {
            self.found += 1;
            self.comfy_nodes += m.nodes.len();
            self.comfy_props += m.nodes.iter().map(|n| n.properties.len()).sum::<usize>();
        } else {
            self.empty += 1;
        }
        self.png_info_us += t.png_info_us;
        self.png_finish_us += t.png_finish_us;
        self.exif_us += t.exif_us;
        self.stealth_us += t.stealth_us;
        self.video_mpv_us += t.video_mpv_us;
        self.video_ffprobe_us += t.video_ffprobe_us;
        self.parse_us += t.parse_us;
        self.sources[source_index(t.source)] += 1;
        if t.total_us >= SLOW_FILE_US {
            crate::debug_log::log_fmt(
                "rebuild-slow",
                format_args!(
                    "total={:.1}ms size={} kind={} source={} stages=[{}] path={}",
                    t.total_us as f64 / 1000.0,
                    entry.size,
                    t.kind.as_str(),
                    t.source.as_str(),
                    format_stages(t),
                    entry.path.display(),
                ),
            );
        }
        push_top_slow(&mut self.top_slow, SlowFile { path: entry.path.clone(), size: entry.size, timing: t });
    }
}

#[derive(Default)]
struct RebuildProfile {
    clear_us: u64,
    found: usize,
    empty: usize,
    comfy_nodes: usize,
    comfy_props: usize,
    png_info_us: u64,
    png_finish_us: u64,
    exif_us: u64,
    stealth_us: u64,
    video_mpv_us: u64,
    video_ffprobe_us: u64,
    parse_us: u64,
    db_open_us: u64,
    ai_meta_write_us: u64,
    prompt_write_us: u64,
    nsfw_write_us: u64,
    commit_us: u64,
    ui_us: u64,
    sources: [usize; 7],
    top_slow: Vec<SlowFile>,
}

impl RebuildProfile {
    fn merge(&mut self, batch: BatchProfile, ui_us: u64) {
        self.found += batch.found;
        self.empty += batch.empty;
        self.comfy_nodes += batch.comfy_nodes;
        self.comfy_props += batch.comfy_props;
        self.png_info_us += batch.png_info_us;
        self.png_finish_us += batch.png_finish_us;
        self.exif_us += batch.exif_us;
        self.stealth_us += batch.stealth_us;
        self.video_mpv_us += batch.video_mpv_us;
        self.video_ffprobe_us += batch.video_ffprobe_us;
        self.parse_us += batch.parse_us;
        self.db_open_us += batch.db_open_us;
        self.ai_meta_write_us += batch.ai_meta_write_us;
        self.prompt_write_us += batch.prompt_write_us;
        self.nsfw_write_us += batch.nsfw_write_us;
        self.commit_us += batch.commit_us;
        self.ui_us += ui_us;
        for (dst, src) in self.sources.iter_mut().zip(batch.sources) {
            *dst += src;
        }
        for slow in batch.top_slow {
            push_top_slow(&mut self.top_slow, slow);
        }
    }

    fn log_summary(&self, done: usize, total: usize, total_us: u64, cancelled: bool) {
        let rate = if total_us > 0 { done as f64 / (total_us as f64 / 1_000_000.0) } else { 0.0 };
        let pct = |us: u64| if total_us > 0 { us as f64 * 100.0 / total_us as f64 } else { 0.0 };
        crate::debug_log::log_fmt(
            "rebuild",
            format_args!(
                "done {done}/{total} cancelled={cancelled} total={:.1}ms ({rate:.1} files/s) found={} empty={} comfy_nodes={} comfy_props={}",
                total_us as f64 / 1000.0,
                self.found,
                self.empty,
                self.comfy_nodes,
                self.comfy_props,
            ),
        );
        crate::debug_log::log_fmt(
            "rebuild",
            format_args!(
                "totals: clear_db={:.1}ms ({:.1}%) png_info={:.1}ms ({:.1}%) png_finish={:.1}ms ({:.1}%) exif={:.1}ms ({:.1}%) stealth={:.1}ms ({:.1}%) mpv={:.1}ms ({:.1}%) ffprobe={:.1}ms ({:.1}%) parse={:.1}ms ({:.1}%) db_open={:.1}ms ({:.1}%) ai_write={:.1}ms ({:.1}%) prompt_write={:.1}ms ({:.1}%) nsfw_write={:.1}ms ({:.1}%) commit={:.1}ms ({:.1}%) ui={:.1}ms ({:.1}%)",
                self.clear_us as f64 / 1000.0,
                pct(self.clear_us),
                self.png_info_us as f64 / 1000.0,
                pct(self.png_info_us),
                self.png_finish_us as f64 / 1000.0,
                pct(self.png_finish_us),
                self.exif_us as f64 / 1000.0,
                pct(self.exif_us),
                self.stealth_us as f64 / 1000.0,
                pct(self.stealth_us),
                self.video_mpv_us as f64 / 1000.0,
                pct(self.video_mpv_us),
                self.video_ffprobe_us as f64 / 1000.0,
                pct(self.video_ffprobe_us),
                self.parse_us as f64 / 1000.0,
                pct(self.parse_us),
                self.db_open_us as f64 / 1000.0,
                pct(self.db_open_us),
                self.ai_meta_write_us as f64 / 1000.0,
                pct(self.ai_meta_write_us),
                self.prompt_write_us as f64 / 1000.0,
                pct(self.prompt_write_us),
                self.nsfw_write_us as f64 / 1000.0,
                pct(self.nsfw_write_us),
                self.commit_us as f64 / 1000.0,
                pct(self.commit_us),
                self.ui_us as f64 / 1000.0,
                pct(self.ui_us),
            ),
        );
        crate::debug_log::log_fmt(
            "rebuild",
            format_args!(
                "sources: none={} png_text={} png_exif={} png_stealth={} exif={} video_mpv={} video_ffprobe={}",
                self.sources[0],
                self.sources[1],
                self.sources[2],
                self.sources[3],
                self.sources[4],
                self.sources[5],
                self.sources[6],
            ),
        );
        for (idx, slow) in self.top_slow.iter().enumerate() {
            crate::debug_log::log_fmt(
                "rebuild-top",
                format_args!(
                    "#{rank} total={:.1}ms size={} kind={} source={} stages=[{}] path={}",
                    slow.timing.total_us as f64 / 1000.0,
                    slow.size,
                    slow.timing.kind.as_str(),
                    slow.timing.source.as_str(),
                    format_stages(slow.timing),
                    slow.path.display(),
                    rank = idx + 1,
                ),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::{Failed, Kind, Part, db, probe_with_retry, prompts_of};

    /// A file that opened and said nothing is read again once it changes, also
    /// when another rosier found that. One away is, once the library is.
    #[test]
    fn what_could_not_be_read_is_tried_again_in_its_time() {
        let file = |mtime| crate::library::tests::entry(1, "/a/1.mp4", Kind::Video, 5, mtime);
        let (old, new) = (file(1), file(2));
        let mut failed = Failed::default();
        failed.note(Part::Length, &old, false);
        assert!(!failed.to_read(Part::Length, &old));
        assert!(failed.to_read(Part::Size, &old) && failed.to_read(Part::Length, &new));
        assert!(!failed.try_away_again() && !failed.to_read(Part::Length, &old));
        failed.note(Part::Length, &new, true);
        assert!(!failed.to_read(Part::Length, &new) && !failed.to_read(Part::Size, &new));
        assert!(failed.try_away_again() && failed.to_read(Part::Length, &new));
    }

    #[test]
    fn a_batch_read_before_the_search_in_prompts_went_off_is_not_kept() {
        let dir = crate::test_dir::TempDir::new("prompts-late");
        let picture = dir.join("fox.png");
        std::fs::write(&picture, include_bytes!("../../tests/screens/ai/generated.png")).unwrap();
        let path = dir.join("rosier.db");
        let mut conn = db::open(&path).unwrap();
        db::add_source(&conn, &dir).unwrap();
        let src = db::sources(&conn).unwrap().remove(0);
        db::sync_source(&mut conn, &src).unwrap();
        let entries = db::present_items(&conn).unwrap();
        let keep = entries.iter().map(|e| e.id).collect();
        for (wanted, kept) in [(false, 0), (true, 1)] {
            let read = gpui::block_on(prompts_of(&path, entries.clone(), &keep, || wanted));
            assert!(read[0].1.as_deref().is_some_and(|t| t.contains("lighthouse")), "read all the same");
            assert_eq!(db::prompts(&conn).unwrap().len(), kept);
        }
        // Between that look and the write, nobody else deletes.
        db::forget_prompts(&conn).unwrap();
        conn.busy_timeout(std::time::Duration::ZERO).unwrap();
        gpui::block_on(prompts_of(&path, entries, &keep, || {
            assert!(db::forget_prompts(&conn).is_err(), "it has to wait");
            true
        }));
        db::forget_prompts(&conn).unwrap();
        assert!(db::prompts(&conn).unwrap().is_empty());
    }

    #[test]
    fn a_failed_length_read_is_tried_once_more_after_a_pause() {
        let calls = Cell::new(0);
        let paused = Cell::new(false);
        let d = probe_with_retry(
            || {
                calls.set(calls.get() + 1);
                (calls.get() > 1).then_some(1.5)
            },
            || paused.set(true),
        );
        assert_eq!(d, Some(1.5));
        assert_eq!(calls.get(), 2);
        assert!(paused.get());
    }

    #[test]
    fn a_read_that_works_is_not_repeated_and_two_failures_give_up() {
        let calls = Cell::new(0);
        let d = probe_with_retry(
            || {
                calls.set(calls.get() + 1);
                Some(2.0)
            },
            || panic!("no pause after a read that worked"),
        );
        assert_eq!((d, calls.get()), (Some(2.0), 1));

        calls.set(0);
        let d = probe_with_retry(
            || {
                calls.set(calls.get() + 1);
                None
            },
            || {},
        );
        assert_eq!((d, calls.get()), (None, 2));
    }
}
