//! The delegation routes ([ADR-0049]): the owner lends one hub account
//! *start*, *steer* and *stop* on Chat threads in named workspaces.
//!
//! **The name is *delegation*.** `tasks.rs` and `yantra_core::delegate` are
//! ADR-0033's delegated tasks, which are another thing.
//!
//! **Two sets of routes.** `/api/delegations` is the owner's: the list, the
//! approval and the revoke. An approval needs a full session cookie and a
//! fresh passkey assertion whose ceremony holds the terms (decision 3).
//! `/api/delegated` is the delegate's, and `write::delegate_may` opens
//! nothing else to it. Each handler there asks [`delegate`] itself, and each
//! use checks the delegation, the workspace and the thread again.
//!
//! **The uses and the budget are in memory** (decisions 10 and 12), so a
//! restart forgets them and the last message of each thread. The rows are in
//! `passkeys.toml`, and each thread's account is in the thread store.
//!
//! **No `GET` here awaits ssh** ([ADR-0019]). A task reads a thread's last
//! message and pull request when its turn ends, and the reads serve that.
//! A prompt awaits ssh, because it is a write that a caller sends once.
//!
//! Q5 holds: one line for each use names the account, the action, the
//! workspace, the thread, and the prompt's length and SHA-256. No line holds
//! the prompt.
//!
//! [ADR-0019]: ../../../docs/adr/0019-a-probe-that-asks-a-machine-is-a-post.md
//! [ADR-0049]: ../../../docs/adr/0049-the-owner-delegates-chat-threads-to-a-hub-account.md

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::body::Bytes;
use axum::extract::{ConnectInfo, DefaultBodyLimit, Path, RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use sha2::{Digest, Sha256};
use tokio::sync::watch;
use webauthn_rs::prelude::{PublicKeyCredential, RequestChallengeResponse};
use yantra_core::chat::PermissionMode;
use yantra_core::inventory::Inventory;
use yantra_core::{delegate, github, notify, ssh, thread, workspace};

use crate::chat::{self, Doing, Prompted};
use crate::heartbeat::Fleet;
use crate::passkey::{self, Delegation, Lent, Terms};
use crate::store::{Row, Status, Store};
use crate::write::{Authoriser, Peer, Refused, Who, chain, identify, no_store};

/// A prompt's size limit (decision 7).
const PROMPT_LIMIT: usize = 16 * 1024;
/// A delegated body is a prompt and a few names.
const BODY_LIMIT: usize = PROMPT_LIMIT * 2;
/// The turns one delegation runs at one time (decision 10).
const RUNNING: usize = 3;
/// The prompts one delegation sends in any 24 hours (decision 10).
const DAILY: usize = 30;
const DAY: u64 = 24 * 60 * 60;
/// What the Delegations section shows of each delegation (decision 12).
const USES: usize = 50;
const REFUSALS: usize = 10;
/// The threads whose last message one delegation keeps in memory.
const SEEN: usize = 64;
/// Lowers [`DAILY`] for the podman test. A release build ignores it.
const DAILY_ENV: &str = "YANTRA_DELEGATION_DAILY";
/// Where a delegation's push opens the dashboard.
const PAGE: &str = "/settings/delegations";

/// One accepted prompt or stop, as the Delegations section lists it.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct Use {
    at: u64,
    action: &'static str,
    workspace: String,
    thread: String,
    prompt_bytes: usize,
    prompt_sha256: String,
}

/// One refused call of a delegate.
#[derive(Debug, Clone, serde::Serialize)]
struct Refusal {
    at: u64,
    /// The action, or the method and path of a route outside the delegation.
    action: String,
    status: u16,
    said: String,
}

/// What a task read of a thread when its turn ended.
#[derive(Debug, Clone, Default)]
struct Seen {
    last_message: Option<String>,
    pull: Option<String>,
}

#[derive(Default)]
struct Account {
    /// When each prompt was accepted, in Unix seconds, for [`DAILY`].
    prompts: VecDeque<u64>,
    /// Each thread with a turn this account's prompt started, by
    /// `workspace/thread`, and the prompts for it that are being sent now.
    running: HashMap<String, usize>,
    /// Starts whose thread has no id yet. Each holds one of [`RUNNING`].
    starting: usize,
    uses: VecDeque<Use>,
    refused: VecDeque<Refusal>,
    seen: VecDeque<(String, Seen)>,
}

struct Shared {
    accounts: Mutex<HashMap<String, Account>>,
    /// Bumped when a delegated turn settles and when a delegation goes, so
    /// each open wait looks again.
    changed: watch::Sender<u64>,
    daily: usize,
}

/// Which count a prompt is past (decision 10).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Limit {
    Running,
    Daily,
}

/// What this daemon remembers of each delegation's use. In memory only.
#[derive(Clone)]
pub struct Delegations(Arc<Shared>);

impl Default for Delegations {
    fn default() -> Self {
        let lowered = cfg!(debug_assertions)
            .then(|| std::env::var(DAILY_ENV).ok()?.parse().ok())
            .flatten();
        Self::limited(lowered.map_or(DAILY, |daily: usize| daily.min(DAILY)))
    }
}

impl std::fmt::Debug for Delegations {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Delegations")
    }
}

fn key(workspace: &str, thread: &str) -> String {
    format!("{workspace}/{thread}")
}

