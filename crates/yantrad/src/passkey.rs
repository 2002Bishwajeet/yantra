//! The owner's passkeys and sign-in sessions
//! ([ADR-0044](../../../docs/adr/0044-a-write-needs-the-owners-passkey.md)).
//!
//! **The daemon keeps the hash of each token, never the token** (decision 6),
//! so a copy of `passkeys.toml` signs nobody in. The file holds the passkeys'
//! public keys, the sessions and the delegation rows ([ADR-0049]); codes,
//! ceremonies and agent tokens live in memory only. Every change to the file is written whole and renamed into
//! place, as `layout.rs` does, at mode `0600` (decision 7).
//!
//! [ADR-0049]: ../../../docs/adr/0049-the-owner-delegates-chat-threads-to-a-hub-account.md

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::extract::{ConnectInfo, Path as Route, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use base64::Engine as _;
use sha2::{Digest, Sha256};
use tokio::sync::watch;
use webauthn_rs::prelude::{
    CreationChallengeResponse, Passkey, PasskeyAuthentication, PasskeyRegistration,
    PublicKeyCredential, RegisterPublicKeyCredential, RequestChallengeResponse, Url, Uuid,
    Webauthn, WebauthnBuilder, WebauthnError,
};
use yantra_core::chat::PermissionMode;
use yantra_core::inventory::Inventory;

use crate::heartbeat::Fleet;
use crate::write::{Authoriser, Peer, Refused, Who, allowed, chain, identify, owner_node};

/// The one cookie (decision 4). `__Host-` makes the browser refuse it without
/// `Secure` and `Path=/`, or with a `Domain`.
pub const COOKIE: &str = "__Host-yantra_session";
/// 30 days from sign-in, never extended on use (decision 4).
pub const SESSION_LIFE: u64 = 30 * 24 * 60 * 60;
/// A code lives 10 minutes (decision 2).
const CODE_LIFE: u64 = 10 * 60;
/// The ceremony state stays 5 minutes (decision 1).
const CEREMONY_LIFE: u64 = 5 * 60;
const DAY: u64 = 24 * 60 * 60;
/// Five wrong codes in a row from one node void every open code for that
/// node (decision 2, and decision 8's 2026-11-12 note).
const WRONG_LIMIT: u32 = 5;
/// The ceremonies one node may have open. The cap is for each node, so one
/// machine cannot stop a sign-in on another.
const CEREMONY_LIMIT: usize = 16;
/// No 0, O, 1, I or L, so a code read off a screen is typed right.
const ALPHABET: &[u8] = b"23456789ABCDEFGHJKMNPQRSTUVWXYZ";
const CODE_LENGTH: usize = 8;
const FILE: &str = "passkeys.toml";
const TEMP: &str = "passkeys.toml.tmp";
/// Shortens a code's life for the podman test, which cannot wait 10 minutes.
/// It can only shorten.
const CODE_LIFE_ENV: &str = "YANTRA_PASSKEY_CODE_SECONDS";
/// Every passkey belongs to the one owner, so one user handle names them all.
/// An authenticator then keeps one Yantra passkey and replaces it on enrol.
const OWNER: Uuid = Uuid::from_u128(0x7961_6e74_7261_2d6f_776e_6572_0000_0001);
/// Hashed before a read-only token. A daemon older than `read_only` loads the
/// row as a full session; no cookie can hold the NUL, so no token matches it there.
const READS: &str = "yantra read-only session\0";

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("that code is wrong, used or older than 10 minutes. Make a new one.")]
    WrongCode,
    #[error("the sign-in took longer than 5 minutes, or it already finished. Start again.")]
    NoCeremony,
    #[error(
        "this device started {limit} passkey prompts and finished none. Finish one, or wait 5 minutes.",
        limit = CEREMONY_LIMIT
    )]
    TooMany,
    #[error("a passkey named {0} is already enrolled. Remove it first, or pick another name.")]
    Taken(String),
    #[error("a device name is 1 to 40 characters and no control character")]
    BadName,
    #[error("this passkey is not enrolled here")]
    Unknown,
    #[error("the browser's answer did not verify")]
    Webauthn(#[source] WebauthnError),
    #[error("the dashboard's origin {0} cannot be a relying party")]
    Relying(String),
    #[error("could not write {}", .0.display())]
    Unwritable(PathBuf, #[source] std::io::Error),
    #[error(
        "the approval is for other fields than the ones sent. Open the sheet again and approve what it shows."
    )]
    OtherFields,
    #[error("the passkey did not verify the person. Approve with a fingerprint, a face or a PIN.")]
    Unverified,
}

/// One enrolled passkey: its name, when it was made, and its public key.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct Enrolled {
    name: String,
    made: u64,
    key: Passkey,
}

/// One signed-in device. `hash` is SHA-256 in hex of its token, or of
/// [`READS`] and its token when it is read-only.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Session {
    pub id: String,
    /// The passkey that made it. Empty for a read-only session the hub's
    /// socket made.
    pub passkey: String,
    pub device: String,
    hash: String,
    pub made: u64,
    pub ends: u64,
    /// It passes on a `GET` only (the 2026-11-24 note on decisions 4 and 9).
    #[serde(default)]
    pub read_only: bool,
}

/// One workspace a delegation names, with the machine and the GitHub
/// repository it had at approval (ADR-0049 decision 6).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Lent {
    pub name: String,
    pub machine: String,
    pub repo: String,
}

/// What one hub account may do on Chat threads (ADR-0049 decision 4). The
/// uid on the socket is the proof, so the row holds no secret.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Delegation {
    pub account: String,
    pub uid: u32,
    /// The passkey that approved it. Removing that passkey revokes it.
    pub passkey: String,
    pub made: u64,
    pub ends: u64,
    pub mode: PermissionMode,
    #[serde(default, rename = "workspace")]
    pub workspaces: Vec<Lent>,
}

/// What the Delegations sheet shows, sent at the start of the approval and
/// again at its finish (ADR-0049 decision 3).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Terms {
    pub account: String,
    pub workspaces: Vec<String>,
    pub days: u64,
    pub mode: PermissionMode,
}

#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
struct Saved {
    #[serde(default, rename = "passkey")]
    passkeys: Vec<Enrolled>,
    #[serde(default, rename = "session")]
    sessions: Vec<Session>,
    #[serde(default, rename = "delegation", skip_serializing_if = "Vec::is_empty")]
    delegations: Vec<Delegation>,
}

/// One open code.
#[derive(Debug)]
struct Open {
    code: String,
    ends: u64,
    /// The nodes whose wrong codes voided this one.
    void_for: HashSet<String>,
}

/// The open codes of one kind: enrolment or join.
#[derive(Debug, Default)]
struct Codes {
    open: Vec<Open>,
    /// The wrong codes in a row from each caller node.
    wrong: HashMap<String, u32>,
}

impl Codes {
    fn make(&mut self, now: u64, life: u64) -> String {
        let code = code();
        self.open.retain(|open| open.ends > now);
        self.open.push(Open {
            code: code.clone(),
            ends: now + life,
            void_for: HashSet::new(),
        });
        code
    }

    /// Whether `code` is open for `node`. A wrong one counts toward that
    /// node's [`WRONG_LIMIT`], and no other node's.
    fn check(&mut self, code: &str, node: &str, now: u64) -> bool {
        self.open.retain(|open| open.ends > now);
        let code = normal(code);
        if self
            .open
            .iter()
            .any(|open| open.code == code && !open.void_for.contains(node))
        {
            self.wrong.remove(node);
            return true;
        }
        let wrong = self.wrong.entry(node.to_owned()).or_default();
        *wrong += 1;
        if *wrong >= WRONG_LIMIT {
            self.wrong.remove(node);
            for open in &mut self.open {
                open.void_for.insert(node.to_owned());
            }
        }
        false
    }

    /// Uses `code` once.
    fn take(&mut self, code: &str, node: &str, now: u64) -> bool {
        if !self.check(code, node, now) {
            return false;
        }
        let code = normal(code);
        self.open.retain(|open| open.code != code);
        true
    }
}

