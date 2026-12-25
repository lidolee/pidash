//! The warning blink of a group (standing desk routine).
//!
//! Safety: the caller must not move the desk without a warning. The **first** switching command
//! therefore runs before the answer, and 202 is only returned once it succeeded. If it fails there
//! is **no** 202 (but 503/400) and the caller does not move. The rest runs in the background. A
//! call for a group that is already blinking starts no second blink; it shares the outcome of the
//! first command.

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;

use crate::error::AppError;
use crate::lights::blinking::{Begin, Blink};
use crate::lights::{self, LightAction};
use crate::{db, AppState};

/// Response when the group is already blinking (coalesced).
#[derive(serde::Serialize)]
struct BlinkCoalescedDto {
    coalesced: bool,
    duration_ms: u64,
    group: String,
}

/// Response after a successful start (fields in alphabetical order).
#[derive(serde::Serialize)]
struct BlinkDto {
    cycles: u32,
    duration_ms: u64,
    group: String,
    latency_ms: u64,
    off_ms: u64,
    on_ms: u64,
    restore: &'static str,
}

/// Optional blink parameters (query string). Default: **3×, as fast as the plug can switch**
/// (`on_ms`/`off_ms` = target phase length in wall-clock time; 0 = no extra wait beyond the
/// switching time).
#[derive(serde::Deserialize, Default)]
#[serde(default)]
pub(super) struct BlinkParams {
    cycles: Option<u32>,
    on_ms: Option<u64>,
    off_ms: Option<u64>,
    /// Final state after blinking. Anything but `on` means **OFF**: a warning signal must
    /// always go out afterwards. The previous state is deliberately NOT restored, because an
    /// unreadable status would then leave the warning light on.
    restore: Option<String>,
}

/// Blink plan with defaults and limits. `on_ms`/`off_ms` are target phase lengths of
/// 0..=5000 ms, from which [`start`] subtracts the latency.
fn blink_plan(bp: &BlinkParams) -> (u32, u64, u64) {
    let cycles = bp.cycles.unwrap_or(3).clamp(1, 60);
    let on_ms = bp.on_ms.unwrap_or(0).min(5000);
    let off_ms = bp.off_ms.unwrap_or(0).min(5000);
    (cycles, on_ms, off_ms)
}

/// Blinks a group as a warning signal and then turns it **OFF** (only `?restore=on` leaves it
/// on). **`duration_ms`** in the response is the estimated time **from the 202 to the end of the
/// warning**; the caller (the desk routine) waits that long before it acts.
pub(super) async fn blink(
    state: Arc<AppState>,
    group: String,
    bp: BlinkParams,
    actor: &'static str,
) -> Result<Response, AppError> {
    loop {
        let running = match state.blinking.begin(&group) {
            Begin::First(blink) => return start(state, blink, bp, actor).await,
            Begin::Running(running) => running,
        };
        // Without an outcome the first caller was cut off before its command was through: this
        // one takes its place.
        let Some(outcome) = running.outcome().await else {
            continue;
        };
        let left = outcome?.saturating_duration_since(Instant::now());
        let answer = BlinkCoalescedDto {
            coalesced: true,
            duration_ms: left.as_millis() as u64,
            group,
        };
        return Ok((StatusCode::ACCEPTED, Json(answer)).into_response());
    }
}

/// The first switching command, and the rest in the background.
///
/// **Latency compensation:** every switching command takes time (hub and Zigbee, about
/// 0.4–0.5 s). It is **measured** on the first `on` and subtracted from the pauses, so that
/// `on_ms`/`off_ms` are the *actual* phase lengths (0 = as fast as the plug can switch).
async fn start(
    state: Arc<AppState>,
    blink: Blink,
    bp: BlinkParams,
    actor: &'static str,
) -> Result<Response, AppError> {
    let (cycles, on_ms, off_ms) = blink_plan(&bp);
    // Off by default: a warning signal must go out.
    let restore_on = bp.restore.as_deref() == Some("on");
    let group = blink.group().to_string();

    let t0 = Instant::now();
    if let Err(e) = lights::group(&state, &group, LightAction::On).await {
        blink.started(Err(e.clone()));
        return Err(e.into());
    }
    let latency_ms = t0.elapsed().as_millis() as u64;
    // The warning signal was demonstrably triggered.
    db::log_event(
        &state.db,
        actor,
        "light",
        "blink",
        Some(&group),
        Some("warning signal"),
        "intern",
    );
    // Shorten the pauses by the measured switching time (never below zero).
    let on_sleep = on_ms.saturating_sub(latency_ms);
    let off_sleep = off_ms.saturating_sub(latency_ms);
    // `duration_ms` promises "until the warning ends" and must NEVER be shorter than reality.
    // Later switches are often slower than the first, measured one, so the estimate uses twice
    // the latency: rather too long than too short.
    let latency_hi = latency_ms.saturating_mul(2);
    let duration_ms = (2 * cycles as u64 - 1) * latency_hi + cycles as u64 * (on_sleep + off_sleep);
    let end = Instant::now() + Duration::from_millis(duration_ms);
    blink.started(Ok(end));

    let rest = Rest {
        cycles,
        on_sleep: Duration::from_millis(on_sleep),
        off_sleep: Duration::from_millis(off_sleep),
        restore_on,
    };
    tokio::spawn(rest.run(state, blink, actor));

    let answer = BlinkDto {
        cycles,
        duration_ms,
        group,
        latency_ms,
        off_ms,
        on_ms,
        restore: if restore_on { "ON" } else { "OFF" },
    };
    Ok((StatusCode::ACCEPTED, Json(answer)).into_response())
}

/// What is left after the first `on`: the cycles and the final state.
struct Rest {
    cycles: u32,
    on_sleep: Duration,
    off_sleep: Duration,
    restore_on: bool,
}

impl Rest {
    /// The intermediate steps (`let _ =`) are best effort: the caller already has its 202, and a
    /// lost command only changes the blink pattern. A failure at the end does matter and goes to
    /// the audit log (`blink_end`).
    async fn run(self, state: Arc<AppState>, blink: Blink, actor: &'static str) {
        use LightAction::{Off, On};
        let switch = |to| lights::group(&state, blink.group(), to);
        for i in 0..self.cycles {
            if i > 0 {
                let _ = switch(On).await;
            }
            tokio::time::sleep(self.on_sleep).await;
            let _ = switch(Off).await;
            tokio::time::sleep(self.off_sleep).await;
        }
        let end = switch(if self.restore_on { On } else { Off }).await;
        log_blink_end(&state.db, actor, blink.group(), end.is_ok());
    }
}

/// The start of the blink is already in the history; the end is only recorded when the light
/// could not be switched back.
fn log_blink_end(db: &db::Db, actor: &str, group: &str, ok: bool) {
    if !ok {
        db::log_event(
            db,
            actor,
            "light",
            "blink_end",
            Some(group),
            Some("error"),
            "intern",
        );
    }
}

#[cfg(test)]
mod tests;