impl Delegations {
    fn limited(daily: usize) -> Self {
        Self(Arc::new(Shared {
            accounts: Mutex::default(),
            changed: watch::Sender::default(),
            daily,
        }))
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, Account>> {
        self.0
            .accounts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Takes one prompt of `account`'s budget for the thread `key` names, or
    /// for a thread that has no id yet. One lock decides, before any await,
    /// so prompts sent at once cannot all pass.
    fn reserve(&self, account: &str, key: Option<&str>, now: u64) -> Result<Reserved, Limit> {
        let mut accounts = self.lock();
        let held = accounts.entry(account.to_owned()).or_default();
        while held.prompts.front().is_some_and(|at| at + DAY <= now) {
            held.prompts.pop_front();
        }
        if held.prompts.len() >= self.0.daily {
            return Err(Limit::Daily);
        }
        let slot = key.is_none_or(|key| !held.running.contains_key(key));
        if slot && held.running.len() + held.starting >= RUNNING {
            return Err(Limit::Running);
        }
        match key.and_then(|key| held.running.get_mut(key)) {
            Some(sending) => *sending += 1,
            None => held.starting += 1,
        }
        held.prompts.push_back(now);
        Ok(Reserved {
            delegations: self.clone(),
            account: account.to_owned(),
            key: key.map(str::to_owned),
            slot,
            at: now,
            kept: false,
        })
    }

    fn used(&self, account: &str, used: Use) {
        let mut accounts = self.lock();
        let uses = &mut accounts.entry(account.to_owned()).or_default().uses;
        uses.push_front(used);
        uses.truncate(USES);
    }

    /// Keeps one refused call of `account`. `said` is this daemon's own words.
    pub(crate) fn refuse(&self, account: &str, action: &str, status: StatusCode, said: &str) {
        let mut accounts = self.lock();
        let refused = &mut accounts.entry(account.to_owned()).or_default().refused;
        refused.push_front(Refusal {
            at: now(),
            action: action.chars().take(120).collect(),
            status: status.as_u16(),
            said: said.to_owned(),
        });
        refused.truncate(REFUSALS);
    }

    /// Marks a thread whose turn runs with nothing following it, as after a
    /// restart or a turn the owner sent. `true` is a thread to follow now.
    fn adopt(&self, account: &str, key: &str) -> bool {
        let mut accounts = self.lock();
        let held = accounts.entry(account.to_owned()).or_default();
        held.running.insert(key.to_owned(), 0).is_none()
    }

    fn running(&self, account: &str, key: &str) -> bool {
        self.lock()
            .get(account)
            .is_some_and(|held| held.running.contains_key(key))
    }

    fn seen(&self, account: &str, key: &str) -> Seen {
        let accounts = self.lock();
        let seen = accounts
            .get(account)
            .and_then(|held| held.seen.iter().find(|(of, _)| of == key));
        seen.map(|(_, seen)| seen.clone()).unwrap_or_default()
    }

    fn history(&self, account: &str) -> (Vec<Use>, Vec<Refusal>) {
        let accounts = self.lock();
        accounts.get(account).map_or_else(Default::default, |held| {
            (
                held.uses.iter().cloned().collect(),
                held.refused.iter().cloned().collect(),
            )
        })
    }

    /// Forgets `account`, and ends its open waits.
    fn forget(&self, account: &str) {
        self.lock().remove(account);
        self.0.changed.send_modify(|count| *count += 1);
    }
}

/// One prompt taken from a budget. Dropped before [`Self::keep`], it gives
/// the prompt back: a prompt that started no turn does not count.
struct Reserved {
    delegations: Delegations,
    account: String,
    key: Option<String>,
    /// It holds one of [`RUNNING`], because its thread ran no turn.
    slot: bool,
    at: u64,
    kept: bool,
}

impl Reserved {
    /// The prompt was accepted for the thread `key` names. `true` is a
    /// thread that nothing follows yet.
    fn keep(mut self, key: &str) -> bool {
        self.kept = true;
        let mut accounts = self.delegations.lock();
        let Some(held) = accounts.get_mut(&self.account) else {
            return false;
        };
        if self.slot {
            held.starting = held.starting.saturating_sub(1);
            return held.running.insert(key.to_owned(), 0).is_none();
        }
        if let Some(sending) = held.running.get_mut(key) {
            *sending = sending.saturating_sub(1);
        }
        false
    }
}

impl Drop for Reserved {
    fn drop(&mut self) {
        if self.kept {
            return;
        }
        let mut accounts = self.delegations.lock();
        let Some(held) = accounts.get_mut(&self.account) else {
            return;
        };
        if self.slot {
            held.starting = held.starting.saturating_sub(1);
        } else if let Some(sending) = self.key.as_ref().and_then(|key| held.running.get_mut(key)) {
            *sending = sending.saturating_sub(1);
        }
        if let Some(found) = held.prompts.iter().rposition(|at| *at == self.at) {
            held.prompts.remove(found);
        }
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

fn verb(status: StatusCode, said: impl Into<String>) -> Refused {
    Refused::Verb {
        status,
        said: said.into(),
    }
}

#[derive(Clone)]
struct Lending<I> {
    authoriser: Authoriser<I>,
    fleet: Fleet,
}

pub fn router<I, S>(authoriser: Authoriser<I>, fleet: Fleet) -> Router<S>
where
    I: Inventory + Clone + Send + Sync + 'static,
    S: Clone + Send + Sync + 'static,
{
    let delegated: Router<Lending<I>> = Router::new()
        .route("/delegated", get(own::<I>))
        .route("/delegated/threads", get(threads::<I>).post(start::<I>))
        .route("/delegated/threads/{thread}", get(read::<I>))
        .route("/delegated/threads/{thread}/prompt", post(prompt::<I>))
        .route("/delegated/threads/{thread}/stop", post(stop::<I>))
        .route("/delegated/threads/{thread}/wait", get(wait::<I>))
        .layer(DefaultBodyLimit::max(BODY_LIMIT));
    Router::new()
        .route("/delegations", get(listed::<I>))
        .route("/delegations/approve/start", post(approve_start::<I>))
        .route("/delegations/approve/finish", post(approve_finish::<I>))
        .route("/delegations/{account}", delete(revoke::<I>))
        .merge(delegated)
        .with_state(Lending { authoriser, fleet })
}

/// One delegation as the owner's screen lists it.
#[derive(Debug, serde::Serialize)]
struct Shown {
    account: String,
    passkey: String,
    made: u64,
    ends: u64,
    mode: PermissionMode,
    workspaces: Vec<Lent>,
    uses: Vec<Use>,
    refused: Vec<Refusal>,
}

impl Shown {
    fn of(row: Delegation, delegations: &Delegations) -> Self {
        let (uses, refused) = delegations.history(&row.account);
        Self {
            account: row.account,
            passkey: row.passkey,
            made: row.made,
            ends: row.ends,
            mode: row.mode,
            workspaces: row.workspaces,
            uses,
            refused,
        }
    }
}

#[derive(Debug, serde::Serialize)]
struct Listed {
    /// This hub's name, for *started by biswa on yantra-box*.
    hub: Option<String>,
    delegations: Vec<Shown>,
}

/// `GET /api/delegations` and `yantra delegation list`: each delegation with
/// its last uses and refused calls. The owner's read-only session reads it.
async fn listed<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Lending<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
) -> Result<Json<Listed>, Refused> {
    crate::write::reading(&state.authoriser, &from, &headers).await?;
    let delegations = state.authoriser.passkeys().delegations().into_iter();
    Ok(Json(Listed {
        hub: hub(&state.fleet).await,
        delegations: delegations
            .map(|row| Shown::of(row, &state.fleet.delegations))
            .collect(),
    }))
}

/// This hub's machine name, from the last tailnet look.
async fn hub(fleet: &Fleet) -> Option<String> {
    let model = fleet.model.read().await;
    let machines = model.machines.as_deref()?.value().as_ref().ok()?;
    let bound = &fleet.facts.listening_on;
    let here = machines.iter().find(|machine| {
        bound
            .iter()
            .any(|address| machine.addresses.contains(&address.ip()))
    })?;
    Some(here.name.clone())
}

/// The owner with a full session cookie (decision 3). The socket's owner
/// class presents none, and a standing right needs the person.
async fn signed_in<I: Inventory>(
    state: &Lending<I>,
    from: &Peer,
    headers: &HeaderMap,
) -> Result<String, Refused> {
    match identify(&state.authoriser, from, headers).await? {
        Who::Owner(caller, Some(_)) => Ok(caller.node),
        Who::Owner(_, None) => Err(verb(
            StatusCode::FORBIDDEN,
            "a delegation is approved in the dashboard with a passkey tap: Settings, Delegations",
        )),
        Who::Reader(_) => Err(Refused::ReadOnly),
        Who::Agent { .. } => Err(Refused::AgentScope),
        Who::Delegate { .. } => Err(Refused::DelegateScope),
    }
}

/// What an approval is checked against before the passkey prompt, each
/// workspace with the machine and the repository it has now.
async fn checked<I: Inventory + Clone + Send + Sync + 'static>(
    state: &Lending<I>,
    terms: &Terms,
) -> Result<(u32, Vec<Lent>), Refused> {
    let bad = |said: String| verb(StatusCode::BAD_REQUEST, said);
    if ![1, 7, 30].contains(&terms.days) {
        return Err(bad("a delegation lives 1, 7 or 30 days".to_owned()));
    }
    if terms.workspaces.is_empty() {
        return Err(bad("a delegation names at least one workspace".to_owned()));
    }
    let mut names = terms.workspaces.clone();
    names.sort();
    names.dedup();
    if names.len() != terms.workspaces.len() || names.iter().any(|name| name.contains('*')) {
        return Err(bad(
            "a delegation names each workspace once, and there is no wildcard".to_owned(),
        ));
    }
    let (authoriser, account) = (state.authoriser.clone(), terms.account.clone());
    // A lookup of an account reads files, and can ask a directory (I-13).
    let uid = tokio::task::spawn_blocking(move || authoriser.delegable(&account))
        .await
        .map_err(|error| verb(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))??;
    let store = state.fleet.store.as_ref().ok_or_else(no_store)?;
    let mut lent = Vec::new();
    for name in &terms.workspaces {
        let workspace = workspace::load(name).map_err(|error| {
            verb(
                StatusCode::NOT_FOUND,
                format!("workspace {name} does not load: {}", chain(&error)),
            )
        })?;
        let repo = repository(store, &workspace).await?.ok_or_else(|| {
            verb(
                StatusCode::CONFLICT,
                format!(
                    "workspace {name} has no GitHub repository, so it cannot be delegated: a delegation names the repository it lends"
                ),
            )
        })?;
        lent.push(Lent {
            name: name.clone(),
            machine: workspace.machine,
            repo,
        });
    }
    Ok((uid, lent))
}

/// The GitHub repository `workspace` has now: the clone record, else its
/// `origin` on the machine. `None` is a folder with neither.
async fn repository(
    store: &Store,
    workspace: &workspace::Workspace,
) -> Result<Option<String>, Refused> {
    let unreachable = |said: String| verb(StatusCode::SERVICE_UNAVAILABLE, said);
    let machine = ssh::machine_at(&workspace.machine).ok_or_else(|| {
        unreachable("this daemon has no directory for its ssh sockets".to_owned())
    })?;
    let ssh = ssh::Ssh::new(machine).map_err(|error| unreachable(chain(&error)))?;
    Ok(crate::bind::repository(store, workspace, &ssh).await)
}

#[derive(Debug, serde::Serialize)]
struct Begun {
    ceremony: String,
    options: RequestChallengeResponse,
    /// What the tap approves, as the daemon read it.
    workspaces: Vec<Lent>,
}

/// The first half of an approval: the checks, then a passkey prompt whose
/// ceremony holds the terms.
async fn approve_start<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Lending<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
    Json(terms): Json<Terms>,
) -> Result<Json<Begun>, Refused> {
    let node = signed_in(&state, &from, &headers).await?;
    let (uid, lent) = checked(&state, &terms).await?;
    let origin = crate::write::dashboard_origin(&state.authoriser, &state.fleet)
        .await
        .ok_or_else(|| {
            Refused::Unlooked("the hub does not know its MagicDNS name yet".to_owned())
        })?;
    let passkeys = state.authoriser.passkeys();
    let relying = passkeys.relying(&origin).map_err(passkey::refused)?;
    let (ceremony, options) = passkeys
        .delegate_start(&relying, terms, uid, lent.clone(), &node)
        .map_err(unapproved)?;
    Ok(Json(Begun {
        ceremony,
        options,
        workspaces: lent,
    }))
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Finish {
    ceremony: String,
    credential: PublicKeyCredential,
    /// The terms again, so the tap approves what the screen showed.
    terms: Terms,
}

/// The second half: a cookie with no assertion, and an assertion for other
/// terms, make no delegation.
async fn approve_finish<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Lending<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
    Json(asked): Json<Finish>,
) -> Result<(StatusCode, Json<Shown>), Refused> {
    signed_in(&state, &from, &headers).await?;
    let origin = crate::write::dashboard_origin(&state.authoriser, &state.fleet)
        .await
        .ok_or_else(|| {
            Refused::Unlooked("the hub does not know its MagicDNS name yet".to_owned())
        })?;
    let passkeys = state.authoriser.passkeys();
    let relying = passkeys.relying(&origin).map_err(passkey::refused)?;
    let made = passkeys
        .delegate_finish(&relying, &asked.ceremony, &asked.credential, &asked.terms)
        .map_err(unapproved)?;
    tracing::info!(
        "delegation made: account={} workspaces={} days={} with {}",
        made.account,
        made.workspaces.len(),
        asked.terms.days,
        made.passkey
    );
    // A new approval replaces the row, so its uses start again.
    state.fleet.delegations.forget(&made.account);
    told(
        &state.fleet,
        "Delegation approved",
        format!(
            "{} may start Chat threads in {} for {} days.",
            made.account,
            count(made.workspaces.len()),
            asked.terms.days
        ),
    );
    Ok((
        StatusCode::CREATED,
        Json(Shown::of(made, &state.fleet.delegations)),
    ))
}

/// [`passkey::refused`], but a passkey this hub does not hold is a 403 here.
/// The caller is signed in, and a 401 would tell the dashboard that it is not.
fn unapproved(error: passkey::Error) -> Refused {
    match error {
        passkey::Error::Unknown => verb(
            StatusCode::FORBIDDEN,
            "this passkey is not enrolled on this hub, so it approves nothing. Approve from a device that Settings, Devices lists",
        ),
        other => passkey::refused(other),
    }
}

fn count(workspaces: usize) -> String {
    match workspaces {
        1 => "1 workspace".to_owned(),
        many => format!("{many} workspaces"),
    }
}

/// `DELETE /api/delegations/{account}` and `yantra delegation revoke`: the
/// owner, by cookie or on the socket, and no fresh tap, because it takes a
/// right away (decision 13).
async fn revoke<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Lending<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
    Path(account): Path<String>,
) -> Result<StatusCode, Refused> {
    let caller = crate::write::allowed(&state.authoriser, &from, &headers).await?;
    let revoked = state
        .authoriser
        .passkeys()
        .revoke_delegation(&account)
        .map_err(passkey::refused)?;
    if revoked.is_none() {
        return Err(verb(
            StatusCode::NOT_FOUND,
            format!("the account {account} holds no delegation"),
        ));
    }
    tracing::info!("delegation revoked: account={account} for {}", caller.node);
    self::revoked(&state.fleet, &account).await;
    Ok(StatusCode::NO_CONTENT)
}

