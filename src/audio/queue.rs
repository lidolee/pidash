//! Queue logic: preloading, preview, plan changes, shuffle and jumps.

use std::path::{Path, PathBuf};
use std::time::Duration;

use super::state::{UpNext, UPCOMING_MAX};

/// Index of the queue entry to remove: `index` if `file` is there, otherwise the first entry with
/// that name.
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
pub fn queue_remove_index(queue: &[PathBuf], index: usize, file: &str) -> Option<usize> {
    let name = |p: &PathBuf| p.file_name().and_then(|s| s.to_str()).map(str::to_string);
    if queue.get(index).and_then(name).as_deref() == Some(file) {
        return Some(index);
    }
    queue.iter().position(|p| name(p).as_deref() == Some(file))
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

/// "Up next" preview: preloaded tracks, then the user's queue, then the playlist from `qidx` (with
/// repeat and without shuffle it then starts over; with shuffle the list is reshuffled on
/// wraparound, so the order is still open).
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
pub fn upcoming_list(
    preloaded: &[String],
    user_queue: &[PathBuf],
    queue: &[PathBuf],
    qidx: usize,
    looping: bool,
    shuffle: bool,
) -> Vec<UpNext> {
    let name = |p: &PathBuf| {
        p.file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string()
    };
    let mut out: Vec<UpNext> = preloaded
        .iter()
        .map(|f| UpNext {
            file: f.clone(),
            queued: false,
        })
        .collect();
    out.extend(user_queue.iter().map(|p| UpNext {
        file: name(p),
        queued: true,
    }));
    let start = qidx.min(queue.len());
    out.extend(queue[start..].iter().map(|p| UpNext {
        file: name(p),
        queued: false,
    }));
    if looping && !shuffle {
        out.extend(queue[..start].iter().map(|p| UpNext {
            file: name(p),
            queued: false,
        }));
    }
    out.truncate(UPCOMING_MAX);
    out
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
/// This relies on appending being **prefix-stable**: [`crate::db::tracks_for`] sorts by `position
/// IS NULL, position, id`, and the downloader writes existing tracks to dense positions `0..n-1`
/// and appends new ones at `max_position+1`. Appending therefore gives `new == cur ++ tail`;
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

/// What the engine does with the sink on [`PlanChange::Requeue`].
#[derive(Debug, PartialEq, Eq)]
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
pub enum SinkAction {
    /// All buffered tracks (current + preloaded) are still in the plan: the sink stays untouched,
    /// only the order after them changes. Gapless.
    Keep,
    /// The current track stays, but the preloaded next one was removed. rodio cannot remove a
    /// single buffered track, so: clear the sink, append the current track again and seek to the
    /// old position (`try_seek`, as with the prayer sink).
    ResumeCurrent,
    /// The current track itself was removed: clear the sink and continue with its successor (not
    /// from the start of the playlist).
    Advance,
}

/// New queue after removing or reordering tracks, WITHOUT restarting the current one.
/// - `files`: the new, UNSHUFFLED plan files; `old_queue`: the current queue (in shuffled order if
///   shuffle is on); `buffered`: file names in the sink (current one first).
/// - Shuffle off: continues after the anchor in the NEW plan order, so drag and drop takes effect
///   at once.
/// - Shuffle on: the current shuffled order stays (without the removed tracks, new ones at the
///   end); deleting a track is no reason to reshuffle.
///
/// Returns `(queue, qidx, action)`; `queue[qidx]` is the next track to enter the sink (for
/// `ResumeCurrent` AFTER the current one has been appended again).
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
pub fn requeue_plan(
    files: &[PathBuf],
    old_queue: &[PathBuf],
    buffered: &[String],
    shuffle: bool,
) -> (Vec<PathBuf>, usize, SinkAction) {
    let name = |p: &PathBuf| {
        p.file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string()
    };
    let in_new = |n: &str| files.iter().any(|f| name(f) == n);
    let base: Vec<PathBuf> = if shuffle {
        let mut b: Vec<PathBuf> = Vec::with_capacity(files.len());
        for f in old_queue.iter().chain(files.iter()) {
            let n = name(f);
            if in_new(&n) && !b.iter().any(|x| name(x) == n) {
                // Take the path from the NEW plan, which is authoritative.
                if let Some(p) = files.iter().find(|x| name(x) == n) {
                    b.push(p.clone());
                }
            }
        }
        b
    } else {
        files.to_vec()
    };
    let after = |n: &str| {
        base.iter()
            .position(|f| name(f) == n)
            .map(|i| i + 1)
            .unwrap_or(0)
    };
    let Some(cur) = buffered.first() else {
        return (base, 0, SinkAction::Keep);
    };
    if !in_new(cur) {
        // Current track removed: first successor from the old queue that still exists; if there is
        // none, start over.
        let start = old_queue
            .iter()
            .position(|f| name(f) == *cur)
            .and_then(|i| old_queue[i + 1..].iter().map(&name).find(|n| in_new(n)))
            .and_then(|n| base.iter().position(|f| name(f) == n))
            .unwrap_or(0);
        return (base, start, SinkAction::Advance);
    }
    if buffered.iter().all(|b| in_new(b)) {
        let qidx = after(buffered.last().map(String::as_str).unwrap_or(cur));
        return (base, qidx, SinkAction::Keep);
    }
    let qidx = after(cur);
    (base, qidx, SinkAction::ResumeCurrent)
}

/// New queue after toggling only shuffle, WITHOUT interrupting the current track. `buffered` = file
/// names already in the sink (current + preloaded, in playback order). Returns `(queue, qidx)`;
/// `qidx` points to the next entry that is NOT buffered yet.
/// - Shuffle off: plan order, continuing right AFTER the last buffered track (unknown: from the
///   start).
/// - Shuffle on: the buffered tracks first (so they are included in later rounds), the rest
///   shuffled; continues with the rest.
///
/// `mix` is the shuffler (engine: `shuffle_vec`, tests: deterministic).
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
pub fn reshuffle_queue(
    files: &[PathBuf],
    buffered: &[String],
    shuffle: bool,
    mut mix: impl FnMut(&mut [PathBuf]),
) -> (Vec<PathBuf>, usize) {
    let name = |p: &PathBuf| {
        p.file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string()
    };
    if !shuffle {
        let queue = files.to_vec();
        let qidx = buffered
            .last()
            .and_then(|b| queue.iter().position(|f| name(f) == *b))
            .map(|i| i + 1)
            .unwrap_or(0);
        return (queue, qidx);
    }
    let mut head: Vec<PathBuf> = buffered
        .iter()
        .filter_map(|b| files.iter().find(|f| name(f) == *b).cloned())
        .collect();
    let mut rest: Vec<PathBuf> = files
        .iter()
        .filter(|f| !buffered.contains(&name(f)))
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

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn reshuffle_off_continues_in_plan_order_after_the_current_track() {
        let plan = files(&["a.mp3", "b.mp3", "c.mp3", "d.mp3", "e.mp3"]);
        // c is playing, d is preloaded -> then e, then (repeat) a, b ...
        let (q, i) = reshuffle_queue(&plan, &s(&["c.mp3", "d.mp3"]), false, |_| {});
        assert_eq!(q, plan);
        assert_eq!(i, 4);
        assert_eq!(q[i], PathBuf::from("e.mp3"));
        // Nothing buffered -> from the start.
        let (_, i0) = reshuffle_queue(&plan, &[], false, |_| {});
        assert_eq!(i0, 0);
    }

    #[test]
    fn reshuffle_on_keeps_buffered_tracks_first_and_mixes_the_rest() {
        let plan = files(&["a.mp3", "b.mp3", "c.mp3", "d.mp3", "e.mp3"]);
        // Deterministic "shuffler": reverse.
        let (q, i) = reshuffle_queue(&plan, &s(&["c.mp3", "d.mp3"]), true, |v| v.reverse());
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
        let up = upcoming_list(&s(&["b.mp3"]), &uq, &q, 2, true, false);
        let names: Vec<(&str, bool)> = up.iter().map(|u| (u.file.as_str(), u.queued)).collect();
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
        let up = upcoming_list(&[], &[], &q, 2, true, true);
        assert_eq!(up.len(), 1);
        // Without repeat the list ends.
        let up = upcoming_list(&[], &[], &q, 3, false, false);
        assert!(up.is_empty());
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
        let (q, i, act) = requeue_plan(&new, &old, &s(&["a.mp3", "b.mp3"]), false);
        assert_eq!(act, SinkAction::Keep);
        assert_eq!(q, new);
        assert_eq!(q[i], PathBuf::from("/m/library/c.mp3"), "continues after b");
    }

    #[test]
    fn removing_the_preloaded_track_keeps_the_current_one_playing() {
        let old = lib(&["a.mp3", "b.mp3", "c.mp3"]);
        let new = lib(&["a.mp3", "c.mp3"]);
        let (q, i, act) = requeue_plan(&new, &old, &s(&["a.mp3", "b.mp3"]), false);
        assert_eq!(act, SinkAction::ResumeCurrent);
        assert_eq!(q[i], PathBuf::from("/m/library/c.mp3"), "c follows a");
    }

    #[test]
    fn removing_the_current_track_continues_with_its_successor() {
        let old = lib(&["a.mp3", "b.mp3", "c.mp3", "d.mp3"]);
        let new = lib(&["a.mp3", "b.mp3", "d.mp3"]);
        let (q, i, act) = requeue_plan(&new, &old, &s(&["c.mp3", "d.mp3"]), false);
        assert_eq!(act, SinkAction::Advance);
        assert_eq!(q[i], PathBuf::from("/m/library/d.mp3"));
    }

    #[test]
    fn removing_the_current_last_track_starts_over() {
        let old = lib(&["a.mp3", "b.mp3", "c.mp3"]);
        let new = lib(&["a.mp3", "b.mp3"]);
        let (_, i, act) = requeue_plan(&new, &old, &s(&["c.mp3"]), false);
        assert_eq!(act, SinkAction::Advance);
        assert_eq!(i, 0);
    }

    #[test]
    fn shuffle_keeps_the_shuffled_order_when_removing() {
        // Shuffled queue d, a, c, b, e; d is playing, a is preloaded; c is removed.
        let old = lib(&["d.mp3", "a.mp3", "c.mp3", "b.mp3", "e.mp3"]);
        let new = lib(&["a.mp3", "b.mp3", "d.mp3", "e.mp3"]);
        let (q, i, act) = requeue_plan(&new, &old, &s(&["d.mp3", "a.mp3"]), true);
        assert_eq!(act, SinkAction::Keep);
        assert_eq!(q, lib(&["d.mp3", "a.mp3", "b.mp3", "e.mp3"]));
        assert_eq!(i, 2);
    }

    #[test]
    fn reordering_without_shuffle_applies_from_the_next_track() {
        // a is playing, b is preloaded; e is dragged up behind a.
        let old = lib(&["a.mp3", "b.mp3", "c.mp3", "d.mp3", "e.mp3"]);
        let new = lib(&["a.mp3", "e.mp3", "b.mp3", "c.mp3", "d.mp3"]);
        let (q, i, act) = requeue_plan(&new, &old, &s(&["a.mp3", "b.mp3"]), false);
        assert_eq!(act, SinkAction::Keep, "sink stays: gapless");
        assert_eq!(
            q[i],
            PathBuf::from("/m/library/c.mp3"),
            "continues after b in the new order"
        );
    }
}