/// Upper case with spaces and dashes gone, so `abcd-efgh` is `ABCDEFGH`.
fn normal(code: &str) -> String {
    code.chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

enum Ceremony {
    Enrol {
        code: String,
        name: String,
        relying: String,
        state: PasskeyRegistration,
    },
    SignIn {
        device: Option<String>,
        relying: String,
        state: PasskeyAuthentication,
    },
    /// `webauthn-rs` keeps no data of ours in its state, so the terms sit
    /// beside it, under the same [`CEREMONY_LIFE`].
    Delegate {
        terms: Terms,
        uid: u32,
        lent: Vec<Lent>,
        relying: String,
        state: PasskeyAuthentication,
    },
}

#[derive(Default)]
struct Held {
    saved: Saved,
    enrol: Codes,
    join: Codes,
    /// Join codes taken, with the node that took each and when it would end.
    joined: Vec<(String, String, u64)>,
    /// Each open ceremony, with when it started and the node that started it.
    ceremonies: HashMap<String, (u64, String, Ceremony)>,
    /// Agent token hash to its workspace (decision 12).
    agents: HashMap<String, String>,
    /// A sender per session with an open WebSocket; a revoke sends `true`.
    ended: HashMap<String, watch::Sender<bool>>,
}

/// The relying party: the dashboard's origin and its host, which is the id.
pub struct Relying {
    pub id: String,
    origin: String,
    webauthn: Webauthn,
}

impl std::fmt::Debug for Relying {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Relying")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl Relying {
    fn new(origin: &str) -> Result<Self, Error> {
        let unusable = || Error::Relying(origin.to_owned());
        let url = Url::parse(origin).map_err(|_| unusable())?;
        let id = url.host_str().ok_or_else(unusable)?.to_owned();
        let webauthn = WebauthnBuilder::new(&id, &url)
            .and_then(|builder| builder.rp_name("Yantra").build())
            .map_err(|_| unusable())?;
        Ok(Self {
            id,
            origin: origin.to_owned(),
            webauthn,
        })
    }
}

/// `YANTRA_ORIGIN`'s value as one https origin with a host and no path, or
/// `None` (the 2026-11-12 amendment to ADR-0044).
pub fn configured_origin(value: &str) -> Option<String> {
    let url = Url::parse(value).ok().filter(|url| {
        url.scheme() == "https"
            && url.host_str().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.path() == "/"
            && url.query().is_none()
            && url.fragment().is_none()
    })?;
    (!value.contains(',')).then(|| url.origin().ascii_serialization())
}

/// A token minted for one agent session or Chat turn. Dropping it ends it.
pub struct AgentToken {
    pub token: String,
    hash: String,
    passkeys: Passkeys,
}

/// Never prints the token.
impl std::fmt::Debug for AgentToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AgentToken")
    }
}

impl Drop for AgentToken {
    fn drop(&mut self) {
        self.passkeys.lock().agents.remove(&self.hash);
    }
}

struct Shared {
    /// `None` keeps everything in memory, for a test.
    file: Option<PathBuf>,
    state: Mutex<Held>,
    relying: Mutex<Option<Arc<Relying>>>,
    code_life: u64,
    /// Test-only: every request counts as signed in, so the route tests that
    /// predate ADR-0044 keep testing what they test.
    #[cfg(test)]
    trusting: bool,
}

/// The store, shared by the caller check and the sign-in routes.
#[derive(Clone)]
pub struct Passkeys(Arc<Shared>);

impl std::fmt::Debug for Passkeys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Passkeys")
    }
}

/// `~/.config/yantra/passkeys.toml`.
pub fn path() -> Option<PathBuf> {
    yantra_core::layout::dir().ok().map(|dir| dir.join(FILE))
}

impl Passkeys {
    /// Reads `file`. A missing file is no passkey; a file that does not parse
    /// is logged and read as empty, and the next enrolment replaces it, which
    /// is decision 9's recovery.
    pub fn open(file: PathBuf) -> Self {
        let saved = match std::fs::read_to_string(&file) {
            Ok(text) => toml::from_str(&text).unwrap_or_else(|error| {
                tracing::error!(
                    "{} does not parse, so no passkey is enrolled: {error}",
                    file.display()
                );
                Saved::default()
            }),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Saved::default(),
            Err(error) => {
                tracing::error!("could not read {}: {error}", file.display());
                Saved::default()
            }
        };
        let life = std::env::var(CODE_LIFE_ENV)
            .ok()
            .and_then(|seconds| seconds.parse().ok())
            .map_or(CODE_LIFE, |seconds: u64| seconds.min(CODE_LIFE));
        Self::with(Some(file), saved, life)
    }

    /// A store that keeps nothing on disk.
    pub fn memory() -> Self {
        Self::with(None, Saved::default(), CODE_LIFE)
    }

    fn with(file: Option<PathBuf>, saved: Saved, code_life: u64) -> Self {
        Self(Arc::new(Shared {
            file,
            state: Mutex::new(Held {
                saved,
                ..Held::default()
            }),
            relying: Mutex::default(),
            code_life,
            #[cfg(test)]
            trusting: false,
        }))
    }

    /// Test-only: every request counts as signed in.
    #[cfg(test)]
    pub fn trusting() -> Self {
        let mut shared = Self::memory();
        if let Some(inner) = Arc::get_mut(&mut shared.0) {
            inner.trusting = true;
        }
        shared
    }