/// What follows a row that a revoke or a removed passkey dropped: the
/// account's waits end and the turns of its threads stop. The threads and the
/// worktrees stay (decision 13).
pub(crate) async fn revoked(fleet: &Fleet, account: &str) {
    fleet.delegations.forget(account);
    let rows = match &fleet.store {
        Some(store) => store.opened_by(account).await.unwrap_or_else(|error| {
            tracing::warn!(
                "delegation revoked: the threads of {account} were not read: {}",
                chain(&error)
            );
            Vec::new()
        }),
        None => Vec::new(),
    };
    let stopped = rows
        .iter()
        .filter(|row| fleet.chats.stop(&row.workspace, &row.id, true))
        .count();
    tracing::info!("delegation revoked: account={account} stopped={stopped}");
    told(
        fleet,
        "Delegation revoked",
        format!("{account} starts no more Chat threads. Its threads stay."),
    );
}

/// Drops each delegation that ended by date and says so once. A turn that
/// runs is left to finish (decision 13). `main.rs` calls it each minute.
pub(crate) fn sweep(fleet: &Fleet, passkeys: &passkey::Passkeys) {
    let ended = passkeys.end_delegations().unwrap_or_else(|error| {
        tracing::warn!("an ended delegation stays in the file: {}", chain(&error));
        Vec::new()
    });
    for row in ended {
        tracing::info!("delegation ended: account={}", row.account);
        fleet.delegations.forget(&row.account);
        told(
            fleet,
            "Delegation ended",
            format!("The delegation of {} reached its end date.", row.account),
        );
    }
}

/// One push and one relay message, sent beside the request (ADR-0047).
fn told(fleet: &Fleet, title: &str, body: String) {
    let (push, title) = (fleet.push.clone(), title.to_owned());
    tokio::spawn(async move {
        let message = notify::Message {
            body,
            title: Some(title),
            priority: None,
            click: None,
            path: Some(PAGE.to_owned()),
        };
        // Read here, because a `Relay` is not `Clone`.
        let relay = notify::from_env();
        if let Err(error) = crate::notify::told(push.as_ref(), relay.as_ref(), message).await {
            tracing::warn!("a delegation's change was not notified: {error}");
        }
    });
}

/// The delegation of the account that calls. These routes serve a delegate
/// only, so the gate is not the one check.
async fn delegate<I: Inventory>(
    state: &Lending<I>,
    from: &Peer,
    headers: &HeaderMap,
) -> Result<Delegation, Refused> {
    match identify(&state.authoriser, from, headers).await? {
        Who::Delegate { delegation, .. } => Ok(delegation),
        Who::Owner(..) | Who::Reader(_) => Err(verb(
            StatusCode::FORBIDDEN,
            "these routes serve an account that holds a delegation. The owner starts, steers and stops every thread in the dashboard",
        )),
        Who::Agent { .. } => Err(Refused::AgentScope),
    }
}

/// Keeps a refusal for the Delegations section, and passes the result on.
fn noted<T>(
    delegations: &Delegations,
    account: &str,
    action: &str,
    result: Result<T, Refused>,
) -> Result<T, Refused> {
    if let Err(Refused::Verb { status, said }) = &result {
        delegations.refuse(account, action, *status, said);
    }
    result
}

