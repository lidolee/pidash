//! Samsung MDC displays: list with live status, single commands and the configuration (kv
//! `displays`). For the protocol see [`super::mdc`]; every network call blocks and
//! therefore runs in `spawn_blocking`.

use std::collections::BTreeMap;

use super::mdc::{self, Command, DisplayConfig, MdcError, Status};
use super::{recovery, Ctx};
use crate::error::AppError;
use crate::extract::{declared_actor, ActorParam, JsonBody};
use crate::{db, i18n, setup};
use axum::{
    extract::{Path, Query, State},
    Json,
};

pub(super) fn router() -> axum::Router<Ctx> {
    use axum::routing::{get, post};
    axum::Router::new()
        .route(
            "/api/v1/displays",
            get(api_displays_list).put(api_displays_replace),
        )
        .route("/api/v1/displays/alerts", get(api_displays_alerts))
        .route("/api/v1/displays/search", post(api_displays_search))
        .route("/api/v1/displays/{id}", post(api_display_action))
}

/// An open alert (for the dashboard banner; does NOT read from the displays).
#[derive(serde::Serialize)]
struct AlertDto {
    id: String,
    name: String,
    alert: &'static str,
}

/// `GET /api/v1/displays/alerts`: in-memory state only, no MDC traffic, so it is cheap enough
/// for the wall displays.
async fn api_displays_alerts(State(state): State<Ctx>) -> Result<Json<Vec<AlertDto>>, AppError> {
    let reg = &state.displays;
    Ok(Json(
        load_config(&state.db)?
            .into_iter()
            .filter_map(|d| {
                let alert = reg.alert(&d.id)?;
                Some(AlertDto {
                    id: d.id,
                    name: d.name,
                    alert,
                })
            })
            .collect(),
    ))
}

/// Reads the stored list (missing = empty).
pub(super) fn load_config(db: &db::Db) -> Result<Vec<DisplayConfig>, AppError> {
    match db::try_kv_get(db, mdc::KV_KEY) {
        Ok(None) => Ok(Vec::new()),
        Ok(Some(raw)) => {
            serde_json::from_str(&raw).map_err(|e| AppError::Internal(format!("kv displays: {e}")))
        }
        Err(e) => Err(AppError::Internal(format!("kv displays: {e}"))),
    }
}

/// kv key: the last energy saving level other than off per display (`{id: code}`), so that
/// turning energy saving on restores the level that was in use.
const ES_LEVEL_KEY: &str = "displays_es_level";