    #[cfg(test)]
    pub fn is_trusting(&self) -> bool {
        self.0.trusting
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Held> {
        self.0.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The relying party for the dashboard at `origin`, built once per origin.
    pub fn relying(&self, origin: &str) -> Result<Arc<Relying>, Error> {
        let mut held = self
            .0
            .relying
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(relying) = held.as_ref().filter(|relying| relying.origin == origin) {
            return Ok(Arc::clone(relying));
        }
        let relying = Arc::new(Relying::new(origin)?);
        *held = Some(Arc::clone(&relying));
        Ok(relying)
    }

    /// A new enrolment code (decisions 2, 3).
    pub fn enrol_code(&self) -> String {
        let life = self.0.code_life;
        self.lock().enrol.make(now(), life)
    }

    /// A new join code (decision 13).
    pub fn join_code(&self) -> String {
        let life = self.0.code_life;
        self.lock().join.make(now(), life)
    }

    /// Uses a join code once, for the machine whose node is `node`. The code
    /// then stays good for that node's [`Self::joined`] until it would have
    /// expired, so the script's last step can follow the join.
    pub fn take_join(&self, code: &str, node: &str) -> bool {
        let now = now();
        let life = self.0.code_life;
        let mut state = self.lock();
        if !state.join.take(code, node, now) {
            return false;
        }
        state.joined.retain(|(_, _, ends)| *ends > now);
        state
            .joined
            .push((normal(code), node.to_owned(), now + life));
        true
    }

    /// Whether `code` joined the machine whose node is `node`, recently.
    pub fn joined(&self, code: &str, node: &str) -> bool {
        let (code, now) = (normal(code), now());
        let state = self.lock();
        state
            .joined
            .iter()
            .any(|(taken, by, ends)| *taken == code && by == node && *ends > now)
    }

    /// The live session `token` names. An ended one is dropped and the file
    /// written.
    pub fn session(&self, token: &str) -> Option<Session> {
        self.session_at(token, now())
    }

    fn session_at(&self, token: &str, now: u64) -> Option<Session> {
        let (full, reads) = (hash(token), hash_of(token, true));
        let mut state = self.lock();
        let found = state
            .saved
            .sessions
            .iter()
            .position(|s| s.hash == if s.read_only { &*reads } else { &*full })?;
        if state.saved.sessions[found].ends > now {
            return Some(state.saved.sessions[found].clone());
        }
        let ended = state.saved.sessions.remove(found);
        end(&mut state, &ended.id);
        self.save(&state).ok();
        None
    }

    /// The workspace an agent token is bound to (decision 12).
    pub fn agent(&self, token: &str) -> Option<String> {
        self.lock().agents.get(&hash(token)).cloned()
    }

    /// A token for one agent session or Chat turn in `workspace`.
    pub fn mint_agent(&self, workspace: &str) -> AgentToken {
        let token = token();
        let hash = hash(&token);
        self.lock()
            .agents
            .insert(hash.clone(), workspace.to_owned());
        AgentToken {
            token,
            hash,
            passkeys: self.clone(),
        }
    }

    /// A receiver that turns `true` when session `id` is revoked or removed.
    pub fn ended(&self, id: &str) -> watch::Receiver<bool> {
        let mut state = self.lock();
        let live = state.saved.sessions.iter().any(|s| s.id == id);
        let sender = state
            .ended
            .entry(id.to_owned())
            .or_insert_with(|| watch::channel(false).0);
        if !live {
            sender.send_replace(true);
        }
        sender.subscribe()
    }

    /// The passkeys, as (name, made), and the live sessions.
    pub fn list(&self) -> (Vec<(String, u64)>, Vec<Session>) {
        let now = now();
        let state = self.lock();
        let keys = state
            .saved
            .passkeys
            .iter()
            .map(|key| (key.name.clone(), key.made))
            .collect();
        let sessions = state
            .saved
            .sessions
            .iter()
            .filter(|s| s.ends > now)
            .cloned()
            .collect();
        (keys, sessions)
    }

    /// Ends session `id`. `false` when there was none.
    pub fn revoke(&self, id: &str) -> Result<bool, Error> {
        self.revoke_where(|s| s.id == id).map(|ended| ended > 0)
    }

    /// Ends every session but `keep`, and says how many ended.
    pub fn revoke_others(&self, keep: &str) -> Result<usize, Error> {
        self.revoke_where(|s| s.id != keep)
    }

    /// Removes passkey `name`, every session it made (decision 9) and every
    /// delegation it approved (ADR-0049 decision 13). It answers those
    /// delegations' accounts, or `None` when there is no such passkey.
    pub fn remove(&self, name: &str) -> Result<Option<Vec<String>>, Error> {
        let mut state = self.lock();
        let before = state.saved.passkeys.len();
        state.saved.passkeys.retain(|key| key.name != name);
        if state.saved.passkeys.len() == before {
            return Ok(None);
        }
        end_where(&mut state, |s| s.passkey == name);
        let (revoked, kept) = std::mem::take(&mut state.saved.delegations)
            .into_iter()
            .partition(|delegation| delegation.passkey == name);
        state.saved.delegations = kept;
        self.save(&state)?;
        Ok(Some(
            revoked
                .into_iter()
                .map(|delegation: Delegation| delegation.account)
                .collect(),
        ))
    }

    /// The live delegation of the account `account` whose uid is `uid`
    /// (ADR-0049 decision 2). Both must match the row, so a uid that now
    /// names another account holds nothing.
    pub fn delegation(&self, account: &str, uid: u32) -> Option<Delegation> {
        self.delegation_at(account, uid, now())
    }

    fn delegation_at(&self, account: &str, uid: u32, now: u64) -> Option<Delegation> {
        self.lock()
            .saved
            .delegations
            .iter()
            .find(|row| row.account == account && row.uid == uid && row.ends > now)
            .cloned()
    }

    /// Every delegation that has not ended.
    pub fn delegations(&self) -> Vec<Delegation> {
        let now = now();
        let state = self.lock();
        let live = state.saved.delegations.iter().filter(|row| row.ends > now);
        live.cloned().collect()
    }

    /// Drops the delegation of `account`, and answers it.
    pub fn revoke_delegation(&self, account: &str) -> Result<Option<Delegation>, Error> {
        let mut state = self.lock();
        let Some(found) = state
            .saved
            .delegations
            .iter()
            .position(|row| row.account == account)
        else {
            return Ok(None);
        };
        let revoked = state.saved.delegations.remove(found);
        self.save(&state)?;
        Ok(Some(revoked))
    }

    /// Drops each delegation that ended by date, and answers them. A row
    /// leaves the file here and nowhere else, so each end is found once.
    pub fn end_delegations(&self) -> Result<Vec<Delegation>, Error> {
        self.end_delegations_at(now())
    }

    fn end_delegations_at(&self, now: u64) -> Result<Vec<Delegation>, Error> {
        let mut state = self.lock();
        let (ended, live): (Vec<_>, Vec<_>) = std::mem::take(&mut state.saved.delegations)
            .into_iter()
            .partition(|row| row.ends <= now);
        state.saved.delegations = live;
        if !ended.is_empty() {
            self.save(&state)?;
        }
        Ok(ended)
    }

    /// A read-only session named `device` (the 2026-11-24 note on decisions 4
    /// and 9). `by` is the passkey of the session that asked, so removing that
    /// passkey ends it; the hub's socket has none.
    pub fn read_only(&self, device: &str, by: Option<&str>) -> Result<(String, Session), Error> {
        let device = device_name(device)?;
        let mut state = self.lock();
        let made = sign_in(&mut state, by.unwrap_or_default(), &device, true, now());
        self.save(&state)?;
        Ok(made)
    }

    fn revoke_where(&self, revoked: impl Fn(&Session) -> bool) -> Result<usize, Error> {
        let mut state = self.lock();
        let ended = end_where(&mut state, revoked);
        if ended > 0 {
            self.save(&state)?;
        }
        Ok(ended)
    }

    /// The first half of an enrolment, from the caller whose node is `node`:
    /// the code must be open, and is used at the finish, so a cancelled prompt
    /// does not spend it.
    pub fn enrol_start(
        &self,
        relying: &Relying,
        code: &str,
        name: &str,
        node: &str,
    ) -> Result<(String, CreationChallengeResponse), Error> {
        let name = device_name(name)?;
        let now = now();
        let mut state = self.lock();
        if !state.enrol.check(code, node, now) {
            return Err(Error::WrongCode);
        }
        if state.saved.passkeys.iter().any(|key| key.name == name) {
            return Err(Error::Taken(name));
        }
        let (challenge, registration) = relying
            .webauthn
            .start_passkey_registration(OWNER, "owner", "Yantra owner", None)
            .map_err(Error::Webauthn)?;
        let id = ceremony(
            &mut state,
            now,
            node,
            Ceremony::Enrol {
                code: normal(code),
                name,
                relying: relying.id.clone(),
                state: registration,
            },
        )?;
        Ok((id, challenge))
    }

    /// The second half: verifies the new passkey, saves it and signs in.
    pub fn enrol_finish(
        &self,
        relying: &Relying,
        id: &str,
        credential: &RegisterPublicKeyCredential,
    ) -> Result<(String, Session), Error> {
        let now = now();
        let mut state = self.lock();
        let Some((
            node,
            Ceremony::Enrol {
                code,
                name,
                relying: made_for,
                state: registration,
            },
        )) = take_ceremony(&mut state, id, now)
        else {
            return Err(Error::NoCeremony);
        };
        if made_for != relying.id {
            return Err(Error::NoCeremony);
        }
        let key = relying
            .webauthn
            .finish_passkey_registration(credential, &registration)
            .map_err(Error::Webauthn)?;
        if !state.enrol.take(&code, &node, now) {
            return Err(Error::WrongCode);
        }
        if state
            .saved
            .passkeys
            .iter()
            .any(|enrolled| enrolled.name == name)
        {
            return Err(Error::Taken(name));
        }
        state.saved.passkeys.push(Enrolled {
            name: name.clone(),
            made: now,
            key,
        });
        let signed = sign_in(&mut state, &name, &name, false, now);
        self.save(&state)?;
        Ok(signed)
    }

    /// The first half of a sign-in from the caller whose node is `node`, with
    /// every enrolled passkey allowed.
    pub fn sign_in_start(
        &self,
        relying: &Relying,
        device: Option<&str>,
        node: &str,
    ) -> Result<(String, RequestChallengeResponse), Error> {
        let device = device.map(device_name).transpose()?;
        let now = now();
        let mut state = self.lock();
        let keys: Vec<Passkey> = state.saved.passkeys.iter().map(|k| k.key.clone()).collect();
        if keys.is_empty() {
            return Err(Error::Unknown);
        }
        let (challenge, authentication) = relying
            .webauthn
            .start_passkey_authentication(&keys)
            .map_err(Error::Webauthn)?;
        let id = ceremony(
            &mut state,
            now,
            node,
            Ceremony::SignIn {
                device,
                relying: relying.id.clone(),
                state: authentication,
            },
        )?;
        Ok((id, challenge))
    }

    /// The second half: verifies the assertion and makes a session.
    pub fn sign_in_finish(
        &self,
        relying: &Relying,
        id: &str,
        credential: &PublicKeyCredential,
    ) -> Result<(String, Session), Error> {
        let now = now();
        let mut state = self.lock();
        let Some((
            _,
            Ceremony::SignIn {
                device,
                relying: made_for,
                state: authentication,
            },
        )) = take_ceremony(&mut state, id, now)
        else {
            return Err(Error::NoCeremony);
        };
        if made_for != relying.id {
            return Err(Error::NoCeremony);
        }
        let result = relying
            .webauthn
            .finish_passkey_authentication(credential, &authentication)
            .map_err(Error::Webauthn)?;
        let enrolled = state
            .saved
            .passkeys
            .iter_mut()
            .find(|key| key.key.cred_id() == result.cred_id())
            .ok_or(Error::Unknown)?;
        enrolled.key.update_credential(&result);
        let name = enrolled.name.clone();
        let device = device.unwrap_or_else(|| name.clone());
        let signed = sign_in(&mut state, &name, &device, false, now);
        self.save(&state)?;
        Ok(signed)
    }

    /// The first half of an approval (ADR-0049 decision 3): a passkey prompt
    /// whose ceremony holds what the sheet showed. `lent` is each workspace of
    /// `terms` with the machine and the repository it has now.
    pub fn delegate_start(
        &self,
        relying: &Relying,
        terms: Terms,
        uid: u32,
        lent: Vec<Lent>,
        node: &str,
    ) -> Result<(String, RequestChallengeResponse), Error> {
        let now = now();
        let mut state = self.lock();
        let keys: Vec<Passkey> = state.saved.passkeys.iter().map(|k| k.key.clone()).collect();
        if keys.is_empty() {
            return Err(Error::Unknown);
        }
        let (challenge, authentication) = relying
            .webauthn
            .start_passkey_authentication(&keys)
            .map_err(Error::Webauthn)?;
        let id = ceremony(
            &mut state,
            now,
            node,
            Ceremony::Delegate {
                terms,
                uid,
                lent,
                relying: relying.id.clone(),
                state: authentication,
            },
        )?;
        Ok((id, challenge))
    }

    /// The second half: `sent` must be the terms the ceremony holds, and the
    /// assertion must verify the person. The row replaces the account's old
    /// one, because an account holds one delegation (decision 1).
    pub fn delegate_finish(
        &self,
        relying: &Relying,
        id: &str,
        credential: &PublicKeyCredential,
        sent: &Terms,
    ) -> Result<Delegation, Error> {
        let now = now();
        let mut state = self.lock();
        let Some((
            _,
            Ceremony::Delegate {
                terms,
                uid,
                lent,
                relying: made_for,
                state: authentication,
            },
        )) = take_ceremony(&mut state, id, now)
        else {
            return Err(Error::NoCeremony);
        };
        if made_for != relying.id {
            return Err(Error::NoCeremony);
        }
        if terms != *sent {
            return Err(Error::OtherFields);
        }
        let result = relying
            .webauthn
            .finish_passkey_authentication(credential, &authentication)
            .map_err(Error::Webauthn)?;
        // `webauthn-rs` asks for verification on every passkey prompt. This
        // check keeps the rule here if that default changes.
        if !result.user_verified() {
            return Err(Error::Unverified);
        }
        let enrolled = state
            .saved
            .passkeys
            .iter_mut()
            .find(|key| key.key.cred_id() == result.cred_id())
            .ok_or(Error::Unknown)?;
        enrolled.key.update_credential(&result);
        let made = Delegation {
            account: terms.account,
            uid,
            passkey: enrolled.name.clone(),
            made: now,
            ends: now + terms.days * DAY,
            mode: terms.mode,
            workspaces: lent,
        };
        state
            .saved
            .delegations
            .retain(|row| row.account != made.account);
        state.saved.delegations.push(made.clone());
        self.save(&state)?;
        Ok(made)
    }

    fn save(&self, state: &Held) -> Result<(), Error> {
        let Some(file) = &self.0.file else {
            return Ok(());
        };
        write(file, &state.saved)
    }
}

/// Drops every session `ended` picks and closes its sockets; how many.
fn end_where(state: &mut Held, ended: impl Fn(&Session) -> bool) -> usize {
    let ids: Vec<String> = state
        .saved
        .sessions
        .iter()
        .filter(|s| ended(s))
        .map(|s| s.id.clone())
        .collect();
    state.saved.sessions.retain(|s| !ended(s));
    for id in &ids {
        end(state, id);
    }
    ids.len()
}

/// Written whole to a temporary file at `0600` and renamed over the old one.
fn write(file: &Path, saved: &Saved) -> Result<(), Error> {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;

    let failed = |error| Error::Unwritable(file.to_owned(), error);
    let text = toml::to_string(saved).map_err(|error| failed(std::io::Error::other(error)))?;
    let dir = file.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir).map_err(failed)?;
    let temp = dir.join(TEMP);
    let _ = std::fs::remove_file(&temp);
    let mut out = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temp)
        .map_err(failed)?;
    out.write_all(text.as_bytes()).map_err(failed)?;
    out.sync_all().map_err(failed)?;
    std::fs::rename(&temp, file).map_err(failed)
}