/// A body under `deny_unknown_fields`, so a mode, a model, a harness or a
/// machine is a 400: the daemon supplies each (decision 7).
fn body<T: serde::de::DeserializeOwned>(bytes: &Bytes) -> Result<T, Refused> {
    serde_json::from_slice(bytes).map_err(|error| {
        verb(
            StatusCode::BAD_REQUEST,
            format!("a delegated request names a workspace or a thread, and a prompt: {error}"),
        )
    })
}

fn sized(prompt: &str) -> Result<(), Refused> {
    if prompt.len() > PROMPT_LIMIT {
        return Err(verb(
            StatusCode::PAYLOAD_TOO_LARGE,
            format!("a prompt is at most {PROMPT_LIMIT} bytes"),
        ));
    }
    if prompt.trim().is_empty() {
        return Err(verb(StatusCode::BAD_REQUEST, "a prompt needs some text"));
    }
    Ok(())
}

fn outside(said: String) -> Refused {
    verb(
        StatusCode::FORBIDDEN,
        format!("{said}. The owner approves it in the dashboard: Settings, Delegations"),
    )
}

/// The row of `lent` that names workspace `name`, when the workspace still
/// has the machine it had at approval (decision 6).
fn named<'a>(lent: &'a Delegation, name: &str) -> Result<&'a Lent, Refused> {
    let scope = lent
        .workspaces
        .iter()
        .find(|scope| scope.name == name)
        .ok_or_else(|| outside(format!("the delegation does not name workspace {name}")))?;
    let workspace =
        workspace::load(name).map_err(|_| outside(format!("workspace {name} no longer loads")))?;
    if workspace.machine != scope.machine {
        return Err(changed(name));
    }
    Ok(scope)
}

fn changed(name: &str) -> Refused {
    outside(format!(
        "workspace {name} changed its machine or its repository after the approval"
    ))
}

/// The thread `id`, when `lent`'s account opened it and its workspace is
/// still in scope. One refusal for every other thread, the owner's and a
/// missing one, so an answer names no thread of another's.
async fn owned(fleet: &Fleet, lent: &Delegation, id: &str) -> Result<Row, Refused> {
    let store = fleet.store.as_ref().ok_or_else(no_store)?;
    let rows = store
        .opened_by(&lent.account)
        .await
        .map_err(|error| verb(StatusCode::INTERNAL_SERVER_ERROR, chain(&error)))?;
    // A home thread has no workspace, so no delegation covers it.
    let row = rows
        .into_iter()
        .find(|row| row.id == id && !row.workspace.is_empty())
        .ok_or_else(|| {
            verb(
                StatusCode::FORBIDDEN,
                format!("thread {id} is not one that this account's delegation opened"),
            )
        })?;
    let scope = named(lent, &row.workspace)?;
    if row.machine != scope.machine || row.repo.as_deref().is_some_and(|repo| repo != scope.repo) {
        return Err(changed(&row.workspace));
    }
    Ok(row)
}

#[derive(Debug, serde::Serialize)]
struct Own {
    account: String,
    mode: PermissionMode,
    ends: u64,
    workspaces: Vec<String>,
}

/// `GET /api/delegated`: the caller's own delegation (decision 9).
async fn own<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Lending<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
) -> Result<Json<Own>, Refused> {
    let lent = delegate(&state, &from, &headers).await?;
    Ok(Json(Own {
        account: lent.account,
        mode: lent.mode,
        ends: lent.ends,
        workspaces: lent
            .workspaces
            .into_iter()
            .map(|scope| scope.name)
            .collect(),
    }))
}

/// One thread as its delegate reads it (decision 9). `last_message` and
/// `pull` are what a task read when the thread's last delegated turn ended.
#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct Thread {
    thread: String,
    workspace: String,
    branch: String,
    title: Option<String>,
    /// `running`, `idle` or `gone`.
    state: &'static str,
    pull: Option<String>,
    last_message: Option<String>,
}

impl Thread {
    fn of(fleet: &Fleet, account: &str, row: Row) -> Self {
        let key = key(&row.workspace, &row.id);
        let working = matches!(
            fleet.chats.doing_in(&row.workspace, &row.id),
            Some(Doing::Working(_))
        );
        let state = if working || fleet.delegations.running(account, &key) {
            "running"
        } else if row.status == Status::Gone {
            "gone"
        } else {
            "idle"
        };
        let seen = fleet.delegations.seen(account, &key);
        Self {
            thread: row.id,
            workspace: row.workspace,
            branch: row.branch,
            title: row.title,
            state,
            pull: seen.pull,
            last_message: seen.last_message,
        }
    }
}

/// `GET /api/delegated/threads`: the threads this account opened.
async fn threads<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Lending<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
) -> Result<Json<Vec<Thread>>, Refused> {
    let lent = delegate(&state, &from, &headers).await?;
    let store = state.fleet.store.as_ref().ok_or_else(no_store)?;
    let rows = store
        .opened_by(&lent.account)
        .await
        .map_err(|error| verb(StatusCode::INTERNAL_SERVER_ERROR, chain(&error)))?;
    let named = |row: &Row| {
        lent.workspaces
            .iter()
            .any(|scope| scope.name == row.workspace)
    };
    Ok(Json(
        rows.into_iter()
            .filter(named)
            .map(|row| Thread::of(&state.fleet, &lent.account, row))
            .collect(),
    ))
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Start {
    workspace: String,
    prompt: String,
    /// `owner/repo#n`, in the workspace's own repository.
    #[serde(default)]
    issue: Option<String>,
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Steer {
    prompt: String,
}

/// What a prompt came to.
#[derive(Debug, serde::Serialize)]
struct Sent {
    #[serde(flatten)]
    thread: Thread,
    /// A turn ran, so this prompt waits for its end.
    queued: bool,
}

fn limited(limit: Limit) -> Refused {
    let said = match limit {
        Limit::Running => format!(
            "the limit `running` is reached: a delegation runs {RUNNING} turns at one time. Wait for one to end, or stop one"
        ),
        Limit::Daily => {
            format!("the limit `daily` is reached: a delegation sends {DAILY} prompts in 24 hours")
        }
    };
    verb(StatusCode::TOO_MANY_REQUESTS, said)
}

fn unsent(unsent: chat::Unprompted) -> Refused {
    verb(unsent.status, unsent.said)
}

/// `POST /api/delegated/threads` and `yantra chat new --prompt`: opens a
/// thread in a named workspace and starts its first turn (decision 7).
async fn start<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Lending<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
    bytes: Bytes,
) -> Result<(StatusCode, Json<Sent>), Refused> {
    let lent = delegate(&state, &from, &headers).await?;
    let started = started(&state.fleet, &lent, &bytes).await;
    noted(&state.fleet.delegations, &lent.account, "start", started)
        .map(|sent| (StatusCode::CREATED, Json(sent)))
}

async fn started(fleet: &Fleet, lent: &Delegation, bytes: &Bytes) -> Result<Sent, Refused> {
    let asked: Start = body(bytes)?;
    sized(&asked.prompt)?;
    let scope = named(lent, &asked.workspace)?;
    let store = fleet.store.as_ref().ok_or_else(no_store)?;
    let issue = asked.issue.as_deref().map(|issue| in_scope(issue, scope));
    let issue = issue.transpose()?;
    let reserved = fleet
        .delegations
        .reserve(&lent.account, None, now())
        .map_err(limited)?;
    let workspace = workspace::load(&asked.workspace)
        .map_err(|_| outside(format!("workspace {} no longer loads", asked.workspace)))?;
    if repository(store, &workspace).await?.as_deref() != Some(scope.repo.as_str()) {
        return Err(changed(&asked.workspace));
    }
    let (thread, text) = match issue {
        None => (None, asked.prompt.clone()),
        Some(issue) => {
            let opened = from_issue(fleet, store, lent, &asked.workspace, &issue).await?;
            let text = format!("{}\n\n{}", opened.draft, asked.prompt);
            (Some(opened.thread), text)
        }
    };
    send(
        fleet,
        lent,
        reserved,
        &asked.workspace,
        thread,
        text,
        &asked.prompt,
    )
    .await
}

/// The issue `named`, which must be in the workspace's own repository: the
/// daemon reads it with its own grant, so another repository's text would
/// leave the scope.
fn in_scope(named: &str, scope: &Lent) -> Result<github::IssueRef, Refused> {
    let issue: github::IssueRef = named
        .parse()
        .map_err(|error: github::Error| verb(StatusCode::BAD_REQUEST, error.to_string()))?;
    if !format!("{}/{}", issue.owner, issue.repo).eq_ignore_ascii_case(&scope.repo) {
        return Err(outside(format!(
            "the issue {issue} is not in {}, the repository of workspace {}",
            scope.repo, scope.name
        )));
    }
    Ok(issue)
}

/// Opens a thread from `issue`, as `threads/new` does, and names the account
/// on its row before any prompt.
async fn from_issue(
    fleet: &Fleet,
    store: &Store,
    lent: &Delegation,
    name: &str,
    issue: &github::IssueRef,
) -> Result<thread::Opened, Refused> {
    let refuse = |error: thread::Failed| verb(crate::write::from_thread(&error), chain(&error));
    let token = fleet
        .github
        .token()
        .await
        .ok_or_else(|| refuse(thread::Failed::Github(github::Error::NoGrant)))?;
    let opened = thread::start(name, issue, &github::Github::default(), &token)
        .await
        .map_err(refuse)?;
    crate::write::bind_new(store, name, &opened).await;
    let machine = workspace::load(name).map(|workspace| workspace.machine);
    let kept = store.put_opener(
        name,
        &opened.thread,
        machine.as_deref().unwrap_or_default(),
        &opened.branch,
        &opened.worktree,
        &lent.account,
    );
    kept.await
        .map_err(|error| verb(StatusCode::INTERNAL_SERVER_ERROR, chain(&error)))?;
    Ok(opened)
}

/// `POST /api/delegated/threads/{thread}/prompt` and `yantra chat send`:
/// starts a turn on an idle thread, or steers the turn that runs.
async fn prompt<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Lending<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
    Path(id): Path<String>,
    bytes: Bytes,
) -> Result<Json<Sent>, Refused> {
    let lent = delegate(&state, &from, &headers).await?;
    let steered = async {
        let asked: Steer = body(&bytes)?;
        sized(&asked.prompt)?;
        let row = owned(&state.fleet, &lent, &id).await?;
        let key = key(&row.workspace, &row.id);
        let delegations = &state.fleet.delegations;
        let reserved = delegations
            .reserve(&lent.account, Some(&key), now())
            .map_err(limited)?;
        let (fleet, text) = (&state.fleet, asked.prompt.clone());
        send(
            fleet,
            &lent,
            reserved,
            &row.workspace,
            Some(row.id),
            text,
            &asked.prompt,
        )
        .await
    };
    noted(
        &state.fleet.delegations,
        &lent.account,
        "steer",
        steered.await,
    )
    .map(Json)
}

