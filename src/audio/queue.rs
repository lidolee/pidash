//! Queue logic: preloading, preview, plan changes, shuffle and jumps.

use std::path::{Path, PathBuf};
use std::time::Duration;

use super::state::UPCOMING_MAX;

/// Index of the queue entry to remove: `index` if `file` is there, otherwise the first entry with
/// that name.
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
pub fn queue_remove_index(queue: &[PathBuf], index: usize, file: &str) -> Option<usize> {
    if queue.get(index).is_some_and(|p| name_of(p) == file) {
        return Some(index);
    }
    queue.iter().position(|p| name_of(p) == file)
}

/// The next track enters the sink only this shortly before the end of the current one: gapless, but
/// "up next" can still be changed until then.
pub const PRELOAD_BEFORE_END: Duration = Duration::from_secs(12);

/// Should another track go into the sink now?
/// - empty sink: yes (except for "stop after this track", which the caller checks)
/// - already two tracks: no
/// - one track: only `PRELOAD_BEFORE_END` before its end; at once if its duration is unknown; never
///   with "stop after this track"
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
pub fn wants_preload(
    sink_len: usize,
    front_dur: Option<Duration>,
    pos: Duration,
    stop_after: bool,
) -> bool {
    match sink_len {
        0 => true,
        1 => {
            if stop_after {
                return false;
            }
            match front_dur {
                None => true,
                Some(d) => d.saturating_sub(pos) <= PRELOAD_BEFORE_END,
            }
        }
        _ => false,
    }
}

/// "Up next" preview, as file name and "from the user's queue": preloaded tracks (and the target of
/// a jump about to be loaded), then the user's queue, then the playlist from `qidx` (with repeat and without shuffle it then starts over; with
/// shuffle the list is reshuffled on wraparound, so the order is still open). Lazy, because the
/// engine compares it on every tick and a playlist can be long.
///
/// A preloaded track counts as the playlist's even if it came from the queue: it has left the queue
/// and cannot be removed from there any more.
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
pub fn upcoming<'a>(
    preloaded: impl Iterator<Item = &'a str>,
    user_queue: impl Iterator<Item = &'a PathBuf>,
    queue: &'a [PathBuf],
    qidx: usize,
    looping: bool,
    shuffle: bool,
) -> impl Iterator<Item = (&'a str, bool)> {
    let (done, rest) = queue.split_at(qidx.min(queue.len()));
    let again = if looping && !shuffle { done } else { &[] };
    preloaded
        .map(|name| (name, false))
        .chain(user_queue.map(|p| (name_of(p), true)))
        .chain(rest.iter().chain(again).map(|p| (name_of(p), false)))
        .take(UPCOMING_MAX)
}

/// File name of an entry: unique within a collection (`<yt_id>.mp3`).
pub(super) fn name_of(p: &Path) -> &str {
    p.file_name().and_then(|s| s.to_str()).unwrap_or("")
}

/// How a new [`AmbientPlan`] relates to the one being played. EVERY change only bumps `version`;
/// the distinction is made here, so that merely appending (finished download, new track from the
/// extension) does NOT interrupt the current track.
#[derive(Debug, PartialEq, Eq)]
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
pub enum PlanChange {
    /// Nothing relevant changed (same source, files and shuffle), e.g. saving the settings wrote
    /// the same plan again. The engine ignores it and keeps playing.
    None,
    /// Only appended: same source and shuffle, and the current plan files are a proper prefix of
    /// the new ones. The engine extends the end of the queue without touching the current track,
    /// `qidx`, the sink or "now playing".
    Append(Vec<PathBuf>),
    /// ONLY shuffle was toggled (same source, same files): the current track plays on and just the
    /// order after it is rebuilt ([`reshuffle_queue`]). Sink and "now playing" stay untouched.
    Reshuffle,
    /// Same source and shuffle, but tracks were removed or reordered: the current track plays ON.
    /// [`requeue_plan`] decides what happens to the sink and the queue.
    Requeue,
    /// Source changed, or shuffle AND files changed together: the queue is rebuilt from scratch.
    Reset,
}

/// Classifies the transition from the plan being played (`cur_*` plus the **unshuffled**
/// `cur_plan_files` the running queue was built from) to a new plan.
///
/// This relies on appending being **prefix-stable**: [`crate::db::try_tracks_for`] sorts by
/// `position IS NULL, position, id`, and a sync writes dense positions `0..n-1` with the new
/// tracks at the end. Appending therefore gives `new == cur ++ tail`;
/// reordering and removing break the prefix and become [`PlanChange::Requeue`].
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
pub fn classify_plan_change(
    cur_source: &str,
    cur_shuffle: bool,
    cur_plan_files: &[PathBuf],
    new_source: &str,
    new_shuffle: bool,
    new_files: &[PathBuf],
) -> PlanChange {
    if new_source != cur_source {
        return PlanChange::Reset;
    }
    if new_shuffle != cur_shuffle {
        // Only the shuffle switch: play on instead of starting over. If the files change too, a
        // clean reset is used.
        return if new_files == cur_plan_files {
            PlanChange::Reshuffle
        } else {
            PlanChange::Reset
        };
    }
    if new_files == cur_plan_files {
        return PlanChange::None;
    }
    if new_files.len() > cur_plan_files.len() && new_files.starts_with(cur_plan_files) {
        return PlanChange::Append(new_files[cur_plan_files.len()..].to_vec());
    }
    PlanChange::Requeue
}