fn load_es_levels(db: &db::Db) -> BTreeMap<String, u8> {
    db::kv_get(db, ES_LEVEL_KEY)
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

/// Remembers levels other than off; only writes on a change.
fn remember_es_levels(db: &db::Db, seen: &[(String, u8)]) {
    let mut map = load_es_levels(db);
    let mut changed = false;
    for (id, level) in seen {
        if *level != 0x00 && map.get(id) != Some(level) {
            map.insert(id.clone(), *level);
            changed = true;
        }
    }
    if changed {
        if let Ok(raw) = serde_json::to_string(&map) {
            db::kv_set(db, ES_LEVEL_KEY, &raw);
        }
    }
}

/// A display with either its live status or an error text, never both.
#[derive(serde::Serialize)]
struct DisplayView {
    #[serde(flatten)]
    config: DisplayConfig,
    status: Option<Status>,
    error: Option<String>,
    /// Signal recovery is running (also while the display is unreachable, e.g. for about 17 s
    /// after turning on during the power cycle).
    recovering: bool,
    /// Open alert (e.g. `off-after-recovery`), until the display reads as on again or a power
    /// command succeeds.
    alert: Option<&'static str>,
}

/// `GET /api/v1/displays`: configuration and live status per display, read in parallel. An
/// unreachable display yields `error`; the others are unaffected.
async fn api_displays_list(State(state): State<Ctx>) -> Result<Json<serde_json::Value>, AppError> {
    let list = load_config(&state.db)?;
    let jobs: Vec<_> = list
        .iter()
        .map(|d| {
            let t = d.target();
            tokio::task::spawn_blocking(move || mdc::read_status(&t))
        })
        .collect();
    let mut out = Vec::with_capacity(list.len());
    for (config, job) in list.into_iter().zip(jobs) {
        let recovering = state.displays.is_recovering(&config.id);
        let (status, error) = match job.await {
            Ok(Ok(mut s)) => {
                s.recovering = recovering;
                if s.power {
                    state.displays.clear_alert(&config.id);
                }
                (Some(s), None)
            }
            Ok(Err(e)) => (None, Some(e.to_string())),
            Err(e) => (None, Some(format!("internal: {e}"))),
        };
        let alert = state.displays.alert(&config.id);
        out.push(DisplayView {
            config,
            status,
            error,
            recovering,
            alert,
        });
    }
    let seen: Vec<(String, u8)> = out
        .iter()
        .filter_map(|v| {
            let code = mdc::es_code(v.status.as_ref()?.energy_saving?)?;
            Some((v.config.id.clone(), code))
        })
        .collect();
    remember_es_levels(&state.db, &seen);
    Ok(i18n::json(out, &["error"]))
}

#[derive(serde::Deserialize)]
struct ActionReq {
    action: String,
    #[serde(default)]
    value: serde_json::Value,
}

#[derive(serde::Serialize)]
struct ActionDto {
    action: String,
    id: String,
    value: serde_json::Value,
    /// Energy saving level after the command (for energy_saving, brightness, backlight).
    #[serde(skip_serializing_if = "Option::is_none")]
    energy_saving: Option<&'static str>,
}

/// `POST /api/v1/displays/{id}` `{action, value}`: exactly one command.
async fn api_display_action(
    State(state): State<Ctx>,
    Path(id): Path<String>,
    Query(ap): Query<ActorParam>,
    JsonBody(b): JsonBody<ActionReq>,
) -> Result<Json<ActionDto>, AppError> {
    if !mdc::valid_id(&id) {
        return Err(AppError::BadRequest("invalid display id".into()));
    }
    let cfg = load_config(&state.db)?
        .into_iter()
        .find(|d| d.id == id)
        .ok_or_else(|| AppError::NotFound(format!("unknown display {id:?}")))?;
    let command = Command::parse(&b.action, &b.value)
        .map_err(AppError::BadRequest)?
        .with_es_level(load_es_levels(&state.db).get(&id).copied());
    // Before the command: the display must stay off even if it does not answer right now.
    if command == Command::Power(false) {
        state.displays.cancel(&id);
    }
    // In a task of its own: whoever closes the page during a slow source change still gets the log
    // entry and the recovery.
    let run = run_action(state, cfg, command, b, declared_actor(&ap));
    let done = tokio::spawn(run).await;
    done.map_err(|e| AppError::Internal(format!("display task: {e}")))?
        .map(Json)
}

/// Sends the command and does everything that follows from it.
async fn run_action(
    state: Ctx,
    cfg: DisplayConfig,
    command: Command,
    asked: ActionReq,
    actor: &'static str,
) -> Result<ActionDto, AppError> {
    let ActionReq { action, value } = asked;
    let id = &cfg.id;
    let t = cfg.target();
    let res = tokio::task::spawn_blocking(move || mdc::apply(&t, command))
        .await
        .map_err(|e| AppError::Internal(format!("display task: {e}")))?;
    let result = match &res {
        Ok(_) => "ok",
        Err(MdcError::Nak { .. }) => "nak",
        Err(MdcError::NoConnection(_) | MdcError::Io(_) | MdcError::Timeout(_)) => "unreachable",
        Err(MdcError::Protocol(_) | MdcError::Secured) => "bad reply",
    };
    let mut detail = format!("{id} {value}");
    if let Ok(mdc::Outcome {
        es_overridden: Some(prev),
        ..
    }) = &res
    {
        // Remember the overridden level so that turning energy saving on brings it back.
        remember_es_levels(&state.db, &[(id.clone(), *prev)]);
        detail.push_str(&format!(
            " (energy saving {}→off)",
            mdc::es_name(*prev).unwrap_or("?")
        ));
    }
    db::log_event(
        &state.db,
        actor,
        "display",
        &action,
        Some(&detail),
        Some(result),
        "intern",
    );
    let outcome = res.map_err(|e| {
        let text = format!("{}: {e}", cfg.name);
        match e {
            MdcError::Nak { .. } => AppError::BadRequest(text),
            _ => AppError::Unavailable(text),
        }
    })?;
    match command {
        Command::Power(_) => state.displays.clear_alert(id),
        // After every source change, watch the signal in the background (see [`recovery`]); this
        // replaces a recovery already running for the display.
        Command::Source(_) => recovery::start(
            state.displays.clone(),
            state.db.clone(),
            id.clone(),
            cfg.target(),
        ),
        _ => {}
    }
    Ok(ActionDto {
        action,
        id: cfg.id,
        value,
        energy_saving: outcome.energy_saving.and_then(mdc::es_name),
    })
}

/// `PUT /api/v1/displays` `[{id,name,host,port?,display_id?}]`: replaces the list.
async fn api_displays_replace(
    State(state): State<Ctx>,
    Query(ap): Query<ActorParam>,
    JsonBody(mut list): JsonBody<Vec<DisplayConfig>>,
) -> Result<Json<Vec<DisplayConfig>>, AppError> {
    for d in &mut list {
        d.name = d.name.trim().to_string();
        d.host = d.host.trim().to_string();
        d.room = d.room.trim().to_string();
    }
    mdc::validate(&list).map_err(AppError::BadRequest)?;
    let raw = serde_json::to_string(&list).map_err(|e| AppError::Internal(e.to_string()))?;
    let before = load_config(&state.db).unwrap_or_default();
    db::try_kv_set(&state.db, mdc::KV_KEY, &raw)
        .map_err(|e| AppError::ServerError(format!("Could not save displays: {e}")))?;
    setup::update(&state.db, |s| s.displays = !list.is_empty());
    // An alert belongs to the device, not to the id.
    for d in before {
        if !list
            .iter()
            .any(|n| n.id == d.id && n.target() == d.target())
        {
            state.displays.clear_alert(&d.id);
        }
    }
    db::log_event(
        &state.db,
        declared_actor(&ap),
        "display",
        "config",
        Some(&format!("{} displays", list.len())),
        Some("saved"),
        "intern",
    );
    Ok(Json(list))
}

#[derive(serde::Deserialize)]
struct SearchReq {
    /// Check only this device instead of searching the home network.
    host: Option<String>,
    port: Option<u16>,
}

/// `POST /api/v1/displays/search`: displays in the home network (or the given one), without
/// changing anything. They are added with `PUT /api/v1/displays`.
async fn api_displays_search(
    JsonBody(b): JsonBody<SearchReq>,
) -> Result<Json<Vec<mdc::Found>>, AppError> {
    let port = b.port.unwrap_or(mdc::DEFAULT_PORT);
    let Some(host) = b.host else {
        return Ok(Json(mdc::search(port).await));
    };
    let host = host.trim().to_string();
    if !mdc::valid_host(&host) {
        return Err(AppError::BadRequest(
            "Enter an IP address or a host name".into(),
        ));
    }
    let one = tokio::task::spawn_blocking(move || mdc::check(host, port))
        .await
        .map_err(|e| AppError::Internal(format!("display task: {e}")))?;
    Ok(Json(vec![one]))
}

#[cfg(test)]
mod tests;