/// Sends `text` through the code a `turn` frame enters, then logs the use
/// and follows the thread to its turn's end. `prompt` is the delegate's own
/// part of `text`, which the log measures.
async fn send(
    fleet: &Fleet,
    lent: &Delegation,
    reserved: Reserved,
    workspace: &str,
    thread: Option<String>,
    text: String,
    prompt: &str,
) -> Result<Sent, Refused> {
    let (chats, account) = (fleet.chats.clone(), lent.account.as_str());
    let (thread, prompted) = chat::lend(
        chats,
        workspace,
        thread.as_deref(),
        account,
        text,
        lent.mode,
    )
    .await
    .map_err(unsent)?;
    let action = match prompted {
        Prompted::Queued => "steer",
        Prompted::Started => "start",
    };
    let used = Use {
        at: now(),
        action,
        workspace: workspace.to_owned(),
        thread: thread.clone(),
        prompt_bytes: prompt.len(),
        prompt_sha256: sha256(prompt),
    };
    tracing::info!(
        "delegated {action}: account={account} workspace={workspace} thread={thread} prompt_bytes={} prompt_sha256={}",
        used.prompt_bytes,
        used.prompt_sha256
    );
    fleet.delegations.used(account, used);
    if reserved.keep(&key(workspace, &thread)) {
        tokio::spawn(follow(
            fleet.clone(),
            lent.clone(),
            workspace.to_owned(),
            thread.clone(),
        ));
    }
    let store = fleet.store.as_ref().ok_or_else(no_store)?;
    let row = store.get(workspace, &thread).await.ok().flatten();
    let row =
        row.ok_or_else(|| verb(StatusCode::INTERNAL_SERVER_ERROR, "the thread has no row"))?;
    Ok(Sent {
        thread: Thread::of(fleet, account, row),
        queued: prompted == Prompted::Queued,
    })
}

fn sha256(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Follows a thread until no delegated turn runs or waits in it, then keeps
/// its last message and its pull request and frees its place in the budget.
/// It is the one place here that reads a machine after a prompt.
async fn follow(fleet: Fleet, lent: Delegation, workspace: String, thread: String) {
    let key = key(&workspace, &thread);
    loop {
        fleet.chats.idle(&workspace, &thread).await;
        let seen = Seen {
            last_message: chat::last_reply(fleet.chats.clone(), &workspace, &thread)
                .await
                .unwrap_or_else(|said| {
                    tracing::warn!(
                        "delegated thread {thread}: its last message was not read: {said}"
                    );
                    None
                }),
            pull: pull(&fleet, &lent, &workspace, &thread).await,
        };
        let mut accounts = fleet.delegations.lock();
        let Some(held) = accounts.get_mut(&lent.account) else {
            return;
        };
        // A prompt that came while this read ran is followed too.
        if held.running.get(&key).is_some_and(|sending| *sending > 0)
            || fleet.chats.turning(&workspace, &thread)
        {
            continue;
        }
        held.running.remove(&key);
        held.seen.retain(|(of, _)| *of != key);
        held.seen.push_front((key, seen));
        held.seen.truncate(SEEN);
        drop(accounts);
        fleet.delegations.0.changed.send_modify(|count| *count += 1);
        return;
    }
}

/// The URL of the pull request from the thread's branch, when its upstream
/// is the repository the delegation names. An agent can rewrite a remote, so
/// any other upstream is not read.
async fn pull(fleet: &Fleet, lent: &Delegation, name: &str, id: &str) -> Option<String> {
    let scope = lent.workspaces.iter().find(|scope| scope.name == name)?;
    let token = fleet.github.token().await?;
    let workspace = workspace::load(name).ok()?;
    let ssh = ssh::Ssh::new(ssh::machine_at(&workspace.machine)?).ok()?;
    let listed = thread::listed(&ssh, &workspace).await.ok()?;
    let found = listed
        .into_iter()
        .find(|found| thread::name(&found.place) == id)?;
    let (url, branch) = found.upstream?;
    let (owner, repo) = github::repo_of(&url)?;
    if !format!("{owner}/{repo}").eq_ignore_ascii_case(&scope.repo) {
        return None;
    }
    let pull = github::Github::default()
        .pull_for_head(&token, &owner, &repo, &branch)
        .await;
    Some(pull.ok()??.url)
}

/// `GET /api/delegated/threads/{thread}`: the state, the branch, the pull
/// request and the last message, from memory and the store.
async fn read<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Lending<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Thread>, Refused> {
    let lent = delegate(&state, &from, &headers).await?;
    let row = owned(&state.fleet, &lent, &id).await;
    let row = noted(&state.fleet.delegations, &lent.account, "read", row)?;
    Ok(Json(Thread::of(&state.fleet, &lent.account, row)))
}

/// `POST /api/delegated/threads/{thread}/stop` and `yantra chat stop`: the
/// composer's cancel. A thread with no turn answers its state.
async fn stop<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Lending<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Thread>, Refused> {
    let lent = delegate(&state, &from, &headers).await?;
    let row = owned(&state.fleet, &lent, &id).await;
    let row = noted(&state.fleet.delegations, &lent.account, "stop", row)?;
    let stopped = state.fleet.chats.stop(&row.workspace, &row.id, false);
    tracing::info!(
        "delegated stop: account={} workspace={} thread={} stopped={stopped}",
        lent.account,
        row.workspace,
        row.id
    );
    let used = Use {
        at: now(),
        action: "stop",
        workspace: row.workspace.clone(),
        thread: row.id.clone(),
        prompt_bytes: 0,
        prompt_sha256: String::new(),
    };
    state.fleet.delegations.used(&lent.account, used);
    Ok(Json(Thread::of(&state.fleet, &lent.account, row)))
}

/// T3 Code's wait answer, as `tasks.rs` has it.
#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct Waited {
    #[serde(flatten)]
    thread: Thread,
    wait_timed_out: bool,
}