/// A track in the sink: the one that plays or a preloaded one.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
pub struct Buffered {
    /// The source that was active when it was loaded.
    pub source: String,
    pub path: PathBuf,
    /// If the decoder knows it. Used to preload shortly before the end ([`wants_preload`]).
    pub duration: Option<Duration>,
    /// From the user's queue: a change of the playlist does not concern it, and it says nothing
    /// about how far the playlist has got.
    pub queued: bool,
}

#[cfg_attr(not(feature = "audio"), allow(dead_code))]
impl Buffered {
    pub fn name(&self) -> &str {
        name_of(&self.path)
    }
}

/// What the engine does with the sink on [`PlanChange::Requeue`].
#[derive(Debug, PartialEq, Eq)]
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
pub enum SinkAction {
    /// Nothing in the sink was removed from the plan: it stays untouched, only the order after it
    /// changes. Gapless.
    Keep,
    /// The current track stays, but the preloaded next one was removed. rodio cannot remove a
    /// single buffered track, so: clear the sink, append the current track again and seek to the
    /// old position (`try_seek`, as with the prayer sink).
    ResumeCurrent,
    /// The current track itself was removed: clear the sink and continue with its successor (not
    /// from the start of the playlist).
    Advance,
}

/// How far the playlist has got: the running queue, the index of the next entry, and the tracks in
/// the sink (current one first).
#[derive(Clone, Copy)]
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
pub struct Progress<'a> {
    pub queue: &'a [PathBuf],
    pub qidx: usize,
    pub buffered: &'a [Buffered],
    /// A track that was picked but is not loaded yet, e.g. the one to resume after a restart in
    /// the paused state: it stays the next one as long as it is in the plan.
    pub target: Option<&'a Path>,
}

#[cfg_attr(not(feature = "audio"), allow(dead_code))]
impl<'a> Progress<'a> {
    /// The playlist's tracks in the sink; those from the user's queue do not count.
    fn own_tracks(&self) -> impl DoubleEndedIterator<Item = &'a str> {
        let own = self.buffered.iter().filter(|b| !b.queued);
        own.map(Buffered::name)
    }

    /// The last track the playlist has given to the sink, even if it is over and a track from the
    /// user's queue plays.
    fn last(&self) -> Option<&'a str> {
        let given = self.qidx.checked_sub(1).and_then(|i| self.queue.get(i));
        self.own_tracks().next_back().or(given.map(|p| name_of(p)))
    }

    /// Index in the new queue `base` at which the playlist continues after `track`. If that was
    /// removed, with the first of its old successors that is still there, else from the start.
    fn continue_after(&self, track: Option<&str>, base: &[PathBuf]) -> usize {
        let at = |n: &str| base.iter().position(|f| name_of(f) == n);
        let Some(track) = track else { return 0 };
        if let Some(i) = at(track) {
            return i + 1;
        }
        let mut old = self.queue.iter().map(|p| name_of(p));
        let _ = old.find(|n| *n == track);
        old.find_map(at).unwrap_or(0)
    }

    /// Index of the picked track ([`Progress::target`]) in the new queue `base`.
    fn target_in(&self, base: &[PathBuf]) -> Option<usize> {
        let want = name_of(self.target?);
        base.iter().position(|f| name_of(f) == want)
    }
}