fn sign_in(
    state: &mut Held,
    passkey: &str,
    device: &str,
    read_only: bool,
    now: u64,
) -> (String, Session) {
    let token = token();
    state.saved.sessions.retain(|s| s.ends > now);
    let session = Session {
        id: id(),
        passkey: passkey.to_owned(),
        device: device.to_owned(),
        hash: hash_of(&token, read_only),
        made: now,
        ends: now + SESSION_LIFE,
        read_only,
    };
    state.saved.sessions.push(session.clone());
    (token, session)
}

fn end(state: &mut Held, id: &str) {
    if let Some(sender) = state.ended.remove(id) {
        sender.send_replace(true);
    }
}

/// Opens a ceremony for `node`, unless it has [`CEREMONY_LIMIT`] open.
fn ceremony(state: &mut Held, now: u64, node: &str, ceremony: Ceremony) -> Result<String, Error> {
    state
        .ceremonies
        .retain(|_, (made, ..)| *made + CEREMONY_LIFE > now);
    let open = state
        .ceremonies
        .values()
        .filter(|(_, by, _)| by == node)
        .count();
    if open >= CEREMONY_LIMIT {
        return Err(Error::TooMany);
    }
    let id = id();
    state
        .ceremonies
        .insert(id.clone(), (now, node.to_owned(), ceremony));
    Ok(id)
}

/// The ceremony `id` and the node that started it.
fn take_ceremony(state: &mut Held, id: &str, now: u64) -> Option<(String, Ceremony)> {
    let (made, node, ceremony) = state.ceremonies.remove(id)?;
    (made + CEREMONY_LIFE > now).then_some((node, ceremony))
}

fn device_name(name: &str) -> Result<String, Error> {
    let name = name.trim();
    let usable =
        !name.is_empty() && name.chars().count() <= 40 && !name.chars().any(char::is_control);
    usable.then(|| name.to_owned()).ok_or(Error::BadName)
}

/// SHA-256 in hex.
pub(crate) fn hash(token: &str) -> String {
    Sha256::digest(token.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn hash_of(token: &str, read_only: bool) -> String {
    if read_only {
        hash(&format!("{READS}{token}"))
    } else {
        hash(token)
    }
}

/// A failed `getrandom` aborts: an authoriser with no randomness must not
/// hand out a guessable token.
#[allow(clippy::expect_used)]
fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0u8; N];
    getrandom::fill(&mut bytes).expect("the kernel's random source answers");
    bytes
}

/// 32 random bytes, URL-safe base64 with no padding (decision 4).
fn token() -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(random::<32>())
}

fn id() -> String {
    random::<8>()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Eight characters from [`ALPHABET`], drawn without bias.
fn code() -> String {
    let limit = (256 / ALPHABET.len() * ALPHABET.len()) as u8;
    let mut code = String::with_capacity(CODE_LENGTH);
    while code.len() < CODE_LENGTH {
        for byte in random::<16>() {
            if byte < limit && code.len() < CODE_LENGTH {
                code.push(ALPHABET[byte as usize % ALPHABET.len()] as char);
            }
        }
    }
    code
}

pub(crate) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// The `Set-Cookie` value for `token`, with all five attributes.
pub fn cookie(token: &str) -> String {
    format!("{COOKIE}={token}; Secure; HttpOnly; SameSite=Strict; Path=/; Max-Age={SESSION_LIFE}")
}

/// The `Set-Cookie` value that clears the cookie.
pub fn cleared() -> String {
    format!("{COOKIE}=; Secure; HttpOnly; SameSite=Strict; Path=/; Max-Age=0")
}

/// The session token in a `Cookie` header, if any.
pub fn token_in(headers: &axum::http::HeaderMap) -> Option<&str> {
    cookie_in(headers, COOKIE)
}

/// The value of the cookie `name` in a `Cookie` header, if it has one.
pub fn cookie_in<'a>(headers: &'a axum::http::HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get_all(axum::http::header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .find_map(|pair| {
            let (found, value) = pair.trim().split_once('=')?;
            (found == name && !value.is_empty()).then_some(value)
        })
}

/// The token in `Authorization: Bearer <token>`, if any.
pub fn bearer(headers: &axum::http::HeaderMap) -> Option<&str> {
    let value = headers
        .get(axum::http::header::AUTHORIZATION)?
        .to_str()
        .ok()?;
    let (scheme, token) = value.split_once(' ')?;
    (scheme.eq_ignore_ascii_case("bearer") && !token.trim().is_empty()).then(|| token.trim())
}

/// The sign-in routes (decisions 1 to 4, 9 and 13). The gate in `write.rs`
/// asks only [`owner_node`] of the four ceremony halves, so the owner's own
/// node reaches them with no cookie (decision 8, amended 2026-11-12); every
/// other route here needs the owner.
pub fn router<I, S>(authoriser: Authoriser<I>, fleet: Fleet) -> Router<S>
where
    I: Inventory + Clone + Send + Sync + 'static,
    S: Clone + Send + Sync + 'static,
{
    Router::new()
        .route("/passkey", get(listed::<I>))
        .route("/passkey/code", post(enrol_code::<I>))
        .route("/passkey/{name}", delete(removed::<I>))
        .route("/passkey/register/start", post(register_start::<I>))
        .route("/passkey/register/finish", post(register_finish::<I>))
        .route("/passkey/login/start", post(login_start::<I>))
        .route("/passkey/login/finish", post(login_finish::<I>))
        .route("/sessions/{id}", delete(revoked::<I>))
        .route("/sessions/revoke-others", post(revoked_others::<I>))
        .route("/sessions/read/{name}", post(read_only::<I>))
        .route("/join/code", post(join_code::<I>))
        .with_state(Signing { authoriser, fleet })
}

#[derive(Clone)]
struct Signing<I> {
    authoriser: Authoriser<I>,
    fleet: Fleet,
}

impl<I: Inventory> Signing<I> {
    fn passkeys(&self) -> &Passkeys {
        self.authoriser.passkeys()
    }

    async fn origin(&self) -> Result<String, Refused> {
        crate::write::dashboard_origin(&self.authoriser, &self.fleet)
            .await
            .ok_or_else(|| {
                Refused::Unlooked("the hub does not know its MagicDNS name yet".to_owned())
            })
    }

    /// The relying party for [`crate::write::dashboard_origin`].
    async fn relying(&self) -> Result<Arc<Relying>, Refused> {
        let origin = self.origin().await?;
        self.passkeys().relying(&origin).map_err(refused)
    }
}

pub(crate) fn refused(error: Error) -> Refused {
    let status = match &error {
        Error::WrongCode | Error::Unknown => StatusCode::UNAUTHORIZED,
        Error::NoCeremony
        | Error::BadName
        | Error::Webauthn(_)
        | Error::OtherFields
        | Error::Unverified => StatusCode::BAD_REQUEST,
        Error::Taken(_) => StatusCode::CONFLICT,
        Error::TooMany => StatusCode::TOO_MANY_REQUESTS,
        Error::Relying(_) => StatusCode::SERVICE_UNAVAILABLE,
        Error::Unwritable(..) => StatusCode::INTERNAL_SERVER_ERROR,
    };
    Refused::Verb {
        status,
        said: chain(&error),
    }
}

#[derive(Debug, serde::Serialize)]
struct Code {
    code: String,
    /// Seconds.
    expires_in: u64,
}

async fn enrol_code<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Signing<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
) -> Result<Json<Code>, Refused> {
    let caller = allowed(&state.authoriser, &from, &headers).await?;
    tracing::info!("an enrolment code for {}", caller.node);
    Ok(Json(Code {
        code: state.passkeys().enrol_code(),
        expires_in: state.passkeys().0.code_life,
    }))
}

