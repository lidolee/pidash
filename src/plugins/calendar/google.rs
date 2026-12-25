//! Google accounts: connecting, disconnecting and one fetch via the Calendar API ([`api`]).
//! Consent in the browser is handled by [`crate::google`] and [`crate::login::flow`].

pub(super) mod api;
#[cfg(test)]
mod tests;

use chrono::{DateTime, Utc};

use super::accounts::{Access, Grant, Provider};
use super::feeds::{changed, remove, Known, Round};
use super::fetch::Error;
use super::Ctx;
use crate::error::AppError;
use crate::google::Refused;

/// Stores a consent. If the account `sub` is already connected, the new consent replaces the
/// old one and calendars that were switched off stay off.
pub(crate) fn connect(
    state: &Ctx,
    client_id: String,
    sub: String,
    refresh_token: String,
) -> Result<(), AppError> {
    let accounts = &state.calendar.accounts;
    let same = accounts.all()?.into_iter().find_map(|a| match a.access {
        Access::Google(g) if g.sub == sub => Some((a.id, g.off)),
        _ => None,
    });
    let (id, off) = same.unzip();
    let grant = Grant {
        sub,
        client_id,
        refresh_token,
        saved: crate::db::now(),
        off: off.unwrap_or_default(),
    };
    let id = match id {
        Some(id) => {
            accounts.edit_grant(&id, |g| *g = grant)?;
            id
        }
        None => accounts.add(Provider::Google, String::new(), Access::Google(grant))?,
    };
    changed(state, &id, |f| f.listed_at = None);
    Ok(())
}

/// Forgets a connection (of any provider) and, for Google, revokes the consent. `false`:
/// forgotten here, but Google has not confirmed the revocation.
pub(crate) async fn disconnect(state: &Ctx, id: &str) -> Result<(Provider, bool), AppError> {
    let gone = remove(state, id)?;
    let revoked = match &gone.access {
        Access::Google(g) if !g.refresh_token.is_empty() => {
            state.infra.google.revoke(&g.refresh_token).await
        }
        _ => true,
    };
    Ok((gone.provider, revoked))
}

async fn access_token(state: &Ctx, id: &str, grant: &Grant) -> Result<String, Error> {
    let accounts = &state.calendar.accounts;
    let refresh = &grant.refresh_token;
    if refresh.is_empty() {
        return Err(Error::Reconnect);
    }
    if let Some(token) = accounts.tokens.get(id, refresh) {
        return Ok(token);
    }
    match state.infra.google.refresh(&grant.client_id, refresh).await {
        Ok((token, secs)) => {
            accounts.tokens.keep(id, refresh, &token, secs);
            Ok(token)
        }
        Err(Refused::Offline) => Err(Error::Offline),
        Err(Refused::Client) => Err(Error::Setup),
        // The token stays: disconnecting revokes the consent with it.
        Err(Refused::OtherClient) => Err(Error::Reconnect),
        Err(Refused::Revoked) => {
            accounts.renew(id, refresh, "");
            Err(Error::Reconnect)
        }
    }
}

/// One pass: the calendar list if needed, then the events.
pub(super) async fn round(
    state: &Ctx,
    id: &str,
    grant: &Grant,
    known: Known,
    now: DateTime<Utc>,
) -> Round {
    let token = match access_token(state, id, grant).await {
        Ok(t) => t,
        Err(e) => return e.into(),
    };
    let tz = state.settings.read().tz();
    let api = api::Api {
        base: state.infra.google.calendar_api(),
        token: &token,
    };
    let load = |c: String| async move { api.events(&c, tz, now).await };
    known.round(grant, api.calendars(), load).await
}