/// New queue after removing or reordering tracks, WITHOUT restarting the current one.
/// - `files`: the new, UNSHUFFLED plan files; `was`: the queue so far (in shuffled order if shuffle
///   is on).
/// - Shuffle off: continues after the last track of the playlist in the NEW plan order, so drag and
///   drop takes effect at once.
/// - Shuffle on: the current shuffled order stays (without the removed tracks, new ones at the
///   end); deleting a track is no reason to reshuffle.
///
/// - A track that was picked but is not loaded yet ([`Progress::target`]) stays the next one; if it
///   was removed, the playlist continues as above.
///
/// Returns `(queue, qidx, action)`; `queue[qidx]` is the next track of the playlist to enter the
/// sink (for `ResumeCurrent` AFTER the current one has been appended again).
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
pub fn requeue_plan(
    files: &[PathBuf],
    was: Progress,
    shuffle: bool,
) -> (Vec<PathBuf>, usize, SinkAction) {
    let in_new = |n: &str| files.iter().any(|f| name_of(f) == n);
    let base = if shuffle {
        let mut b: Vec<PathBuf> = Vec::with_capacity(files.len());
        for n in was.queue.iter().chain(files).map(|f| name_of(f)) {
            // Take the path from the NEW plan, which is authoritative.
            let path = files.iter().find(|f| name_of(f) == n);
            if let Some(path) = path.filter(|p| !b.contains(p)) {
                b.push(path.clone());
            }
        }
        b
    } else {
        files.to_vec()
    };
    let removed = |b: &Buffered| !b.queued && !in_new(b.name());
    let (action, last) = match was.buffered {
        [current, ..] if removed(current) => (SinkAction::Advance, Some(current.name())),
        [current, preloaded @ ..] if preloaded.iter().any(removed) => {
            let own = (!current.queued).then(|| current.name());
            (SinkAction::ResumeCurrent, own.or(was.last()))
        }
        _ => (SinkAction::Keep, was.last()),
    };
    let qidx = was
        .target_in(&base)
        .unwrap_or_else(|| was.continue_after(last, &base));
    (base, qidx, action)
}

/// New queue after toggling only shuffle, WITHOUT interrupting the current track. Returns `(queue,
/// qidx)`; `qidx` points to the next entry that is NOT buffered yet.
/// - Shuffle off: plan order, continuing right AFTER the last track of the playlist (unknown: from
///   the start).
/// - Shuffle on: the playlist's buffered tracks first (so they are included in later rounds), the
///   rest shuffled; continues with the rest.
///
/// A track that was picked but is not loaded yet ([`Progress::target`]) stays the next one, as
/// after [`jump_queue`].
///
/// `mix` is the shuffler (engine: `shuffle_vec`, tests: deterministic).
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
pub fn reshuffle_queue(
    files: &[PathBuf],
    was: Progress,
    shuffle: bool,
    mut mix: impl FnMut(&mut [PathBuf]),
) -> (Vec<PathBuf>, usize) {
    if let Some(kept) = was
        .target
        .and_then(|t| jump_queue(files, t, shuffle, &mut mix))
    {
        return kept;
    }
    if !shuffle {
        return (files.to_vec(), was.continue_after(was.last(), files));
    }
    let mut head: Vec<PathBuf> = was
        .own_tracks()
        .filter_map(|b| files.iter().find(|f| name_of(f) == b).cloned())
        .collect();
    let mut rest: Vec<PathBuf> = files
        .iter()
        .filter(|f| !head.contains(f))
        .cloned()
        .collect();
    mix(&mut rest);
    let qidx = head.len();
    head.append(&mut rest);
    (head, qidx)
}

/// Next track of the playlist; `qidx` moves on. At the end of the list: with repeat start over
/// (reshuffled if shuffle is on), otherwise `None`, so the queue runs out and playback stops. `mix`
/// as in [`reshuffle_queue`].
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
pub fn next_in_queue(
    queue: &mut [PathBuf],
    qidx: &mut usize,
    looping: bool,
    shuffle: bool,
    mix: impl FnOnce(&mut [PathBuf]),
) -> Option<PathBuf> {
    if *qidx >= queue.len() {
        if !looping {
            return None;
        }
        *qidx = 0;
        if shuffle {
            mix(queue);
        }
    }
    let path = queue.get(*qidx)?.clone();
    *qidx += 1;
    Some(path)
}

/// File name of a plan entry (key for comparing jump targets: unique within a collection,
/// `<yt_id>.mp3`).
fn plan_name(p: &Path) -> Option<&std::ffi::OsStr> {
    p.file_name()
}

/// New queue for "play this track". `files` = the UNSHUFFLED plan files. Returns `(queue, qidx)`
/// with `queue[qidx]` = the target, or `None` if it is not in the plan.
/// - Shuffle off: plan order, continuing FROM the target (with repeat, starting over at the end).
/// - Shuffle on: target first, the rest shuffled after it.
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
pub fn jump_queue(
    files: &[PathBuf],
    target: &Path,
    shuffle: bool,
    mut mix: impl FnMut(&mut [PathBuf]),
) -> Option<(Vec<PathBuf>, usize)> {
    let want = plan_name(target)?;
    let pos = files.iter().position(|f| plan_name(f) == Some(want))?;
    if !shuffle {
        return Some((files.to_vec(), pos));
    }
    let mut rest: Vec<PathBuf> = files
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != pos)
        .map(|(_, f)| f.clone())
        .collect();
    mix(&mut rest);
    let mut queue = Vec::with_capacity(files.len());
    queue.push(files[pos].clone());
    queue.append(&mut rest);
    Some((queue, 0))
}

/// How long a jump may wait for "its" plan. The handler rebuilds the plan BEFORE it sends the jump
/// command, and the engine adopts it in the next iteration at the latest. If the file has not
/// appeared by then, the jump is outdated (e.g. another source was selected right after).
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
pub const JUMP_TTL_SECS: f64 = 5.0;