#[derive(Debug, serde::Serialize)]
struct JoinCode {
    code: String,
    expires_in: u64,
    /// What the owner pastes on the new machine.
    command: String,
}

async fn join_code<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Signing<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
) -> Result<Json<JoinCode>, Refused> {
    allowed(&state.authoriser, &from, &headers).await?;
    let origin = state.origin().await?;
    let code = state.passkeys().join_code();
    Ok(Json(JoinCode {
        command: format!("curl -fsSL '{origin}/join?code={code}' | sh"),
        code,
        expires_in: state.passkeys().0.code_life,
    }))
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct EnrolStart {
    code: String,
    device: String,
}

#[derive(Debug, serde::Deserialize, Default)]
#[serde(deny_unknown_fields, default)]
struct SignInStart {
    device: Option<String>,
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Finish<T> {
    ceremony: String,
    credential: T,
}

#[derive(Debug, serde::Serialize)]
struct Begun<T> {
    ceremony: String,
    options: T,
}

#[derive(Debug, serde::Serialize)]
struct Shown {
    id: String,
    passkey: String,
    device: String,
    made: u64,
    ends: u64,
    this_device: bool,
    read_only: bool,
}

impl Shown {
    fn of(session: Session, this: Option<&str>) -> Self {
        Self {
            this_device: this == Some(session.id.as_str()),
            id: session.id,
            passkey: session.passkey,
            device: session.device,
            made: session.made,
            ends: session.ends,
            read_only: session.read_only,
        }
    }
}

async fn register_start<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Signing<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
    Json(asked): Json<EnrolStart>,
) -> Result<Json<Begun<CreationChallengeResponse>>, Refused> {
    let caller = owner_node(&state.authoriser, &from, &headers).await?;
    let relying = state.relying().await?;
    let (ceremony, options) = state
        .passkeys()
        .enrol_start(&relying, &asked.code, &asked.device, &caller.node)
        .map_err(refused)?;
    Ok(Json(Begun { ceremony, options }))
}

async fn register_finish<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Signing<I>>,
    Json(asked): Json<Finish<RegisterPublicKeyCredential>>,
) -> Result<Response, Refused> {
    let relying = state.relying().await?;
    let (token, session) = state
        .passkeys()
        .enrol_finish(&relying, &asked.ceremony, &asked.credential)
        .map_err(refused)?;
    tracing::info!("enrolled the passkey {}", session.passkey);
    Ok(signed_in(&token, session))
}

async fn login_start<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Signing<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
    asked: Option<Json<SignInStart>>,
) -> Result<Json<Begun<RequestChallengeResponse>>, Refused> {
    let caller = owner_node(&state.authoriser, &from, &headers).await?;
    let relying = state.relying().await?;
    let asked = asked.map(|Json(asked)| asked).unwrap_or_default();
    let (ceremony, options) = state
        .passkeys()
        .sign_in_start(&relying, asked.device.as_deref(), &caller.node)
        .map_err(refused)?;
    Ok(Json(Begun { ceremony, options }))
}

async fn login_finish<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Signing<I>>,
    Json(asked): Json<Finish<PublicKeyCredential>>,
) -> Result<Response, Refused> {
    let relying = state.relying().await?;
    let (token, session) = state
        .passkeys()
        .sign_in_finish(&relying, &asked.ceremony, &asked.credential)
        .map_err(refused)?;
    tracing::info!("{} signed in with {}", session.device, session.passkey);
    Ok(signed_in(&token, session))
}

fn signed_in(token: &str, session: Session) -> Response {
    (
        [(header::SET_COOKIE, cookie(token))],
        Json(serde_json::json!({"session": Shown::of(session.clone(), Some(&session.id))})),
    )
        .into_response()
}

/// The owner, and the session this request carries, if any.
async fn owner<I: Inventory>(
    state: &Signing<I>,
    from: &Peer,
    headers: &HeaderMap,
) -> Result<Option<Session>, Refused> {
    match identify(&state.authoriser, from, headers).await? {
        Who::Owner(_, session) => Ok(session),
        Who::Reader(_) => Err(Refused::ReadOnly),
        Who::Agent { .. } => Err(Refused::AgentScope),
        Who::Delegate { .. } => Err(Refused::DelegateScope),
    }
}

async fn listed<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Signing<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, Refused> {
    let this = owner(&state, &from, &headers).await?;
    let this = this.as_ref().map(|session| session.id.as_str());
    let relying = state.relying().await.ok();
    let (keys, sessions) = state.passkeys().list();
    Ok(Json(serde_json::json!({
        "relying_party": relying.map(|relying| relying.id.clone()),
        "passkeys": keys
            .into_iter()
            .map(|(name, made)| serde_json::json!({"name": name, "made": made}))
            .collect::<Vec<_>>(),
        "sessions": sessions
            .into_iter()
            .map(|session| Shown::of(session, this))
            .collect::<Vec<_>>(),
    })))
}

async fn removed<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Signing<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
    Route(name): Route<String>,
) -> Result<Response, Refused> {
    let this = owner(&state, &from, &headers).await?;
    let Some(delegates) = state.passkeys().remove(&name).map_err(refused)? else {
        return Err(not_found(format!("no passkey is named {name}")));
    };
    tracing::info!("removed the passkey {name}, its sessions and its delegations");
    for account in delegates {
        crate::delegation::revoked(&state.fleet, &account).await;
    }
    let mine = this.is_some_and(|session| session.passkey == name);
    Ok(gone(mine))
}

async fn revoked<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Signing<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
    Route(id): Route<String>,
) -> Result<Response, Refused> {
    let this = owner(&state, &from, &headers).await?;
    if !state.passkeys().revoke(&id).map_err(refused)? {
        return Err(not_found(format!("no session has the id {id}")));
    }
    tracing::info!("revoked the session {id}");
    Ok(gone(this.is_some_and(|session| session.id == id)))
}

async fn revoked_others<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Signing<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, Refused> {
    let this = owner(&state, &from, &headers).await?;
    let keep = this.map(|session| session.id).unwrap_or_default();
    let ended = state.passkeys().revoke_others(&keep).map_err(refused)?;
    tracing::info!("signed out {ended} other sessions");
    Ok(Json(serde_json::json!({"revoked": ended})))
}

