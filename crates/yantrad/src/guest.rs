//! The guest link and the lease on the wire
//! ([ADR-0048](../../../docs/adr/0048-a-guest-joins-a-live-session-by-link.md)
//! decisions 2, 3 and 5). [`yantra_multiplayer::lease`] decides; this holds
//! the store, asks who calls, and sets the cookie.
//!
//! **A `POST` opens a link, never a `GET`.** A chat app fetches a link's
//! preview from the sender's phone, which is the owner's node. A `GET` that
//! opened would bind the lease to the owner and spend the code.
//!
//! **In memory only**, so a restart ends every lease. The log names a lease
//! id and a node, and never a code or a token.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use axum::extract::{ConnectInfo, DefaultBodyLimit, Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use yantra_core::inventory::Inventory;
use yantra_multiplayer::lease::{self, Cap, Identity, Lease};
use yantra_multiplayer::room::Thread;

use crate::heartbeat::Fleet;
use crate::passkey;
use crate::write::{self, Authoriser, Peer, Refused, allowed, chain, reading};

pub type Leases = Arc<Mutex<lease::Leases>>;

/// Not [`passkey::COOKIE`], so it is never a passkey session (decision 5).
const COOKIE: &str = "__Host-yantra_guest";
/// A code or an hour count is bytes, and any tailnet peer reaches the open.
const BODY_LIMIT: usize = 1024;

/// One text for every code that does not open, so an answer says nothing
/// about a code.
const NO_LINK: &str = "this guest link is not open: ask the owner for a new one";
const NO_LEASE: &str = "no guest visit is live for this device: ask the owner for a new link";

#[derive(Clone)]
struct Door<I> {
    authoriser: Authoriser<I>,
    fleet: Fleet,
}

pub fn router<I, S>(authoriser: Authoriser<I>, fleet: Fleet) -> Router<S>
where
    I: Inventory + Clone + Send + Sync + 'static,
    S: Clone + Send + Sync + 'static,
{
    Router::new()
        .route(
            "/workspaces/{name}/threads/{thread}/invite",
            post(invite::<I>),
        )
        .route(
            "/workspaces/{name}/threads/{thread}/guests",
            get(guests::<I>),
        )
        .route("/guests/{id}", delete(end::<I>))
        .route("/guest/join", post(join::<I>))
        .route("/guest/heartbeat", post(heartbeat::<I>))
        .layer(DefaultBodyLimit::max(BODY_LIMIT))
        .with_state(Door { authoriser, fleet })
}

fn refused(status: StatusCode, said: impl Into<String>) -> Refused {
    Refused::Verb {
        status,
        said: said.into(),
    }
}

fn lock(leases: &Leases) -> MutexGuard<'_, lease::Leases> {
    leases.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Tokio's clock, so a test with a paused clock moves it.
fn now() -> Instant {
    tokio::time::Instant::now().into_std()
}

/// Who calls: the address by ADR-0042's rules, then `whois` for the person.
/// A tailnet that cannot answer is 503, because it decides nothing about them.
async fn calling<I: Inventory>(
    authoriser: &Authoriser<I>,
    fleet: &Fleet,
    peer: &Peer,
    headers: &HeaderMap,
) -> Result<Identity, Refused> {
    let from = write::calling_from(authoriser, peer, headers).await?;
    match fleet.rooms.host().identity(from).await {
        Ok(Some(guest)) => Ok(guest),
        Ok(None) => Err(refused(
            StatusCode::FORBIDDEN,
            "Tailscale names no person for this device, so it cannot be a guest",
        )),
        Err(unasked) => Err(refused(
            StatusCode::SERVICE_UNAVAILABLE,
            unasked.to_string(),
        )),
    }
}

/// The lease cookie, and who presents it. No cookie costs no `whois`.
async fn presented<'a, I: Inventory>(
    authoriser: &Authoriser<I>,
    fleet: &Fleet,
    peer: &Peer,
    headers: &'a HeaderMap,
) -> Result<(&'a str, Identity), Refused> {
    let token = passkey::cookie_in(headers, COOKIE)
        .ok_or_else(|| refused(StatusCode::FORBIDDEN, NO_LEASE))?;
    let guest = calling(authoriser, fleet, peer, headers).await?;
    Ok((token, guest))
}

fn no_lease(error: &lease::Refused, guest: &Identity) -> Refused {
    if let lease::Refused::Another(id) = error {
        tracing::warn!(
            "guest lease {id}: node {} sent its cookie and did not open it",
            guest.node
        );
    }
    refused(StatusCode::FORBIDDEN, NO_LEASE)
}

/// The one check of a guest request (decision 3): a live lease whose identity
/// is the caller's. The gate asks it for every guest route but the open, and
/// each handler asks again.
pub(crate) async fn admitted<I: Inventory>(
    authoriser: &Authoriser<I>,
    fleet: &Fleet,
    peer: &Peer,
    headers: &HeaderMap,
) -> Result<Lease, Refused> {
    let (token, guest) = presented(authoriser, fleet, peer, headers).await?;
    lock(&fleet.guests)
        .admit(token, &guest, now())
        .map_err(|error| no_lease(&error, &guest))
}

#[derive(serde::Deserialize)]
#[cfg_attr(test, derive(serde::Serialize))]
struct Invite {
    hours: u64,
}

#[derive(serde::Serialize)]
struct Invited {
    id: String,
    url: String,
}