/// `GET /api/delegated/threads/{thread}/wait?timeoutMs=`: answers when the
/// thread's delegated turn has ended, capped as a task's wait is. It waits in
/// memory, and ends when the delegation goes or the daemon shuts down.
async fn wait<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Lending<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
    Path(id): Path<String>,
    RawQuery(query): RawQuery,
) -> Result<Json<Waited>, Refused> {
    let lent = delegate(&state, &from, &headers).await?;
    let limit = limit(query.as_deref()).map_err(|said| verb(StatusCode::BAD_REQUEST, said))?;
    let row = owned(&state.fleet, &lent, &id).await;
    let row = noted(&state.fleet.delegations, &lent.account, "wait", row)?;
    let key = key(&row.workspace, &row.id);
    let (delegations, passkeys) = (&state.fleet.delegations, state.authoriser.passkeys());
    if state.fleet.chats.turning(&row.workspace, &row.id) && delegations.adopt(&lent.account, &key)
    {
        let (fleet, workspace) = (state.fleet.clone(), row.workspace.clone());
        tokio::spawn(follow(fleet, lent.clone(), workspace, row.id.clone()));
    }
    let mut changed = delegations.0.changed.subscribe();
    let mut closing = state.fleet.closing.subscribe();
    let settled = async {
        while delegations.running(&lent.account, &key) {
            if changed.changed().await.is_err() {
                break;
            }
        }
    };
    let timed_out = tokio::select! {
        biased;
        () = settled => false,
        _ = closing.wait_for(|closing| *closing) => {
            return Err(verb(
                StatusCode::SERVICE_UNAVAILABLE,
                "yantrad is shutting down; wait again once it is back",
            ));
        }
        () = tokio::time::sleep(limit) => true,
    };
    // A revoke forgets the account, which ends the wait above.
    if passkeys.delegation(&lent.account, lent.uid).is_none() {
        return Err(Refused::Account(Some(lent.account)));
    }
    Ok(Json(Waited {
        thread: Thread::of(&state.fleet, &lent.account, row),
        wait_timed_out: timed_out,
    }))
}

/// `timeoutMs` and nothing else, capped at [`delegate::WAIT_LIMIT`].
fn limit(query: Option<&str>) -> Result<Duration, String> {
    match query.filter(|query| !query.is_empty()) {
        None => Ok(delegate::WAIT),
        Some(query) => query
            .strip_prefix("timeoutMs=")
            .and_then(|ms| ms.parse().ok())
            .map(|ms| Duration::from_millis(ms).min(delegate::WAIT_LIMIT))
            .ok_or_else(|| {
                format!(
                    "a wait takes one `timeoutMs` in milliseconds and nothing else, not `{query}`"
                )
            }),
    }
}