/// `yantra session read <name>` on the wire. The token is in the body and in
/// no cookie: a cookie would replace the session of the browser that asked.
async fn read_only<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Signing<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
    Route(name): Route<String>,
) -> Result<Json<serde_json::Value>, Refused> {
    let this = owner(&state, &from, &headers).await?;
    let by = this.as_ref().map(|session| session.passkey.as_str());
    let (token, session) = state.passkeys().read_only(&name, by).map_err(refused)?;
    tracing::info!("made the read-only session {}", session.id);
    Ok(Json(
        serde_json::json!({"token": token, "session": Shown::of(session, None)}),
    ))
}

/// 204, and the cookie cleared when the session ended was this one.
fn gone(mine: bool) -> Response {
    if mine {
        (StatusCode::NO_CONTENT, [(header::SET_COOKIE, cleared())]).into_response()
    } else {
        StatusCode::NO_CONTENT.into_response()
    }
}

fn not_found(said: String) -> Refused {
    Refused::Verb {
        status: StatusCode::NOT_FOUND,
        said,
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
pub(crate) mod tests {
    use super::*;
    use webauthn_authenticator_rs::WebauthnAuthenticator;
    use webauthn_authenticator_rs::softpasskey::SoftPasskey;

    pub(crate) const HUB: &str = "hub.example.ts.net";
    /// The node the tests call from, unless a test names another.
    pub(crate) const NODE: &str = "nPHONE";

    pub(crate) fn origin() -> Url {
        Url::parse(&format!("https://{HUB}:8443")).expect("an origin")
    }

    fn scratch(label: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("yantrad-passkey-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join(FILE)
    }

    /// Enrols one soft passkey named `name` and returns its token.
    pub(crate) fn enrolled(passkeys: &Passkeys, name: &str) -> (SoftPasskey, String, Session) {
        let relying = passkeys.relying(origin().as_str()).expect("a usable name");
        let code = passkeys.enrol_code();
        let (id, challenge) = passkeys
            .enrol_start(&relying, &code, name, NODE)
            .expect("an open code");
        let mut soft = SoftPasskey::new(true);
        let credential = soft
            .do_registration(origin(), challenge)
            .expect("the soft authenticator registers");
        let (token, session) = passkeys
            .enrol_finish(&relying, &id, &credential)
            .expect("the passkey verifies");
        (soft, token, session)
    }

    #[test]
    fn an_enrolment_signs_in_and_the_token_names_its_session() {
        let passkeys = Passkeys::memory();
        let (_, token, session) = enrolled(&passkeys, "iPhone");

        assert_eq!(passkeys.session(&token), Some(session.clone()));
        assert_eq!(session.ends - session.made, SESSION_LIFE);
        assert_eq!(session.passkey, "iPhone");
    }

    #[test]
    fn a_forged_token_and_the_stored_hash_are_refused() {
        let passkeys = Passkeys::memory();
        let (_, token, _) = enrolled(&passkeys, "iPhone");

        assert!(passkeys.session(&super::token()).is_none());
        assert!(passkeys.session(&hash(&token)).is_none());
        assert!(passkeys.session("").is_none());
    }

    #[test]
    fn an_expired_session_is_refused_and_dropped() {
        let passkeys = Passkeys::memory();
        let (_, token, session) = enrolled(&passkeys, "iPhone");

        assert!(passkeys.session_at(&token, session.ends).is_none());
        assert!(passkeys.session(&token).is_none(), "it is gone, not hidden");
    }

    #[test]
    fn a_sign_in_with_the_enrolled_passkey_makes_a_second_session() {
        let passkeys = Passkeys::memory();
        let (mut soft, first, _) = enrolled(&passkeys, "iPhone");
        let relying = passkeys.relying(origin().as_str()).expect("a usable name");

        let (id, challenge) = passkeys
            .sign_in_start(&relying, Some("Mac"), NODE)
            .expect("a passkey is enrolled");
        let answer = soft
            .do_authentication(origin(), challenge)
            .expect("the soft authenticator signs");
        let (second, session) = passkeys
            .sign_in_finish(&relying, &id, &answer)
            .expect("the assertion verifies");

        assert_eq!(session.device, "Mac");
        assert_ne!(first, second);
        assert!(passkeys.session(&first).is_some() && passkeys.session(&second).is_some());
        assert!(
            passkeys.sign_in_finish(&relying, &id, &answer).is_err(),
            "a ceremony is used once"
        );
    }

    /// The amendment: a configured origin's host is the rp id, and a passkey
    /// made and used on that origin verifies.
    #[test]
    fn a_configured_origin_is_the_relying_party() {
        let passkeys = Passkeys::memory();
        let own = "https://yantra.cloudx.run";
        let relying = passkeys.relying(own).expect("a usable origin");
        assert_eq!(relying.id, "yantra.cloudx.run");

        let code = passkeys.enrol_code();
        let (id, challenge) = passkeys
            .enrol_start(&relying, &code, "iPhone", NODE)
            .expect("an open code");
        let mut soft = SoftPasskey::new(true);
        let url = Url::parse(own).expect("an origin");
        let credential = soft
            .do_registration(url.clone(), challenge)
            .expect("the soft authenticator registers");
        passkeys
            .enrol_finish(&relying, &id, &credential)
            .expect("the passkey verifies");

        let (id, challenge) = passkeys
            .sign_in_start(&relying, Some("Mac"), NODE)
            .expect("a passkey is enrolled");
        let answer = soft
            .do_authentication(url, challenge)
            .expect("the soft authenticator signs");
        passkeys
            .sign_in_finish(&relying, &id, &answer)
            .expect("the assertion verifies");
    }

    #[test]
    fn yantra_origin_is_one_https_origin_and_nothing_else() {
        assert_eq!(
            configured_origin("https://yantra.cloudx.run").as_deref(),
            Some("https://yantra.cloudx.run")
        );
        assert_eq!(
            configured_origin("https://Yantra.cloudx.run/").as_deref(),
            Some("https://yantra.cloudx.run")
        );
        assert_eq!(
            configured_origin("https://yantra.cloudx.run:8443").as_deref(),
            Some("https://yantra.cloudx.run:8443")
        );
        for bad in [
            "yantra.cloudx.run",
            "not a url",
            "https://yantra.cloudx.run/dashboard",
            "https://yantra.cloudx.run/?a=b",
            "http://yantra.cloudx.run",
            "https://yantra.cloudx.run,https://hub.example.ts.net:8443",
            "https://owner@yantra.cloudx.run",
        ] {
            assert_eq!(configured_origin(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_code_is_used_once() {
        let mut codes = Codes::default();
        let code = codes.make(0, CODE_LIFE);

        assert_eq!(code.len(), CODE_LENGTH);
        assert!(code.bytes().all(|byte| ALPHABET.contains(&byte)));
        assert!(
            codes.take(&code.to_lowercase(), NODE, 1),
            "case does not matter"
        );
        assert!(!codes.take(&code, NODE, 2));
    }

    #[test]
    fn a_code_expires_after_ten_minutes() {
        let mut codes = Codes::default();
        let code = codes.make(0, CODE_LIFE);

        assert!(codes.check(&code, NODE, CODE_LIFE - 1));
        assert!(!codes.take(&code, NODE, CODE_LIFE));
    }

    /// Decision 8's 2026-11-12 note: one node's wrong codes void no other
    /// node's open code.
    #[test]
    fn five_wrong_codes_in_a_row_void_every_open_code_for_that_node_alone() {
        let mut codes = Codes::default();
        let (one, two) = (codes.make(0, CODE_LIFE), codes.make(0, CODE_LIFE));
        for _ in 0..4 {
            assert!(!codes.check("WRONGONE", "nA", 1));
        }
        assert!(codes.check(&one, "nA", 1), "four wrong do not");
        for _ in 0..4 {
            assert!(!codes.check("WRONGONE", "nA", 1));
        }
        assert!(!codes.check("WRONGONE", "nB", 1), "B's count is its own");
        assert!(codes.check(&one, "nA", 1), "so A is still at four");
        for _ in 0..5 {
            assert!(!codes.check("WRONGONE", "nA", 1));
        }

        assert!(!codes.take(&one, "nA", 1));
        assert!(!codes.check(&two, "nA", 1));
        let later = codes.make(1, CODE_LIFE);
        assert!(codes.take(&later, "nA", 1), "a code made later is open");
        assert!(codes.take(&one, "nB", 1), "B's code is still open");
        assert!(codes.take(&two, "nB", 1));
    }

    #[test]
    fn a_node_opens_sixteen_ceremonies_and_no_more() {
        let passkeys = Passkeys::memory();
        let (mut soft, ..) = enrolled(&passkeys, "iPhone");
        let relying = passkeys.relying(origin().as_str()).expect("a usable name");
        let start = |node: &str| passkeys.sign_in_start(&relying, None, node);

        let (id, challenge) = start("nA").expect("the first");
        for _ in 1..CEREMONY_LIMIT {
            start("nA").expect("under the cap");
        }
        assert!(matches!(start("nA"), Err(Error::TooMany)));
        assert!(start("nB").is_ok(), "the cap is for each node");

        let answer = soft.do_authentication(origin(), challenge).expect("signs");
        passkeys
            .sign_in_finish(&relying, &id, &answer)
            .expect("the assertion verifies");
        assert!(start("nA").is_ok(), "a finished ceremony frees a slot");
        assert!(matches!(start("nA"), Err(Error::TooMany)));
    }

    #[test]
    fn a_join_code_joins_once_and_then_names_only_the_node_that_took_it() {
        let passkeys = Passkeys::memory();
        let code = passkeys.join_code();

        assert!(!passkeys.joined(&code, "nMAC"), "not taken yet");
        assert!(passkeys.take_join(&code, "nMAC"));
        assert!(!passkeys.take_join(&code, "nMAC"), "used once");
        assert!(passkeys.joined(&code, "nMAC"));
        assert!(!passkeys.joined(&code, "nOTHER"));
        assert!(
            !passkeys.take_join(&passkeys.enrol_code(), "nMAC"),
            "kinds differ"
        );
    }

    #[test]
    fn a_wrong_code_cannot_start_an_enrolment() {
        let passkeys = Passkeys::memory();
        let relying = passkeys.relying(origin().as_str()).expect("a usable name");

        assert!(matches!(
            passkeys.enrol_start(&relying, "AAAAAAAA", "iPhone", NODE),
            Err(Error::WrongCode)
        ));
    }

    #[test]
    fn removing_a_passkey_revokes_its_sessions_and_closes_their_sockets() {
        let passkeys = Passkeys::memory();
        let (_, token, session) = enrolled(&passkeys, "iPhone");
        let ended = passkeys.ended(&session.id);

        assert!(passkeys.remove("iPhone").expect("in memory").is_some());

        assert!(passkeys.session(&token).is_none());
        assert!(*ended.borrow());
    }

    #[test]
    fn sign_out_everywhere_else_keeps_this_session() {
        let passkeys = Passkeys::memory();
        let (mut soft, here, kept) = enrolled(&passkeys, "iPhone");
        let relying = passkeys.relying(origin().as_str()).expect("name");
        let (id, challenge) = passkeys
            .sign_in_start(&relying, None, NODE)
            .expect("enrolled");
        let answer = soft.do_authentication(origin(), challenge).expect("signs");
        let (there, _) = passkeys.sign_in_finish(&relying, &id, &answer).expect("ok");

        assert_eq!(passkeys.revoke_others(&kept.id).expect("in memory"), 1);

        assert!(passkeys.session(&here).is_some());
        assert!(passkeys.session(&there).is_none());
    }

    #[test]
    fn an_agent_token_ends_when_it_is_dropped() {
        let passkeys = Passkeys::memory();
        let minted = passkeys.mint_agent("web");
        let token = minted.token.clone();

        assert_eq!(passkeys.agent(&token).as_deref(), Some("web"));
        assert!(passkeys.session(&token).is_none(), "it is not a session");
        drop(minted);
        assert!(passkeys.agent(&token).is_none());
    }

    #[test]
    fn the_file_is_0600_and_holds_hashes_and_never_a_token() {
        use std::os::unix::fs::PermissionsExt as _;

        let file = scratch("file");
        let passkeys = Passkeys::open(file.clone());
        let (_, token, _) = enrolled(&passkeys, "iPhone");

        let text = std::fs::read_to_string(&file).expect("written");
        let mode = std::fs::metadata(&file)
            .expect("there")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
        assert!(!text.contains(&token));
        assert!(text.contains(&hash(&token)));

        let again = Passkeys::open(file);
        assert!(
            again.session(&token).is_some(),
            "a restart keeps the session"
        );
        assert_eq!(again.list().0.len(), 1);
    }

    #[test]
    fn a_read_only_session_is_kept_as_a_hash_and_a_field_and_never_a_token() {
        let file = scratch("read-only");
        let passkeys = Passkeys::open(file.clone());
        let (_, _, owner) = enrolled(&passkeys, "iPhone");

        let (token, session) = passkeys
            .read_only(" walk ", Some(&owner.passkey))
            .expect("a usable name");

        assert!(session.read_only);
        assert_eq!(
            (session.device.as_str(), session.passkey.as_str()),
            ("walk", "iPhone")
        );
        assert_eq!(session.ends - session.made, SESSION_LIFE);
        let text = std::fs::read_to_string(&file).expect("written");
        assert!(text.contains("read_only = true"), "{text}");
        assert!(text.contains(&session.hash), "{text}");
        assert!(!text.contains(&token), "{text}");
        assert_eq!(Passkeys::open(file).session(&token), Some(session));
    }

    /// The downgrade proof. A daemon older than `read_only` matches a row on
    /// SHA-256 of the cookie's value. The stored hash is not that of the
    /// token, and no header value holds the bytes it is the hash of.
    #[test]
    fn a_read_only_row_matches_no_cookie_as_a_full_session() {
        let passkeys = Passkeys::memory();
        let (token, session) = passkeys.read_only("walk", None).expect("a usable name");

        assert_ne!(session.hash, hash(&token));
        let hashed = format!("{READS}{token}");
        assert_eq!(session.hash, hash(&hashed));
        assert!(
            axum::http::HeaderValue::from_str(&format!("{COOKIE}={hashed}")).is_err(),
            "a cookie cannot carry what the row is the hash of"
        );

        // The row as an older daemon writes it back: the field is gone.
        let mut state = passkeys.lock();
        state.saved.sessions[0].read_only = false;
        drop(state);
        assert!(passkeys.session(&token).is_none());
    }

    #[test]
    fn a_read_only_session_ends_after_30_days() {
        let passkeys = Passkeys::memory();
        let (token, session) = passkeys.read_only("walk", None).expect("a usable name");

        assert!(passkeys.session_at(&token, session.ends - 1).is_some());
        assert!(passkeys.session_at(&token, session.ends).is_none());
        assert!(passkeys.list().1.is_empty(), "it is gone, not hidden");
    }

    #[test]
    fn removing_a_passkey_revokes_the_read_only_sessions_it_made() {
        let passkeys = Passkeys::memory();
        let (_, _, owner) = enrolled(&passkeys, "iPhone");
        let (mine, _) = passkeys
            .read_only("walk", Some(&owner.passkey))
            .expect("a usable name");
        let (hubs, _) = passkeys.read_only("hub", None).expect("a usable name");

        assert!(passkeys.remove("iPhone").expect("in memory").is_some());

        assert!(passkeys.session(&mine).is_none());
        assert!(
            passkeys.session(&hubs).is_some(),
            "the socket made this one"
        );
        assert!(
            passkeys.remove("").expect("in memory").is_none(),
            "no passkey is named so"
        );
    }

    #[test]
    fn a_read_only_session_needs_a_device_name() {
        let passkeys = Passkeys::memory();

        assert!(matches!(passkeys.read_only(" ", None), Err(Error::BadName)));
        assert!(passkeys.list().1.is_empty());
    }

    #[test]
    fn a_file_with_no_read_only_field_loads_as_full_sessions() {
        let file = scratch("old-file");
        let passkeys = Passkeys::open(file.clone());
        let (_, token, _) = enrolled(&passkeys, "iPhone");
        let text = std::fs::read_to_string(&file).expect("written");
        let old: String = text
            .lines()
            .filter(|line| !line.starts_with("read_only"))
            .map(|line| format!("{line}\n"))
            .collect();
        assert_ne!(old, text, "the new file names the field");
        std::fs::write(&file, old).expect("writable");

        let session = Passkeys::open(file).session(&token).expect("it loads");

        assert!(!session.read_only);
    }

    /// An account of this machine that is not the daemon's and is in no
    /// `yantra` group, for a test that needs a real peer uid.
    pub(crate) fn nobody() -> (String, u32) {
        let user = nix::unistd::User::from_name("nobody")
            .ok()
            .flatten()
            .expect("this machine has the account nobody");
        (user.name, user.uid.as_raw())
    }

    pub(crate) fn terms(account: &str, workspaces: &[&str]) -> Terms {
        Terms {
            account: account.to_owned(),
            workspaces: workspaces.iter().map(|name| (*name).to_owned()).collect(),
            days: 7,
            mode: PermissionMode::AutoAcceptEdits,
        }
    }

    pub(crate) fn lent(names: &[&str]) -> Vec<Lent> {
        names
            .iter()
            .map(|name| Lent {
                name: (*name).to_owned(),
                machine: "g14".to_owned(),
                repo: format!("owner/{name}"),
            })
            .collect()
    }

    /// Approves `terms` for `uid` with `soft`, as the Delegations sheet does.
    pub(crate) fn delegated(
        passkeys: &Passkeys,
        soft: &mut SoftPasskey,
        terms: &Terms,
        uid: u32,
    ) -> Delegation {
        let relying = passkeys.relying(origin().as_str()).expect("a usable name");
        let names: Vec<&str> = terms.workspaces.iter().map(String::as_str).collect();
        let (id, challenge) = passkeys
            .delegate_start(&relying, terms.clone(), uid, lent(&names), NODE)
            .expect("a passkey is enrolled");
        let answer = soft
            .do_authentication(origin(), challenge)
            .expect("the soft authenticator signs");
        passkeys
            .delegate_finish(&relying, &id, &answer, terms)
            .expect("the assertion verifies")
    }

    #[test]
    fn an_approval_makes_a_row_that_names_the_passkey_and_ends_in_seven_days() {
        let passkeys = Passkeys::memory();
        let (mut soft, ..) = enrolled(&passkeys, "iPhone");

        let made = delegated(&passkeys, &mut soft, &terms("biswa", &["web"]), 1000);

        assert_eq!(
            (made.account.as_str(), made.uid, made.passkey.as_str()),
            ("biswa", 1000, "iPhone")
        );
        assert_eq!(made.ends - made.made, 7 * DAY);
        assert_eq!(made.workspaces, lent(&["web"]));
        assert_eq!(passkeys.delegation("biswa", 1000), Some(made.clone()));
        assert_eq!(passkeys.delegations(), vec![made]);
        assert!(passkeys.delegation("biswa", 1001).is_none(), "another uid");
        assert!(
            passkeys.delegation("karigar", 1000).is_none(),
            "the uid names another account now"
        );
    }

    /// ADR-0049's first *Not verified* item: the ceremony holds the terms, so
    /// an assertion made for one account approves no other.
    #[test]
    fn an_assertion_for_other_fields_makes_no_delegation() {
        let passkeys = Passkeys::memory();
        let (mut soft, ..) = enrolled(&passkeys, "iPhone");
        let relying = passkeys.relying(origin().as_str()).expect("a usable name");
        let shown = terms("biswa", &["web"]);

        for sent in [
            terms("karigar", &["web"]),
            terms("biswa", &["web", "infra"]),
            Terms {
                days: 30,
                ..shown.clone()
            },
            Terms {
                mode: PermissionMode::FullAccess,
                ..shown.clone()
            },
        ] {
            let (id, challenge) = passkeys
                .delegate_start(&relying, shown.clone(), 1000, lent(&["web"]), NODE)
                .expect("a passkey is enrolled");
            let answer = soft.do_authentication(origin(), challenge).expect("signs");

            let refused = passkeys.delegate_finish(&relying, &id, &answer, &sent);

            assert!(matches!(refused, Err(Error::OtherFields)), "{sent:?}");
            assert!(
                matches!(
                    passkeys.delegate_finish(&relying, &id, &answer, &shown),
                    Err(Error::NoCeremony)
                ),
                "a refused ceremony is spent"
            );
        }
        assert!(passkeys.delegations().is_empty());
    }

    #[test]
    fn a_sign_in_assertion_approves_no_delegation() {
        let passkeys = Passkeys::memory();
        let (mut soft, ..) = enrolled(&passkeys, "iPhone");
        let relying = passkeys.relying(origin().as_str()).expect("a usable name");
        let (id, challenge) = passkeys
            .sign_in_start(&relying, None, NODE)
            .expect("enrolled");
        let answer = soft.do_authentication(origin(), challenge).expect("signs");

        let refused = passkeys.delegate_finish(&relying, &id, &answer, &terms("biswa", &["web"]));

        assert!(matches!(refused, Err(Error::NoCeremony)));
    }

    #[test]
    fn a_new_approval_replaces_the_accounts_row() {
        let passkeys = Passkeys::memory();
        let (mut soft, ..) = enrolled(&passkeys, "iPhone");
        delegated(&passkeys, &mut soft, &terms("biswa", &["web"]), 1000);

        let second = delegated(&passkeys, &mut soft, &terms("biswa", &["infra"]), 1000);

        assert_eq!(passkeys.delegations(), vec![second]);
    }

    #[test]
    fn a_delegation_ends_by_date_and_the_sweep_finds_it_once() {
        let passkeys = Passkeys::memory();
        let (mut soft, ..) = enrolled(&passkeys, "iPhone");
        let made = delegated(&passkeys, &mut soft, &terms("biswa", &["web"]), 1000);

        assert!(
            passkeys
                .delegation_at("biswa", 1000, made.ends - 1)
                .is_some()
        );
        assert!(passkeys.delegation_at("biswa", 1000, made.ends).is_none());
        assert!(
            passkeys
                .end_delegations_at(made.ends - 1)
                .expect("in memory")
                .is_empty()
        );
        assert_eq!(
            passkeys.end_delegations_at(made.ends).expect("in memory"),
            vec![made]
        );
        assert!(
            passkeys
                .end_delegations_at(u64::MAX)
                .expect("in memory")
                .is_empty(),
            "the row left the file, so a restart finds no end again"
        );
    }

    #[test]
    fn a_revoke_drops_the_row_and_says_which() {
        let passkeys = Passkeys::memory();
        let (mut soft, ..) = enrolled(&passkeys, "iPhone");
        let made = delegated(&passkeys, &mut soft, &terms("biswa", &["web"]), 1000);

        assert_eq!(
            passkeys.revoke_delegation("biswa").expect("in memory"),
            Some(made)
        );
        assert!(passkeys.delegation("biswa", 1000).is_none());
        assert_eq!(
            passkeys.revoke_delegation("biswa").expect("in memory"),
            None
        );
    }

    #[test]
    fn removing_a_passkey_revokes_the_delegations_it_approved() {
        let passkeys = Passkeys::memory();
        let (mut phone, ..) = enrolled(&passkeys, "iPhone");
        let (mut mac, ..) = enrolled(&passkeys, "Mac");
        delegated(&passkeys, &mut phone, &terms("biswa", &["web"]), 1000);
        let kept = delegated(&passkeys, &mut mac, &terms("karigar", &["web"]), 1001);

        let revoked = passkeys.remove("iPhone").expect("in memory");

        assert_eq!(revoked, Some(vec!["biswa".to_owned()]));
        assert_eq!(passkeys.delegations(), vec![kept]);
    }

    #[test]
    fn a_delegation_row_is_in_the_0600_file_with_no_secret_and_survives_a_restart() {
        use std::os::unix::fs::PermissionsExt as _;

        let file = scratch("delegation");
        let passkeys = Passkeys::open(file.clone());
        let (mut soft, token, _) = enrolled(&passkeys, "iPhone");
        let made = delegated(&passkeys, &mut soft, &terms("biswa", &["web"]), 1000);

        let text = std::fs::read_to_string(&file).expect("written");
        let mode = std::fs::metadata(&file)
            .expect("there")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
        for line in [
            "[[delegation]]",
            "account = \"biswa\"",
            "uid = 1000",
            "passkey = \"iPhone\"",
            "mode = \"auto-accept-edits\"",
            "[[delegation.workspace]]",
            "name = \"web\"",
            "machine = \"g14\"",
            "repo = \"owner/web\"",
        ] {
            assert!(text.contains(line), "{line}: {text}");
        }
        assert!(!text.contains(&token), "{text}");
        let row = text.split("[[delegation]]").nth(1).expect("the row");
        assert!(!row.contains("hash") && !row.contains("token"), "{row}");

        assert_eq!(Passkeys::open(file).delegations(), vec![made]);
    }

    #[test]
    fn a_file_with_no_delegation_loads() {
        let file = scratch("no-delegation");
        let passkeys = Passkeys::open(file.clone());
        let (_, token, _) = enrolled(&passkeys, "iPhone");
        let text = std::fs::read_to_string(&file).expect("written");
        assert!(!text.contains("delegation"), "{text}");

        let again = Passkeys::open(file);

        assert!(again.session(&token).is_some());
        assert!(again.delegations().is_empty());
    }

    #[test]
    fn the_cookie_carries_all_five_attributes() {
        let cookie = cookie("abc");

        assert!(cookie.starts_with("__Host-yantra_session=abc; "));
        for attribute in [
            "Secure",
            "HttpOnly",
            "SameSite=Strict",
            "Path=/",
            "Max-Age=2592000",
        ] {
            assert!(
                cookie.split("; ").any(|part| part == attribute),
                "{attribute}"
            );
        }
    }

    #[test]
    fn the_token_is_read_from_among_other_cookies() {
        let mut headers = axum::http::HeaderMap::new();
        headers.insert(
            axum::http::header::COOKIE,
            "a=b; __Host-yantra_session=tok; c=d"
                .parse()
                .expect("a header"),
        );

        assert_eq!(token_in(&headers), Some("tok"));
    }
}