/// The owner's link to one Chat thread. It asks the store and never ssh, so a
/// thread the store has not seen is **404**.
async fn invite<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Door<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
    Path((name, thread)): Path<(String, String)>,
    Json(asked): Json<Invite>,
) -> Result<Response, Refused> {
    let caller = allowed(&state.authoriser, &from, &headers).await?;
    let cap = Cap::hours(asked.hours).ok_or_else(|| {
        refused(
            StatusCode::BAD_REQUEST,
            "a guest link lasts 1, 4 or 8 hours",
        )
    })?;
    let store = state.fleet.store.as_ref().ok_or_else(write::no_store)?;
    let row = store
        .get(&name, &thread)
        .await
        .map_err(|error| refused(StatusCode::INTERNAL_SERVER_ERROR, chain(&error)))?;
    if row.is_none() {
        return Err(refused(
            StatusCode::NOT_FOUND,
            format!("workspace {name} has no thread {thread}"),
        ));
    }
    let origin = write::dashboard_origin(&state.authoriser, &state.fleet)
        .await
        .ok_or_else(|| {
            refused(
                StatusCode::SERVICE_UNAVAILABLE,
                "this hub does not know its HTTPS address yet, so it cannot make a link: try again in a minute",
            )
        })?;
    let thread = Thread {
        workspace: name,
        thread,
    };
    let said = format!("{}/{}", thread.workspace, thread.thread);
    let invited = lock(&state.fleet.guests)
        .invite(thread, cap, now())
        .ok_or_else(|| {
            refused(
                StatusCode::INTERNAL_SERVER_ERROR,
                "this machine has no entropy for a link",
            )
        })?;
    tracing::info!(
        "guest lease {}: a {} h link to {said}, made by {}",
        invited.id,
        asked.hours,
        caller.node
    );
    let made = Invited {
        url: format!("{origin}/join/{}", invited.code),
        id: invited.id,
    };
    Ok((StatusCode::CREATED, Json(made)).into_response())
}

/// One link or one visit, as the owner's page reads it. The times are whole
/// seconds, and it holds no code and no token.
#[derive(serde::Serialize)]
struct Guest {
    id: String,
    opened: bool,
    since: u64,
    left: u64,
}

impl From<lease::Guest> for Guest {
    fn from(guest: lease::Guest) -> Self {
        Self {
            id: guest.id,
            opened: guest.opened,
            since: guest.since.as_secs(),
            left: guest.left.as_secs(),
        }
    }
}

/// Who holds a link or a visit to one thread. It reads memory only, so a
/// thread that nobody was invited to is an empty list and never a 404.
async fn guests<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Door<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
    Path((workspace, thread)): Path<(String, String)>,
) -> Result<Json<Vec<Guest>>, Refused> {
    reading(&state.authoriser, &from, &headers).await?;
    let thread = Thread { workspace, thread };
    let seen = lock(&state.fleet.guests).on(&thread, now());
    Ok(Json(seen.into_iter().map(Guest::from).collect()))
}

/// *End*: the lease is gone, or the link when nobody opened it.
async fn end<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Door<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<StatusCode, Refused> {
    let caller = allowed(&state.authoriser, &from, &headers).await?;
    if !lock(&state.fleet.guests).end(&id, now()) {
        return Err(refused(
            StatusCode::NOT_FOUND,
            "no guest link or visit has that id",
        ));
    }
    tracing::info!("guest lease {id}: ended by {}", caller.node);
    Ok(StatusCode::NO_CONTENT)
}

#[derive(serde::Deserialize)]
#[cfg_attr(test, derive(serde::Serialize))]
struct Join {
    code: String,
}

/// The open (decision 2). The caller is named first, so a tailnet that cannot
/// answer spends no code.
async fn join<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Door<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
    Json(asked): Json<Join>,
) -> Result<Response, Refused> {
    let guest = calling(&state.authoriser, &state.fleet, &from, &headers).await?;
    let (token, lease) = lock(&state.fleet.guests)
        .open(&asked.code, guest, now())
        .map_err(|_| refused(StatusCode::FORBIDDEN, NO_LINK))?;
    tracing::info!(
        "guest lease {}: opened by node {}",
        lease.id,
        lease.guest.node
    );
    let cookie = format!(
        "{COOKIE}={token}; Secure; HttpOnly; SameSite=Strict; Path=/; Max-Age={}",
        lease.cap.length().as_secs()
    );
    Ok((StatusCode::NO_CONTENT, [(header::SET_COOKIE, cookie)]).into_response())
}

async fn heartbeat<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Door<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
) -> Result<StatusCode, Refused> {
    let (token, guest) = presented(&state.authoriser, &state.fleet, &from, &headers).await?;
    lock(&state.fleet.guests)
        .beat(token, &guest, now())
        .map_err(|error| no_lease(&error, &guest))?;
    Ok(StatusCode::NO_CONTENT)
}

/// The invite's answer, the list and the two bodies the browser writes, for
/// the check in [`crate::contract`].
#[cfg(test)]
pub(crate) fn answers() -> Vec<(&'static str, &'static str, serde_json::Value)> {
    vec![
        (
            "guestInvite",
            "GuestInvite",
            serde_json::json!(Invite { hours: 4 }),
        ),
        (
            "guestInvited",
            "GuestInvited",
            serde_json::json!(Invited {
                id: "0123456789abcdef0123456789abcdef".to_owned(),
                url: "https://hub.example.ts.net:8443/join/fedcba9876543210fedcba9876543210"
                    .to_owned(),
            }),
        ),
        (
            "guests",
            "Guest[]",
            serde_json::json!([
                Guest {
                    id: "0123456789abcdef0123456789abcdef".to_owned(),
                    opened: true,
                    since: 720,
                    left: 13_680,
                },
                Guest {
                    id: "89abcdef0123456789abcdef01234567".to_owned(),
                    opened: false,
                    since: 60,
                    left: 1740,
                },
            ]),
        ),
        (
            "guestJoin",
            "GuestJoin",
            serde_json::json!(Join {
                code: "fedcba9876543210fedcba9876543210".to_owned(),
            }),
        ),
    ]
}