/// What happens to a waiting jump.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
pub enum JumpDecision {
    /// The target is in the current plan: jump now.
    Apply,
    /// Not in the plan yet (a plan reset may still be due): keep it.
    Wait,
    /// Too old, or radio is active: drop it.
    Drop,
}

/// Decides about a waiting jump. **Why it waits instead of being applied at once:** when the source
/// changes, the engine rebuilds the queue on the next plan tick (`PlanChange::Reset`, then
/// `ambient.clear()`), and a jump applied before that would be lost. So it is applied only once the
/// target is in `plan_files` (after reset/append).
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
pub fn decide_jump(radio: bool, target_in_plan: bool, age_secs: f64) -> JumpDecision {
    if radio {
        JumpDecision::Drop
    } else if target_in_plan {
        JumpDecision::Apply
    } else if age_secs > JUMP_TTL_SECS {
        JumpDecision::Drop
    } else {
        JumpDecision::Wait
    }
}

/// Is `target` in the plan's file list (by file name)?
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
pub fn plan_contains(files: &[PathBuf], target: &Path) -> bool {
    plan_name(target).is_some_and(|w| files.iter().any(|f| plan_name(f) == Some(w)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(names: &[&str]) -> Vec<PathBuf> {
        names.iter().map(PathBuf::from).collect()
    }

    #[test]
    fn pure_append_returns_the_tail() {
        let cur = files(&["a.mp3", "b.mp3"]);
        let new = files(&["a.mp3", "b.mp3", "c.mp3", "d.mp3"]);
        assert_eq!(
            classify_plan_change("pl1", false, &cur, "pl1", false, &new),
            PlanChange::Append(files(&["c.mp3", "d.mp3"])),
        );
    }

    #[test]
    fn first_track_into_an_empty_queue_is_an_append() {
        // Download in progress: the plan is empty (placeholders are filtered out) until the first
        // track is finished. Same source, prefix [] -> append [a].
        let cur: Vec<PathBuf> = Vec::new();
        let new = files(&["a.mp3"]);
        assert_eq!(
            classify_plan_change("pl1", true, &cur, "pl1", true, &new),
            PlanChange::Append(files(&["a.mp3"])),
        );
    }

    #[test]
    fn identical_plan_is_none() {
        // Saving the settings wrote the same plan again -> no restart.
        let f = files(&["a.mp3", "b.mp3"]);
        assert_eq!(
            classify_plan_change("pl1", false, &f, "pl1", false, &f),
            PlanChange::None,
        );
    }

    #[test]
    fn source_change_is_a_reset() {
        let cur = files(&["a.mp3"]);
        let new = files(&["x.mp3"]);
        assert_eq!(
            classify_plan_change("pl1", false, &cur, "pl2", false, &new),
            PlanChange::Reset,
        );
        // The same files under another source -> reset too.
        assert_eq!(
            classify_plan_change("pl1", false, &cur, "local", false, &cur),
            PlanChange::Reset,
        );
    }

    #[test]
    fn toggling_only_shuffle_is_a_reshuffle() {
        // The shuffle switch must not restart the playlist.
        let f = files(&["a.mp3", "b.mp3"]);
        assert_eq!(
            classify_plan_change("pl1", false, &f, "pl1", true, &f),
            PlanChange::Reshuffle,
        );
        assert_eq!(
            classify_plan_change("pl1", true, &f, "pl1", false, &f),
            PlanChange::Reshuffle,
        );
    }

    #[test]
    fn shuffle_and_files_together_is_a_reset() {
        let cur = files(&["a.mp3", "b.mp3"]);
        let new = files(&["a.mp3", "b.mp3", "c.mp3"]);
        assert_eq!(
            classify_plan_change("pl1", false, &cur, "pl1", true, &new),
            PlanChange::Reset,
        );
    }

    /// Tracks of the playlist in the sink.
    fn s(v: &[&str]) -> Vec<Buffered> {
        v.iter().map(|x| buffered(x, false)).collect()
    }

    fn buffered(name: &str, queued: bool) -> Buffered {
        Buffered {
            source: "pl1".into(),
            path: PathBuf::from("/m/library").join(name),
            duration: None,
            queued,
        }
    }

    /// The playlist `queue` with these tracks in the sink; the last one is the last it has given.
    fn at<'a>(queue: &'a [PathBuf], buffered: &'a [Buffered]) -> Progress<'a> {
        let last = buffered.iter().rfind(|b| !b.queued).map(Buffered::name);
        let given = |n| queue.iter().position(|f| name_of(f) == n);
        Progress {
            queue,
            qidx: last.and_then(given).map_or(0, |i| i + 1),
            buffered,
            target: None,
        }
    }

    #[test]
    fn reshuffle_off_continues_in_plan_order_after_the_current_track() {
        let plan = files(&["a.mp3", "b.mp3", "c.mp3", "d.mp3", "e.mp3"]);
        // c is playing, d is preloaded -> then e, then (repeat) a, b ...
        let (q, i) = reshuffle_queue(&plan, at(&plan, &s(&["c.mp3", "d.mp3"])), false, |_| {});
        assert_eq!(q, plan);
        assert_eq!(i, 4);
        assert_eq!(q[i], PathBuf::from("e.mp3"));
        // Nothing buffered -> from the start.
        let (_, i0) = reshuffle_queue(&plan, at(&plan, &[]), false, |_| {});
        assert_eq!(i0, 0);
    }

    #[test]
    fn reshuffle_on_keeps_buffered_tracks_first_and_mixes_the_rest() {
        let plan = files(&["a.mp3", "b.mp3", "c.mp3", "d.mp3", "e.mp3"]);
        // Deterministic "shuffler": reverse.
        let (q, i) = reshuffle_queue(&plan, at(&plan, &s(&["c.mp3", "d.mp3"])), true, |v| {
            v.reverse()
        });
        assert_eq!(q, files(&["c.mp3", "d.mp3", "e.mp3", "b.mp3", "a.mp3"]));
        assert_eq!(i, 2);
        // Every track exactly once (none lost, none duplicated).
        let mut sorted = q.clone();
        sorted.sort();
        assert_eq!(sorted, plan);
    }

    // ---- Play a track directly (jump) ----

    fn in_dir(names: &[&str]) -> Vec<PathBuf> {
        names
            .iter()
            .map(|n| PathBuf::from("/m/ambient/pl").join(n))
            .collect()
    }

    #[test]
    fn jump_without_shuffle_plays_from_the_target_in_plan_order() {
        let plan = in_dir(&["a.mp3", "b.mp3", "c.mp3", "d.mp3"]);
        let (q, i) = jump_queue(&plan, Path::new("/m/ambient/pl/c.mp3"), false, |_| {
            panic!("must not mix without shuffle")
        })
        .unwrap();
        assert_eq!(q, plan);
        assert_eq!(i, 2);
        assert_eq!(q[i..], in_dir(&["c.mp3", "d.mp3"])[..]);
    }

    #[test]
    fn jump_with_shuffle_puts_the_target_first_and_mixes_the_rest() {
        let plan = in_dir(&["a.mp3", "b.mp3", "c.mp3", "d.mp3"]);
        let (q, i) =
            jump_queue(&plan, Path::new("c.mp3"), true, |v| v.reverse()).expect("in the plan");
        assert_eq!(i, 0);
        assert_eq!(q, in_dir(&["c.mp3", "d.mp3", "b.mp3", "a.mp3"]));
        let mut sorted = q.clone();
        sorted.sort();
        assert_eq!(sorted, plan, "none lost, none duplicated");
    }

    #[test]
    fn jump_to_an_unknown_file_is_none() {
        let plan = in_dir(&["a.mp3"]);
        assert!(jump_queue(&plan, Path::new("x.mp3"), false, |_| {}).is_none());
        assert!(jump_queue(&[], Path::new("a.mp3"), true, |_| {}).is_none());
        assert!(plan_contains(&plan, Path::new("/other/a.mp3")));
        assert!(!plan_contains(&plan, Path::new("b.mp3")));
    }

    #[test]
    fn jump_waits_for_the_plan_and_expires() {
        // Source change: the plan reset is still due -> wait instead of dropping.
        assert_eq!(decide_jump(false, false, 0.1), JumpDecision::Wait);
        assert_eq!(decide_jump(false, false, JUMP_TTL_SECS), JumpDecision::Wait);
        // After reset/append the target is in the plan -> apply.
        assert_eq!(decide_jump(false, true, 0.2), JumpDecision::Apply);
        // Even late, as soon as it is there (e.g. after an adhan).
        assert_eq!(decide_jump(false, true, 60.0), JumpDecision::Apply);
        // It never appears -> drop.
        assert_eq!(
            decide_jump(false, false, JUMP_TTL_SECS + 0.1),
            JumpDecision::Drop
        );
        // Radio: no effect.
        assert_eq!(decide_jump(true, true, 0.0), JumpDecision::Drop);
    }

    #[test]
    fn removing_is_a_requeue() {
        let cur = files(&["a.mp3", "b.mp3", "c.mp3"]);
        let new = files(&["a.mp3", "c.mp3"]); // b removed -> no prefix, shorter
        assert_eq!(
            classify_plan_change("pl1", false, &cur, "pl1", false, &new),
            PlanChange::Requeue,
        );
    }

    #[test]
    fn reordering_is_a_requeue() {
        let cur = files(&["a.mp3", "b.mp3", "c.mp3"]);
        let new = files(&["b.mp3", "a.mp3", "c.mp3"]); // reordered -> no prefix
        assert_eq!(
            classify_plan_change("pl1", false, &cur, "pl1", false, &new),
            PlanChange::Requeue,
        );
    }

    #[test]
    fn change_in_the_middle_plus_append_is_a_requeue() {
        // A middle track swapped and one appended: not a proper prefix.
        let cur = files(&["a.mp3", "b.mp3"]);
        let new = files(&["a.mp3", "x.mp3", "c.mp3"]);
        assert_eq!(
            classify_plan_change("pl1", false, &cur, "pl1", false, &new),
            PlanChange::Requeue,
        );
    }

    // ---- Preloading and preview ----

    #[test]
    fn preloads_only_shortly_before_the_end() {
        let d = Some(Duration::from_secs(300));
        assert!(wants_preload(0, None, Duration::ZERO, false), "empty sink");
        assert!(!wants_preload(2, d, Duration::ZERO, false), "already two");
        assert!(
            !wants_preload(1, d, Duration::from_secs(100), false),
            "long way to go"
        );
        assert!(
            wants_preload(1, d, Duration::from_secs(288), false),
            "12 s before the end"
        );
        assert!(
            wants_preload(1, None, Duration::ZERO, false),
            "unknown duration: at once"
        );
        assert!(
            !wants_preload(1, d, Duration::from_secs(299), true),
            "sleep timer: end of track"
        );
    }

    #[test]
    fn preview_shows_preloaded_then_queue_then_playlist() {
        let q = files(&["a.mp3", "b.mp3", "c.mp3"]);
        let uq = files(&["/m/library/x.mp3"]);
        let up = upcoming(["b.mp3"].into_iter(), uq.iter(), &q, 2, true, false);
        let names: Vec<(&str, bool)> = up.collect();
        assert_eq!(
            names,
            [
                ("b.mp3", false),
                ("x.mp3", true),
                ("c.mp3", false),
                ("a.mp3", false),
                ("b.mp3", false)
            ]
        );
        // Shuffle + repeat: the order after the end of the list is open -> not shown.
        let rest = |qidx, looping, shuffle| {
            upcoming([].into_iter(), [].iter(), &q, qidx, looping, shuffle).count()
        };
        assert_eq!(rest(2, true, true), 1);
        // Without repeat the list ends.
        assert_eq!(rest(3, false, false), 0);
        // Never more than the preview shows.
        let long = files(&["a.mp3"; 200]);
        let up = upcoming([].into_iter(), [].iter(), &long, 0, true, false);
        assert_eq!(up.count(), UPCOMING_MAX);
    }

    #[test]
    fn playlist_advances_and_loops_at_the_end() {
        let mut q = files(&["a.mp3", "b.mp3"]);
        let mut i = 1;
        let keep = |_: &mut [PathBuf]| panic!("must not mix without shuffle");
        let next = next_in_queue(&mut q, &mut i, true, false, keep);
        assert_eq!((next, i), (Some(PathBuf::from("b.mp3")), 2));
        // End + repeat: from the start again, same order.
        let next = next_in_queue(&mut q, &mut i, true, false, keep);
        assert_eq!((next, i), (Some(PathBuf::from("a.mp3")), 1));
        // Empty queue: nothing, even with repeat.
        assert_eq!(next_in_queue(&mut [], &mut 0, true, false, keep), None);
    }

    #[test]
    fn playlist_without_loop_runs_out() {
        let mut q = files(&["a.mp3"]);
        let mut i = 1;
        assert_eq!(next_in_queue(&mut q, &mut i, false, true, |_| {}), None);
        assert_eq!(i, 1, "stays at the end");
    }

    #[test]
    fn playlist_reshuffles_only_on_wraparound() {
        let mut q = files(&["a.mp3", "b.mp3", "c.mp3"]);
        let mut i = 2;
        let next = next_in_queue(&mut q, &mut i, true, true, |_| panic!("in the middle"));
        assert_eq!(next, Some(PathBuf::from("c.mp3")));
        let next = next_in_queue(&mut q, &mut i, true, true, |v| v.reverse());
        assert_eq!((next, i), (Some(PathBuf::from("c.mp3")), 1));
        assert_eq!(q, files(&["c.mp3", "b.mp3", "a.mp3"]));
    }

    #[test]
    fn queue_removes_the_intended_entry() {
        let q = lib(&["a.mp3", "b.mp3", "c.mp3"]);
        assert_eq!(queue_remove_index(&q, 1, "b.mp3"), Some(1));
        // The list has shifted (a has been played by now): b is at 0.
        assert_eq!(queue_remove_index(&q[1..], 1, "b.mp3"), Some(0));
        assert_eq!(queue_remove_index(&q, 0, "x.mp3"), None);
    }

    // ---- Removing/reordering without restarting the current track ----

    fn lib(names: &[&str]) -> Vec<PathBuf> {
        names
            .iter()
            .map(|n| PathBuf::from(format!("/m/library/{n}")))
            .collect()
    }

    #[test]
    fn removing_a_later_track_leaves_the_sink_alone() {
        // a is playing, b is preloaded; d is removed.
        let old = lib(&["a.mp3", "b.mp3", "c.mp3", "d.mp3", "e.mp3"]);
        let new = lib(&["a.mp3", "b.mp3", "c.mp3", "e.mp3"]);
        let (q, i, act) = requeue_plan(&new, at(&old, &s(&["a.mp3", "b.mp3"])), false);
        assert_eq!(act, SinkAction::Keep);
        assert_eq!(q, new);
        assert_eq!(q[i], PathBuf::from("/m/library/c.mp3"), "continues after b");
    }

    #[test]
    fn removing_the_preloaded_track_keeps_the_current_one_playing() {
        let old = lib(&["a.mp3", "b.mp3", "c.mp3"]);
        let new = lib(&["a.mp3", "c.mp3"]);
        let (q, i, act) = requeue_plan(&new, at(&old, &s(&["a.mp3", "b.mp3"])), false);
        assert_eq!(act, SinkAction::ResumeCurrent);
        assert_eq!(q[i], PathBuf::from("/m/library/c.mp3"), "c follows a");
    }

    #[test]
    fn removing_the_current_track_continues_with_its_successor() {
        let old = lib(&["a.mp3", "b.mp3", "c.mp3", "d.mp3"]);
        let new = lib(&["a.mp3", "b.mp3", "d.mp3"]);
        let (q, i, act) = requeue_plan(&new, at(&old, &s(&["c.mp3", "d.mp3"])), false);
        assert_eq!(act, SinkAction::Advance);
        assert_eq!(q[i], PathBuf::from("/m/library/d.mp3"));
    }

    #[test]
    fn removing_the_current_last_track_starts_over() {
        let old = lib(&["a.mp3", "b.mp3", "c.mp3"]);
        let new = lib(&["a.mp3", "b.mp3"]);
        let (_, i, act) = requeue_plan(&new, at(&old, &s(&["c.mp3"])), false);
        assert_eq!(act, SinkAction::Advance);
        assert_eq!(i, 0);
    }

    #[test]
    fn shuffle_keeps_the_shuffled_order_when_removing() {
        // Shuffled queue d, a, c, b, e; d is playing, a is preloaded; c is removed.
        let old = lib(&["d.mp3", "a.mp3", "c.mp3", "b.mp3", "e.mp3"]);
        let new = lib(&["a.mp3", "b.mp3", "d.mp3", "e.mp3"]);
        let (q, i, act) = requeue_plan(&new, at(&old, &s(&["d.mp3", "a.mp3"])), true);
        assert_eq!(act, SinkAction::Keep);
        assert_eq!(q, lib(&["d.mp3", "a.mp3", "b.mp3", "e.mp3"]));
        assert_eq!(i, 2);
    }

    #[test]
    fn reordering_without_shuffle_applies_from_the_next_track() {
        // a is playing, b is preloaded; e is dragged up behind a.
        let old = lib(&["a.mp3", "b.mp3", "c.mp3", "d.mp3", "e.mp3"]);
        let new = lib(&["a.mp3", "e.mp3", "b.mp3", "c.mp3", "d.mp3"]);
        let (q, i, act) = requeue_plan(&new, at(&old, &s(&["a.mp3", "b.mp3"])), false);
        assert_eq!(act, SinkAction::Keep, "sink stays: gapless");
        assert_eq!(
            q[i],
            PathBuf::from("/m/library/c.mp3"),
            "continues after b in the new order"
        );
    }

    // ---- A track from the user's queue while the playlist changes ----

    /// The playlist has given `given` tracks, then the queue filled the sink with `sink`.
    fn requeued(
        old: &[PathBuf],
        given: usize,
        sink: &[Buffered],
        new: &[PathBuf],
    ) -> (String, SinkAction) {
        let was = Progress {
            queue: old,
            qidx: given,
            buffered: sink,
            target: None,
        };
        let (q, i, action) = requeue_plan(new, was, false);
        (name_of(&q[i]).to_string(), action)
    }

    #[test]
    fn a_queued_track_plays_on_when_the_playlist_changes() {
        let old = lib(&["a.mp3", "b.mp3", "c.mp3", "d.mp3"]);
        let sink = [buffered("x.mp3", true)];
        // b was the last track of the playlist; a, b itself or c is removed, or c moves up.
        for (new, next) in [
            (["b.mp3", "c.mp3", "d.mp3"].as_slice(), "c.mp3"),
            (&["a.mp3", "c.mp3", "d.mp3"], "c.mp3"),
            (&["a.mp3", "b.mp3", "d.mp3"], "d.mp3"),
            (&["c.mp3", "a.mp3", "b.mp3", "d.mp3"], "d.mp3"),
        ] {
            let got = requeued(&old, 2, &sink, &lib(new));
            assert_eq!(got, (next.to_string(), SinkAction::Keep), "{new:?}");
        }
        // The queued track is also in the playlist: that does not move the playlist there.
        let got = requeued(
            &old,
            2,
            &[buffered("d.mp3", true)],
            &lib(&["b.mp3", "c.mp3", "d.mp3"]),
        );
        assert_eq!(got, ("c.mp3".to_string(), SinkAction::Keep));
    }

    #[test]
    fn a_queued_track_in_the_sink_does_not_hide_a_removed_one() {
        let old = lib(&["a.mp3", "b.mp3", "c.mp3", "d.mp3"]);
        // b plays, the queued x is preloaded, c is removed: nothing in the sink is concerned.
        let sink = [buffered("b.mp3", false), buffered("x.mp3", true)];
        let got = requeued(&old, 2, &sink, &lib(&["a.mp3", "b.mp3", "d.mp3"]));
        assert_eq!(got, ("d.mp3".to_string(), SinkAction::Keep));
        // b itself is removed.
        let got = requeued(&old, 2, &sink, &lib(&["a.mp3", "c.mp3", "d.mp3"]));
        assert_eq!(got, ("c.mp3".to_string(), SinkAction::Advance));
        // x plays and the preloaded c is removed.
        let sink = [buffered("x.mp3", true), buffered("c.mp3", false)];
        let got = requeued(&old, 3, &sink, &lib(&["a.mp3", "b.mp3", "d.mp3"]));
        assert_eq!(got, ("d.mp3".to_string(), SinkAction::ResumeCurrent));
    }

    #[test]
    fn shuffle_off_during_a_queued_track_continues_the_playlist_where_it_was() {
        let plan = lib(&["a.mp3", "b.mp3", "c.mp3", "d.mp3"]);
        let shuffled = lib(&["d.mp3", "b.mp3", "a.mp3", "c.mp3"]);
        let was = Progress {
            queue: &shuffled,
            qidx: 2,
            buffered: &[buffered("x.mp3", true)],
            target: None,
        };
        assert_eq!(
            reshuffle_queue(&plan, was, false, |_| {}),
            (plan.clone(), 2)
        );
    }

    // ---- A track that was picked but is not loaded yet (after a restart in the paused state) ----

    /// Nothing is in the sink; the playlist would hand out `queue[qidx]`, which is the target.
    fn waiting<'a>(queue: &'a [PathBuf], target: &'a Path) -> Progress<'a> {
        Progress {
            queue,
            qidx: queue.iter().position(|f| f == target).unwrap(),
            buffered: &[],
            target: Some(target),
        }
    }

    #[test]
    fn toggling_shuffle_keeps_a_picked_track_next() {
        let plan = lib(&["a.mp3", "b.mp3", "c.mp3", "d.mp3", "e.mp3"]);
        let c = plan[2].clone();
        // Shuffle was on (the target leads the shuffled queue) and goes off: plan order from c.
        let shuffled = lib(&["c.mp3", "e.mp3", "a.mp3", "d.mp3", "b.mp3"]);
        let (q, i) = reshuffle_queue(&plan, waiting(&shuffled, &c), false, |_| {});
        assert_eq!((q, i), (plan.clone(), 2));
        // Shuffle goes on: c first, all others after it, mixed.
        let (q, i) = reshuffle_queue(&plan, waiting(&plan, &c), true, <[PathBuf]>::reverse);
        let order: Vec<&str> = q.iter().map(|p| name_of(p)).collect();
        assert_eq!(order, ["c.mp3", "e.mp3", "d.mp3", "b.mp3", "a.mp3"]);
        assert_eq!(i, 0);
    }

    #[test]
    fn a_changed_playlist_keeps_a_picked_track_next() {
        let plan = lib(&["a.mp3", "b.mp3", "c.mp3", "d.mp3", "e.mp3"]);
        let c = plan[2].clone();
        for new in [
            ["c.mp3", "a.mp3", "b.mp3", "d.mp3", "e.mp3"].as_slice(),
            &["a.mp3", "d.mp3", "e.mp3", "c.mp3", "b.mp3"],
            &["a.mp3", "c.mp3", "d.mp3"],
        ] {
            for shuffle in [false, true] {
                let (q, i, action) = requeue_plan(&lib(new), waiting(&plan, &c), shuffle);
                assert_eq!((name_of(&q[i]), action), ("c.mp3", SinkAction::Keep));
                assert_eq!(q.len(), new.len(), "{new:?}");
            }
        }
        // The picked track itself is removed: the playlist continues after the last one it gave.
        let new = lib(&["a.mp3", "b.mp3", "d.mp3", "e.mp3"]);
        let (q, i, _) = requeue_plan(&new, waiting(&plan, &c), false);
        assert_eq!(name_of(&q[i]), "d.mp3");
        let (q, i) = reshuffle_queue(&new, waiting(&plan, &c), false, |_| {});
        assert_eq!(name_of(&q[i]), "d.mp3");
    }
}