/// The owner's list and the terms the browser writes, for the check in
/// [`crate::contract`].
#[cfg(test)]
pub(crate) fn answers() -> Vec<(&'static str, &'static str, serde_json::Value)> {
    let terms = Terms {
        account: "biswa".to_owned(),
        workspaces: vec!["mcp-gateway".to_owned()],
        days: 7,
        mode: PermissionMode::AutoAcceptEdits,
    };
    let listed = Listed {
        hub: Some("yantra-box".to_owned()),
        delegations: vec![Shown {
            account: "biswa".to_owned(),
            passkey: "iPhone".to_owned(),
            made: 1_796_083_200,
            ends: 1_796_688_000,
            mode: PermissionMode::AutoAcceptEdits,
            workspaces: vec![Lent {
                name: "mcp-gateway".to_owned(),
                machine: "cachyos-g14".to_owned(),
                repo: "2002Bishwajeet/mcp-gateway".to_owned(),
            }],
            uses: vec![Use {
                at: 1_796_086_800,
                action: "start",
                workspace: "mcp-gateway".to_owned(),
                thread: "5a1b2c3d4e5f6a7b".to_owned(),
                prompt_bytes: 412,
                prompt_sha256: sha256("fix the build"),
            }],
            refused: vec![Refusal {
                at: 1_796_090_400,
                action: "GET /workspaces".to_owned(),
                status: 403,
                said: "outside the delegated routes".to_owned(),
            }],
        }],
    };
    vec![
        (
            "delegationTerms",
            "DelegationTerms",
            serde_json::json!(terms),
        ),
        ("delegations", "Delegations", serde_json::json!(listed)),
    ]
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;
    use std::net::{IpAddr, SocketAddr};
    use yantra_core::inventory::{Caller, Fake};

    const PHONE: &str = "100.64.0.9";
    const HUB: &str = "100.64.0.1";

    #[test]
    fn a_fourth_turn_at_one_time_is_past_the_running_limit() {
        let budget = Delegations::limited(DAILY);
        let reserve = |key: Option<&str>| budget.reserve("biswa", key, 100);

        // Four starts sent at once: one lock decides, so three pass.
        let pending: Vec<_> = (0..4).map(|_| reserve(None)).collect();
        assert_eq!(pending.iter().filter(|taken| taken.is_ok()).count(), 3);
        assert_eq!(pending[3].as_ref().err(), Some(&Limit::Running));

        let mut pending = pending.into_iter().flatten();
        for thread in ["a", "b"] {
            let follows = pending.next().expect("reserved").keep(&key("web", thread));
            assert!(follows, "a thread that nothing follows yet");
        }
        assert_eq!(
            reserve(None).err(),
            Some(Limit::Running),
            "two run, one starts"
        );
        // A start that failed gives its place back.
        drop(pending);
        assert!(reserve(Some("web/c")).expect("a free place").keep("web/c"));
        assert_eq!(reserve(None).err(), Some(Limit::Running));
        // A steer to a thread that runs takes no place, and nothing new follows it.
        assert!(!reserve(Some("web/a")).expect("a steer").keep("web/a"));
        assert_eq!(
            budget.lock()["biswa"].prompts.len(),
            4,
            "a failed start does not count"
        );
    }

    #[test]
    fn a_prompt_past_the_daily_count_is_refused_until_24_hours_pass() {
        let budget = Delegations::limited(2);
        for at in [0, 10] {
            budget
                .reserve("biswa", Some("web/a"), at)
                .expect("under the count")
                .keep("web/a");
        }

        assert_eq!(
            budget.reserve("biswa", Some("web/a"), DAY - 1).err(),
            Some(Limit::Daily)
        );
        assert!(
            budget.reserve("karigar", None, 20).is_ok(),
            "a count for each account"
        );
        assert!(
            budget.reserve("biswa", Some("web/a"), DAY).is_ok(),
            "the first one is 24 hours old"
        );
    }

    #[test]
    fn the_limits_answer_429_and_name_themselves() {
        for (limit, name) in [(Limit::Running, "`running`"), (Limit::Daily, "`daily`")] {
            let refused = limited(limit);
            assert!(
                matches!(&refused, Refused::Verb { status, said }
                    if *status == StatusCode::TOO_MANY_REQUESTS && said.contains(name)),
                "{refused:?}"
            );
        }
    }

    #[test]
    fn a_delegation_keeps_its_last_fifty_uses_and_ten_refusals() {
        let held = Delegations::limited(DAILY);
        for n in 0..60 {
            held.used(
                "biswa",
                Use {
                    at: n,
                    action: "start",
                    workspace: "web".to_owned(),
                    thread: n.to_string(),
                    prompt_bytes: 1,
                    prompt_sha256: String::new(),
                },
            );
            held.refuse("biswa", "GET /workspaces", StatusCode::FORBIDDEN, "no");
        }

        let (uses, refused) = held.history("biswa");
        assert_eq!((uses.len(), refused.len()), (USES, REFUSALS));
        assert_eq!(uses[0].at, 59, "the newest first");
        held.forget("biswa");
        assert!(held.history("biswa").0.is_empty());
    }

    /// Decision 7: the daemon supplies the machine, the harness, the model
    /// and the mode, so a body that names one is a 400.
    #[test]
    fn a_body_that_names_a_mode_a_model_a_harness_or_a_machine_is_a_400() {
        let good = Bytes::from_static(br#"{"workspace":"web","prompt":"hi","issue":"o/r#1"}"#);
        assert!(body::<Start>(&good).is_ok());
        for field in [
            "mode",
            "model",
            "harness",
            "machine",
            "effort",
            "interaction",
        ] {
            for known in [r#""workspace":"web","prompt":"hi""#, r#""prompt":"hi""#] {
                let bytes = Bytes::from(format!(r#"{{{known},"{field}":"x"}}"#));
                let refused = if known.contains("workspace") {
                    body::<Start>(&bytes).map(drop)
                } else {
                    body::<Steer>(&bytes).map(drop)
                };
                assert!(
                    matches!(refused, Err(Refused::Verb { status, .. })
                        if status == StatusCode::BAD_REQUEST),
                    "{field}"
                );
            }
        }
    }

    #[test]
    fn a_prompt_over_16_kib_is_413_and_a_blank_one_is_400() {
        let status = |prompt: &str| match sized(prompt) {
            Err(Refused::Verb { status, .. }) => Some(status),
            _ => None,
        };
        assert_eq!(status(&"x".repeat(PROMPT_LIMIT)), None);
        assert_eq!(
            status(&"x".repeat(PROMPT_LIMIT + 1)),
            Some(StatusCode::PAYLOAD_TOO_LARGE)
        );
        assert_eq!(status(" \n"), Some(StatusCode::BAD_REQUEST));
    }

    #[test]
    fn an_issue_outside_the_workspaces_repository_is_refused() {
        let scope = Lent {
            name: "web".to_owned(),
            machine: "g14".to_owned(),
            repo: "Owner/Web".to_owned(),
        };
        let status = |issue: &str| match in_scope(issue, &scope) {
            Err(Refused::Verb { status, .. }) => Some(status),
            _ => None,
        };
        assert_eq!(status("owner/web#7"), None, "GitHub names ignore case");
        assert_eq!(status("owner/secrets#7"), Some(StatusCode::FORBIDDEN));
        assert_eq!(status("not an issue"), Some(StatusCode::BAD_REQUEST));
    }

    #[test]
    fn a_wait_takes_one_timeout_and_caps_it() {
        assert_eq!(limit(None), Ok(delegate::WAIT));
        assert_eq!(limit(Some("timeoutMs=250")), Ok(Duration::from_millis(250)));
        assert_eq!(limit(Some("timeoutMs=99999999")), Ok(delegate::WAIT_LIMIT));
        assert!(limit(Some("timeoutMs=1&x=2")).is_err());
        assert!(limit(Some("thread=a")).is_err());
    }

    /// An account of this machine that is not the daemon's.
    fn nobody() -> (String, u32) {
        let user = nix::unistd::User::from_name("nobody")
            .ok()
            .flatten()
            .expect("this machine has the account nobody");
        (user.name, user.uid.as_raw())
    }

    struct Hub {
        app: Router,
        passkeys: passkey::Passkeys,
        fleet: Fleet,
        /// The owner's session cookie.
        cookie: String,
        delegate: Peer,
        account: String,
    }

    /// The routes behind the real gate, with one passkey and a delegation of
    /// workspace `web` for the account `nobody`.
    fn hub() -> Hub {
        let passkeys = passkey::Passkeys::memory();
        let (mut soft, token, _) = passkey::tests::enrolled(&passkeys, "iPhone");
        let (account, uid) = nobody();
        let terms = passkey::tests::terms(&account, &["web"]);
        passkey::tests::delegated(&passkeys, &mut soft, &terms, uid);
        let mine = |node: &str| Caller {
            node: node.to_owned(),
            user: 1,
            tags: Vec::new(),
        };
        let at = |address: &str| address.parse::<IpAddr>().expect("an address");
        let inventory = Fake {
            callers: [(at(PHONE), mine("nPHONE")), (at(HUB), mine("nHUB"))].into(),
            owner: 1,
            ..Fake::default()
        };
        let bound = [SocketAddr::new(at(HUB), 7717)];
        let socket = std::path::Path::new("yantrad.sock");
        let authoriser = Authoriser::new(inventory, &bound, socket, passkeys.clone());
        let fleet = Fleet {
            store: Some(crate::store::tests::scratch().0),
            ..Fleet::default()
        };
        let gate = crate::write::Gate {
            authoriser: authoriser.clone(),
            fleet: fleet.clone(),
        };
        let app = router(authoriser, fleet.clone()).layer(axum::middleware::from_fn_with_state(
            gate,
            crate::write::gate::<Fake>,
        ));
        Hub {
            app,
            passkeys,
            fleet,
            cookie: format!("{}={token}", passkey::COOKIE),
            delegate: Peer::Unix(Some(uid)),
            account,
        }
    }

    impl Hub {
        fn phone() -> Peer {
            Peer::from(SocketAddr::new(PHONE.parse().expect("an address"), 40_000))
        }

        async fn send(
            &self,
            peer: Peer,
            method: &str,
            path: &str,
            cookie: bool,
            body: Option<&str>,
        ) -> (StatusCode, String) {
            use tower::ServiceExt as _;

            let mut request = axum::http::Request::builder().method(method).uri(path);
            if cookie {
                request = request.header("cookie", &self.cookie);
            }
            if body.is_some() {
                request = request.header("content-type", "application/json");
            }
            let body = body.map_or_else(axum::body::Body::empty, |body| body.to_owned().into());
            let mut request = request.body(body).expect("a request");
            request.extensions_mut().insert(ConnectInfo(peer));
            let response = self.app.clone().oneshot(request).await.expect("infallible");
            let status = response.status();
            let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
                .await
                .expect("in memory");
            (status, String::from_utf8_lossy(&bytes).into_owned())
        }

        async fn as_delegate(
            &self,
            method: &str,
            path: &str,
            body: Option<&str>,
        ) -> (StatusCode, String) {
            self.send(self.delegate, method, path, false, body).await
        }

        async fn as_owner(
            &self,
            method: &str,
            path: &str,
            body: Option<&str>,
        ) -> (StatusCode, String) {
            self.send(Self::phone(), method, path, true, body).await
        }
    }

    /// Decision 9: a delegate reads its own delegation, and nothing of the fleet.
    #[tokio::test]
    async fn a_delegate_reads_its_own_delegation_and_the_owner_gets_no_delegated_route() {
        let hub = hub();

        let (status, said) = hub.as_delegate("GET", "/delegated", None).await;
        assert_eq!(status, StatusCode::OK, "{said}");
        let own: serde_json::Value = serde_json::from_str(&said).expect("JSON");
        assert_eq!(own["account"], hub.account.as_str());
        assert_eq!(own["workspaces"], serde_json::json!(["web"]));
        assert_eq!(own["mode"], "auto-accept-edits");
        assert!(
            !said.contains("g14") && !said.contains("owner/web"),
            "{said}"
        );

        let (status, said) = hub.as_delegate("GET", "/delegated/threads", None).await;
        assert_eq!((status, said.as_str()), (StatusCode::OK, "[]"));

        for (method, path) in [("GET", "/delegated"), ("GET", "/delegated/threads")] {
            let (status, said) = hub.as_owner(method, path, None).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{said}");
            assert!(said.contains("in the dashboard"), "{said}");
        }
    }

    /// Decisions 6, 7 and 14, before any machine is asked: the scope, the
    /// body and the size.
    #[tokio::test]
    async fn a_start_outside_the_scope_or_with_a_field_of_the_daemons_is_refused() {
        let hub = hub();
        let start = async |body: &str| {
            hub.as_delegate("POST", "/delegated/threads", Some(body))
                .await
        };

        let (status, said) = start(r#"{"workspace":"infra","prompt":"hi"}"#).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{said}");
        assert!(said.contains("does not name workspace infra"), "{said}");
        assert!(said.contains("Settings, Delegations"), "{said}");

        for field in ["mode", "model", "harness", "machine"] {
            let body = format!(r#"{{"workspace":"web","prompt":"hi","{field}":"full-access"}}"#);
            let (status, said) = start(&body).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{field}: {said}");
        }

        let long = format!(
            r#"{{"workspace":"web","prompt":"{}"}}"#,
            "x".repeat(PROMPT_LIMIT + 1)
        );
        assert_eq!(start(&long).await.0, StatusCode::PAYLOAD_TOO_LARGE);
        let huge = format!(
            r#"{{"workspace":"web","prompt":"{}"}}"#,
            "x".repeat(BODY_LIMIT)
        );
        assert_eq!(start(&huge).await.0, StatusCode::PAYLOAD_TOO_LARGE);

        // The owner sees what was refused, and no prompt.
        let (status, said) = hub.as_owner("GET", "/delegations", None).await;
        assert_eq!(status, StatusCode::OK, "{said}");
        let listed: serde_json::Value = serde_json::from_str(&said).expect("JSON");
        let refused = listed["delegations"][0]["refused"]
            .as_array()
            .expect("a list");
        assert_eq!(refused.len(), 6, "{said}");
        assert!(refused.iter().all(|refusal| refusal["action"] == "start"));
        assert_eq!(refused[5]["status"], 403);
        assert!(
            listed["delegations"][0]["uses"]
                .as_array()
                .expect("a list")
                .is_empty()
        );
    }

    /// Decision 7: a thread the owner opened, a thread of another account and
    /// a thread that is not there get one refusal, on every thread route.
    #[tokio::test]
    async fn a_delegate_reaches_no_thread_that_its_delegation_did_not_open() {
        let hub = hub();
        let store = hub.fleet.store.clone().expect("a store");
        store
            .adopt(vec![crate::store::tests::live("owners", None, None)])
            .await
            .expect("adopted");
        let at = crate::store::tests::place("others");
        store
            .put_opener("web", "others", "m", &at.branch, &at.worktree, "karigar")
            .await
            .expect("kept");

        for thread in ["owners", "others", "nothere"] {
            for (method, tail, body) in [
                ("GET", "", None),
                ("POST", "/prompt", Some(r#"{"prompt":"hi"}"#)),
                ("POST", "/stop", None),
                ("GET", "/wait?timeoutMs=1", None),
            ] {
                let path = format!("/delegated/threads/{thread}{tail}");
                let (status, said) = hub.as_delegate(method, &path, body).await;
                assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}: {said}");
                assert!(said.contains("is not one that this account"), "{said}");
            }
        }
        // No route answers a permission request, reverts or changes a mode.
        for tail in ["/answer", "/revert", "/mode"] {
            let path = format!("/delegated/threads/owners{tail}");
            let (status, _) = hub.as_delegate("POST", &path, Some("{}")).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{path}");
        }
    }

    /// Decisions 3 and 14: an approval needs the owner's full session, and a
    /// delegate reaches no delegation route.
    #[tokio::test]
    async fn only_a_signed_in_owner_starts_an_approval() {
        let hub = hub();
        let terms = serde_json::json!(passkey::tests::terms("nobody", &["web"])).to_string();
        let socket_owner = Peer::Unix(Some(nix::unistd::geteuid().as_raw()));
        let (reader, _) = hub.passkeys.read_only("walk", None).expect("a name");
        let reader = format!("{}={reader}", passkey::COOKIE);

        let start = "/delegations/approve/start";
        let (status, said) = hub
            .send(socket_owner, "POST", start, false, Some(&terms))
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{said}");
        assert!(said.contains("with a passkey tap"), "{said}");
        for path in [start, "/delegations/approve/finish"] {
            let (status, _) = hub.as_delegate("POST", path, Some(&terms)).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{path}");

            let (status, _) = hub
                .send(Hub::phone(), "POST", path, false, Some(&terms))
                .await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}: no cookie");
        }
        let mut read_only = hub;
        read_only.cookie = reader;
        let (status, said) = read_only
            .as_owner("POST", "/delegations/approve/start", Some(&terms))
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{said}");
        assert!(said.starts_with("this session is read-only"), "{said}");
        let (status, _) = read_only.as_owner("GET", "/delegations", None).await;
        assert_eq!(status, StatusCode::OK, "a read-only session reads the list");
    }

    #[tokio::test]
    async fn an_approval_is_checked_before_the_passkey_prompt() {
        let hub = hub();
        let start = async |terms: serde_json::Value| {
            let body = terms.to_string();
            hub.as_owner("POST", "/delegations/approve/start", Some(&body))
                .await
        };
        let terms = |account: &str, workspaces: &[&str], days: u64| {
            serde_json::json!({"account": account, "workspaces": workspaces, "days": days,
                               "mode": "auto-accept-edits"})
        };

        for (asked, status, word) in [
            (
                terms("nobody", &["web"], 2),
                StatusCode::BAD_REQUEST,
                "1, 7 or 30",
            ),
            (
                terms("nobody", &[], 7),
                StatusCode::BAD_REQUEST,
                "at least one",
            ),
            (
                terms("nobody", &["*"], 7),
                StatusCode::BAD_REQUEST,
                "no wildcard",
            ),
            (
                terms("nobody", &["web", "web"], 7),
                StatusCode::BAD_REQUEST,
                "once",
            ),
            (
                terms("no-such-account-here", &["web"], 7),
                StatusCode::NOT_FOUND,
                "no account",
            ),
            (
                terms("root", &["web"], 7),
                StatusCode::BAD_REQUEST,
                "root holds every right",
            ),
        ] {
            let (answered, said) = start(asked.clone()).await;
            assert_eq!(answered, status, "{asked}: {said}");
            assert!(said.contains(word), "{asked}: {said}");
        }
        let extra = serde_json::json!({"account": "nobody", "workspaces": ["web"], "days": 7,
                                       "mode": "auto-accept-edits", "uid": 0});
        assert_eq!(start(extra).await.0, StatusCode::UNPROCESSABLE_ENTITY);
    }

    /// Decision 13: a revoke needs the owner and no fresh tap. It refuses the
    /// delegate's next request and ends its open wait.
    #[tokio::test]
    async fn a_revoke_refuses_the_next_request_and_ends_an_open_wait() {
        let hub = hub();
        let store = hub.fleet.store.clone().expect("a store");
        let path = format!("/delegations/{}", hub.account);
        assert_eq!(
            hub.as_delegate("DELETE", &path, None).await.0,
            StatusCode::FORBIDDEN
        );
        hub.fleet
            .delegations
            .refuse(&hub.account, "start", StatusCode::FORBIDDEN, "no");

        // A wait on a thread whose delegated turn runs. The workspace file is
        // not there, so the wait is built from its parts.
        let at = crate::store::tests::place("mine");
        store
            .put_opener("web", "mine", "g14", &at.branch, &at.worktree, &hub.account)
            .await
            .expect("kept");
        let delegations = hub.fleet.delegations.clone();
        assert!(delegations.adopt(&hub.account, "web/mine"));
        let mut changed = delegations.0.changed.subscribe();
        let waiting = tokio::spawn({
            let (delegations, account) = (delegations.clone(), hub.account.clone());
            async move {
                while delegations.running(&account, "web/mine") {
                    changed.changed().await.expect("the sender lives");
                }
            }
        });
        tokio::task::yield_now().await;
        assert!(!waiting.is_finished());

        let (status, said) = hub.as_owner("DELETE", &path, None).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{said}");

        tokio::time::timeout(Duration::from_secs(5), waiting)
            .await
            .expect("the wait ends")
            .expect("the wait did not panic");
        let (status, said) = hub.as_delegate("GET", "/delegated", None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{said}");
        assert!(said.contains("Settings, Delegations"), "{said}");
        assert!(hub.passkeys.delegations().is_empty());
        assert!(
            hub.fleet.delegations.history(&hub.account).1.is_empty(),
            "its memory goes too"
        );
        assert_eq!(
            hub.as_owner("DELETE", &path, None).await.0,
            StatusCode::NOT_FOUND
        );
        // The thread stays.
        assert!(store.get("web", "mine").await.expect("a read").is_some());
    }

    #[test]
    fn a_use_is_logged_by_length_and_hash() {
        assert_eq!(
            sha256("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
