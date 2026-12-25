//! Pairing and removing a hub, for the plugins that bring one along. The service pairs in the
//! background; `/api/v1/devices/pairing` polls and cancels it. Keys never pass through here.

use std::net::Ipv4Addr;
use std::path::Path;
use std::time::Duration;

use axum::http::StatusCode;
use serde::Deserialize;

use super::LightError;
use crate::error::AppError;
use crate::extract::{declared_actor, ActorParam};
use crate::plugins::Forget;
use crate::{db, helper, lights, setup, AppState};

/// The keys of all hubs belong to the previous owner. The lamp service keeps them where PiDash
/// cannot reach, so the root helper deletes them. Only `pidash login-reset` asks for that, through
/// the directory of the database, which is there while the service is stopped too. The running
/// service must not: it also forgets before the first account, and a device that got its lamps
/// before it got an account would lose them.
pub(crate) fn forget_all(at: Forget) -> std::io::Result<()> {
    let Forget::Offline(db) = at else {
        return Ok(());
    };
    // The helper watches one directory only. Another database is that of a trial run.
    let dir = db.parent().filter(|dir| *dir == Path::new(helper::STATE));
    let Some(dir) = dir else { return Ok(()) };
    // It pauses between two requests and stops the lamp service before the next one.
    let wait = Duration::from_secs(15);
    helper::ask_and_wait(dir, helper::Request::ForgetHubs, wait).map_err(|e| {
        let text = format!("the keys of the lamp hubs could not be deleted: {e}");
        std::io::Error::new(e.kind(), text)
    })
}

/// Errors while pairing go to a person who is waiting in front of the dialog.
pub(crate) fn explain(e: LightError) -> AppError {
    AppError::Unavailable(match e {
        LightError::Off => return e.into(),
        LightError::Unreachable => "The lamp service is not running on this device".into(),
        LightError::Daemon(m) if m.contains("unknown cmd") => {
            "Restart the device once to finish the last update".into()
        }
        LightError::Daemon(m) => m,
    })
}

#[derive(Deserialize)]
pub(crate) struct Add {
    /// Only needed when the search finds nothing.
    address: Option<String>,
}

/// Starts the search.
pub(crate) async fn add(
    state: &AppState,
    hub: &str,
    ap: &ActorParam,
    b: Add,
) -> Result<StatusCode, AppError> {
    let typed = b.address.as_deref().map(str::parse::<Ipv4Addr>);
    let address = match typed {
        None => None,
        Some(Ok(a)) if a.is_private() => Some(a),
        // Typed by hand: a slip is as likely as an address from elsewhere.
        Some(_) => {
            return Err(AppError::BadRequest(
                "Enter an address from your home network, such as 192.168.1.20".into(),
            ))
        }
    };
    lights::pair(state, hub, address).await.map_err(explain)?;
    log(state, ap, "add", hub);
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn remove(
    state: &AppState,
    hub: &str,
    ap: &ActorParam,
) -> Result<StatusCode, AppError> {
    lights::forget(state, hub).await.map_err(explain)?;
    setup::refresh(state).await;
    log(state, ap, "remove", hub);
    Ok(StatusCode::NO_CONTENT)
}

fn log(state: &AppState, ap: &ActorParam, action: &str, hub: &str) {
    db::log_event(
        &state.db,
        declared_actor(ap),
        "settings",
        action,
        Some(hub),
        Some("ok"),
        "intern",
    );
}
