//! The routes that **act**, and the identity that authorises them
//! ([ADR-0016](../../../docs/adr/0016-the-dashboard-writes-and-tailscale-identity-authorises-it.md)).
//!
//! **The kernel proves the local hop, and no address is trusted for where it
//! points** ([ADR-0042](../../../docs/adr/0042-the-proxy-hop-is-proved-by-the-kernel.md)).
//! On TCP the peer is the caller, and a peer that is one of this daemon's own
//! addresses is refused: any account on this machine could have opened it. On
//! the Unix socket `SO_PEERCRED` names the account. uid 0 is `tailscale serve`
//! and the one account `YANTRA_PROXY_ACCOUNT` names is a proxy such as Caddy;
//! either's `X-Forwarded-For` is the caller. The daemon's own account or a member
//! of the `yantra` group is this machine; any other account may only join itself.
//!
//! **One exception: an account the owner lent a delegation**
//! ([ADR-0049](../../../docs/adr/0049-the-owner-delegates-chat-threads-to-a-hub-account.md)).
//! Its uid on the socket is the proof, and it presents nothing. It is
//! [`Who::Delegate`], and the gate passes it on [`delegate_may`]'s routes
//! only. On TCP it is refused as every local account is.
//!
//! Until Y-112 the API answered 405 to every write and the dashboard handed
//! over a command to paste into a terminal, which from a phone is worth
//! nothing. These routes are the CLI's own verbs and nothing more: the daemon
//! may do what `yantra` can already do, and the library decides how
//! ([ADR-0005](../../../docs/adr/0005-core-logic-in-a-library-crate.md)).
//!
//! **These handlers await ssh, and that is not a violation of this crate's
//! rule.** The rule exists because a browser polls reads whether or not anyone
//! is looking; a write happens when a person taps a button, once.

use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;

use axum::Json;
use axum::Router;
use axum::extract::connect_info::Connected;
use axum::extract::{ConnectInfo, Path, State};
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post, put};
use axum::serve::IncomingStream;
use nix::unistd::{Gid, Group, Uid, User};
use tokio::net::{TcpListener, UnixListener};
use yantra_core::github;
use yantra_core::install;
use yantra_core::inventory::{self, Caller, Inventory};
use yantra_core::notify;
use yantra_core::{
    agent, chat, clone, command, commit, dirs, doctor, down, edit, logs, mention, price, probe,
    remove, resume, sessions, status, terminfo, thread, tmux, tokens, up, workspace,
};
use yantra_core::{identity, join, ssh, update};

use crate::api::{Answer, Checked};
use crate::chat::Doing;
use crate::events::{self, Event};
use crate::heartbeat::Fleet;
use crate::passkey::{self, Passkeys};
use crate::refresh::Model;
use crate::store::{self, Row, Status, Store};

/// `tailscaled` writes this with `Set` from the connection it terminated, so it
/// carries one address and never a list ([ADR-0017]).
///
/// [ADR-0017]: ../../../docs/adr/0017-the-forwarded-address-is-the-caller-when-the-hop-is-ours.md
const FORWARDED_FOR: &str = "x-forwarded-for";

/// The group whose members are this machine's owner on the socket (ADR-0042 §3).
const GROUP: &str = "yantra";

/// Who opened the connection, as the listener that accepted it can tell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Peer {
    Tcp(SocketAddr),
    /// The uid `SO_PEERCRED` (`getpeereid` on macOS) names, or `None` when it
    /// failed, which refuses every route.
    Unix(Option<u32>),
}

impl From<SocketAddr> for Peer {
    fn from(address: SocketAddr) -> Self {
        Self::Tcp(address)
    }
}

impl Connected<IncomingStream<'_, TcpListener>> for Peer {
    fn connect_info(stream: IncomingStream<'_, TcpListener>) -> Self {
        Self::Tcp(*stream.remote_addr())
    }
}

impl Connected<IncomingStream<'_, UnixListener>> for Peer {
    fn connect_info(stream: IncomingStream<'_, UnixListener>) -> Self {
        Self::Unix(stream.io().peer_cred().ok().map(|cred| cred.uid()))
    }
}

/// What a peer is once its account is looked up: the input to the one pure
/// decision, [`Authoriser::caller_address`].
#[derive(Debug, Clone, PartialEq, Eq)]
enum Hop {
    Tcp(IpAddr),
    /// A proxy on the socket: uid 0, which is `tailscale serve` as `tailscaled`
    /// runs as root, or the account [`Authoriser::proxied_by`] names.
    Serve,
    /// The daemon's own account or a member of [`GROUP`], so the caller is
    /// this machine.
    Owner,
    /// Any other account, by name and uid.
    Other(String, u32),
    /// No credentials, or a lookup that failed.
    Unknown,
}

/// Who to ask about a caller, the addresses this daemon bound, its own account
/// and the socket a refusal names.
///
/// `bound` is `listen_on`'s set exactly. A TCP peer in it is refused, and a
/// forwarded address in it is refused, because each is this machine and the
/// account behind it is unknown.
#[derive(Clone)]
pub struct Authoriser<I> {
    inventory: I,
    bound: Arc<[IpAddr]>,
    me: u32,
    proxy: Option<u32>,
    /// `YANTRA_ORIGIN`, when the dashboard is served under the owner's own name.
    origin: Option<Arc<str>>,
    socket: Arc<std::path::Path>,
    passkeys: Passkeys,
}

/// Who a request is, once [`identify`] has decided (ADR-0044 decisions 5, 10, 12).
#[derive(Debug, Clone)]
pub(crate) enum Who {
    /// The owner: on the socket with no session, or on the network with one.
    Owner(Caller, Option<passkey::Session>),
    /// The owner's read-only session (the 2026-11-24 note on decisions 4 and
    /// 9). It passes the gate on [`reader_may`]'s reads, and a handler that
    /// checks its caller passes it only through [`reading`].
    Reader(Caller),
    /// A session or Chat turn the daemon started, by the workspace it is in.
    Agent { caller: Caller, workspace: String },
    /// A hub account the owner lent a delegation (ADR-0049 decision 2). It
    /// passes the gate on [`delegate_may`]'s routes, and every other check
    /// of a caller refuses it.
    Delegate {
        caller: Caller,
        delegation: passkey::Delegation,
    },
}

impl Who {
    pub(crate) fn caller(&self) -> &Caller {
        match self {
            Self::Owner(caller, _)
            | Self::Reader(caller)
            | Self::Agent { caller, .. }
            | Self::Delegate { caller, .. } => caller,
        }
    }
}

/// What a request on the network presents (ADR-0044 decisions 5, 12).
enum Presented {
    /// The daemon's own account or the `yantra` group on the socket (decision 10).
    Socket,
    Session(passkey::Session),
    Agent(String),
    /// Another account on the socket with a live delegation (ADR-0049).
    Delegate(passkey::Delegation),
}

impl<I: Inventory> Authoriser<I> {
    pub fn new(
        inventory: I,
        bound: &[SocketAddr],
        socket: &std::path::Path,
        passkeys: Passkeys,
    ) -> Self {
        Self {
            inventory,
            bound: bound.iter().map(SocketAddr::ip).collect(),
            me: nix::unistd::geteuid().as_raw(),
            proxy: None,
            origin: None,
            socket: socket.into(),
            passkeys,
        }
    }

    /// Trust one more account as a proxy, with exactly uid 0's rules (ADR-0042).
    #[must_use]
    pub fn proxied_by(self, uid: Option<u32>) -> Self {
        Self { proxy: uid, ..self }
    }

    /// Serve the dashboard at `origin` rather than the MagicDNS name.
    #[must_use]
    pub fn served_at(self, origin: Option<String>) -> Self {
        Self {
            origin: origin.map(Into::into),
            ..self
        }
    }

    /// The uid of the hub account `name` when it may hold a delegation
    /// (ADR-0049 decision 2): it exists, and it is not root, the daemon's own
    /// account, the proxy account or a member of the `yantra` group. Each of
    /// those holds more than a delegation lends. It reads the account files,
    /// so it runs on a blocking thread (I-13).
    pub(crate) fn delegable(&self, name: &str) -> Result<u32, Refused> {
        let excluded = |why: &str| Refused::Verb {
            status: StatusCode::BAD_REQUEST,
            said: format!("the account {name} takes no delegation: {why}"),
        };
        let user = User::from_name(name)
            .ok()
            .flatten()
            .ok_or_else(|| Refused::Verb {
                status: StatusCode::NOT_FOUND,
                said: format!("this hub has no account {name}"),
            })?;
        let uid = user.uid.as_raw();
        if uid == 0 {
            return Err(excluded("root holds every right on this hub"));
        }
        if uid == self.me {
            return Err(excluded(
                "it is the daemon's own account, which is this machine's owner",
            ));
        }
        if Some(uid) == self.proxy {
            return Err(excluded(
                "it is the proxy account, whose requests come from other machines",
            ));
        }
        // ADR-0049 also excludes an account that an ADR-0040 grant names. No
        // such grant exists until Y-693, so there is nothing to check.
        match account(uid) {
            Hop::Other(..) => Ok(uid),
            Hop::Owner => Err(excluded(
                "it is a member of the yantra group, which is this machine's owner",
            )),
            _ => Err(Refused::Verb {
                status: StatusCode::SERVICE_UNAVAILABLE,
                said: format!("the account {name} could not be looked up"),
            }),
        }
    }

    /// The peer is a proxy, so its caller is another machine.
    pub(crate) fn is_proxy(&self, peer: &Peer) -> bool {
        matches!(*peer, Peer::Unix(Some(uid)) if uid == 0 || Some(uid) == self.proxy)
    }

    pub(crate) fn passkeys(&self) -> &Passkeys {
        &self.passkeys
    }

    /// Who to ask, for a route that names the caller's machine.
    pub(crate) fn inventory(&self) -> &I {
        &self.inventory
    }

    /// The lookup. Only another account costs one, off the worker (I-13).
    async fn hop(&self, peer: &Peer) -> Hop {
        match *peer {
            Peer::Tcp(from) => Hop::Tcp(from.ip()),
            Peer::Unix(None) => Hop::Unknown,
            _ if self.is_proxy(peer) => Hop::Serve,
            Peer::Unix(Some(uid)) if uid == self.me => Hop::Owner,
            Peer::Unix(Some(uid)) => tokio::task::spawn_blocking(move || account(uid))
                .await
                .unwrap_or(Hop::Unknown),
        }
    }

    /// ADR-0042 decisions 3 to 5, and ADR-0017 §3 for the header's shape.
    /// `admits_own` lets a `serve` hop from this machine's own address pass: a
    /// live session cookie names the person (ADR-0044 decision 5), and
    /// [`owner_node`] is how the owner on the hub gets one.
    fn caller_address(
        &self,
        hop: &Hop,
        headers: &HeaderMap,
        admits_own: bool,
    ) -> Result<IpAddr, Refused> {
        match hop {
            Hop::Tcp(from) if self.bound.contains(from) => {
                Err(Refused::OwnAddress(self.socket.clone()))
            }
            Hop::Tcp(from) => Ok(*from),
            Hop::Serve => {
                let from =
                    forwarded(headers)?.ok_or(Refused::Hop("the proxy forwarded no address"))?;
                if self.bound.contains(&from) && !admits_own {
                    return Err(Refused::Hop(
                        "the proxy forwarded this machine's own address, so the account that called is unknown",
                    ));
                }
                Ok(from)
            }
            Hop::Owner => self.bound.first().copied().ok_or(Refused::Hop(
                "this daemon bound no address to name this machine by",
            )),
            Hop::Other(name, _) => Err(Refused::Account(Some(name.clone()))),
            Hop::Unknown => Err(Refused::Account(None)),
        }
    }

    /// What the request presents. On the network that is a live session
    /// cookie or an agent token, and anything else is 401 (ADR-0044
    /// decisions 5, 11 and 12). The socket's owner presents nothing
    /// (decision 10). Any other socket account presents its uid, which passes
    /// only while a delegation names it and the account it resolves to
    /// (ADR-0049 decision 2).
    fn presented(&self, hop: &Hop, headers: &HeaderMap) -> Result<Presented, Refused> {
        match hop {
            Hop::Owner => Ok(Presented::Socket),
            Hop::Other(name, uid) => self
                .passkeys
                .delegation(name, *uid)
                .map(Presented::Delegate)
                .ok_or_else(|| Refused::Account(Some(name.clone()))),
            Hop::Unknown => Err(Refused::Account(None)),
            // Refused whatever it carries, so it names the socket first.
            Hop::Tcp(from) if self.bound.contains(from) => {
                Err(Refused::OwnAddress(self.socket.clone()))
            }
            Hop::Tcp(_) | Hop::Serve => {
                if let Some(token) = passkey::bearer(headers) {
                    return self
                        .passkeys
                        .agent(token)
                        .map(Presented::Agent)
                        .ok_or(Refused::SignIn);
                }
                passkey::token_in(headers)
                    .and_then(|token| self.passkeys.session(token))
                    .map(Presented::Session)
                    .ok_or(Refused::SignIn)
            }
        }
    }

    /// The whole decision: what the request presents, then ADR-0016's
    /// predicate on the address it comes from.
    async fn decide(&self, hop: &Hop, headers: &HeaderMap) -> Result<Who, Refused> {
        #[cfg(test)]
        if self.passkeys.is_trusting() {
            return Ok(Who::Owner(self.judge(hop, headers, false).await?, None));
        }
        let presented = self.presented(hop, headers)?;
        let signed_in = matches!(presented, Presented::Session(_));
        // A delegate's caller is this machine, as an account that joins itself is.
        let hop = match presented {
            Presented::Delegate(_) => &Hop::Owner,
            _ => hop,
        };
        let caller = self.judge(hop, headers, signed_in).await?;
        Ok(match presented {
            Presented::Socket => Who::Owner(caller, None),
            Presented::Session(session) if session.read_only => Who::Reader(caller),
            Presented::Session(session) => Who::Owner(caller, Some(session)),
            Presented::Agent(workspace) => Who::Agent { caller, workspace },
            Presented::Delegate(delegation) => Who::Delegate { caller, delegation },
        })
    }

    /// ADR-0016 §2 on the address [`Self::caller_address`] picks. Every branch
    /// that cannot *prove* the caller is this owner's own untagged node refuses.
    async fn judge(
        &self,
        hop: &Hop,
        headers: &HeaderMap,
        admits_own: bool,
    ) -> Result<Caller, Refused> {
        let from = self.caller_address(hop, headers, admits_own)?;
        let caller = self
            .inventory
            .whois(from)
            .await
            .map_err(Refused::CannotAsk)?
            .ok_or(Refused::NotAPeer(from))?;

        if !caller.tags.is_empty() {
            return Err(Refused::Tagged(caller.tags));
        }
        let owner = self.inventory.owner().await.map_err(Refused::CannotAsk)?;
        if caller.user != owner {
            return Err(Refused::NotYours(caller.node));
        }
        Ok(caller)
    }
}

/// `?code=`, read by hand as `?force=true` is. The script checks its shape.
fn code_in(uri: &Uri) -> Option<String> {
    uri.query()?
        .split('&')
        .find_map(|pair| pair.strip_prefix("code="))
        .map(str::to_owned)
}

/// `None` for an absent header; one address, or refuse (ADR-0017 §3).
fn forwarded(headers: &HeaderMap) -> Result<Option<IpAddr>, Refused> {
    let mut forwarded = headers.get_all(FORWARDED_FOR).iter();
    let Some(only) = forwarded.next() else {
        return Ok(None);
    };
    if forwarded.next().is_some() {
        return Err(Refused::Forwarded(
            "`tailscale serve` forwarded more than one address, and it writes exactly one",
        ));
    }
    only.to_str()
        .ok()
        .and_then(|address| address.trim().parse().ok())
        .map(Some)
        .ok_or(Refused::Forwarded(
            "`tailscale serve` forwarded something that is not one address, and it writes exactly one",
        ))
}

/// The uid of the proxy account `name`. Unset, empty or unknown trusts nobody,
/// so a bad name fails closed.
pub fn proxy_account(name: Option<&str>) -> Option<u32> {
    let Some(name) = name.filter(|name| !name.is_empty()) else {
        tracing::info!("no proxy account is set, so only uid 0 is a proxy on the socket");
        return None;
    };
    let Ok(Some(user)) = User::from_name(name) else {
        tracing::warn!("no account {name}, so no proxy account is trusted");
        return None;
    };
    let uid = user.uid.as_raw();
    tracing::info!("trusting {name} (uid {uid}) as a proxy on the socket");
    Some(uid)
}

/// Any lookup error refuses: the account is then [`Hop::Unknown`].
fn account(uid: u32) -> Hop {
    let Ok(Some(user)) = User::from_uid(Uid::from_raw(uid)) else {
        return Hop::Unknown;
    };
    match Group::from_name(GROUP) {
        Ok(group) => classify(user.name, uid, user.gid, group.as_ref()),
        Err(_) => Hop::Unknown,
    }
}

/// Membership is the primary gid or the group's member list.
fn classify(name: String, uid: u32, gid: Gid, group: Option<&Group>) -> Hop {
    if group.is_some_and(|group| group.gid == gid || group.mem.contains(&name)) {
        Hop::Owner
    } else {
        Hop::Other(name, uid)
    }
}

/// Generic in `S` so it merges into a router whose own state is something
/// else: `with_state` decides the *resulting* state type, and a concrete
/// `Router<()>` here would pin the whole tree to `()`.
///
/// The re-check is a second sub-router because it is the one authorised route
/// that also reads this daemon's own memory, and a handler takes one state.
pub fn router<I, S>(authoriser: Authoriser<I>, fleet: Fleet) -> Router<S>
where
    I: Inventory + Clone + Send + Sync + 'static,
    S: Clone + Send + Sync + 'static,
{
    let acts: Router<S> = Router::new()
        .route("/workspaces", post(make::<I>))
        .route("/workspaces/{name}", patch(change::<I>).delete(erase::<I>))
        .route("/workspaces/{name}/tokens", post(spent::<I>))
        .route("/workspaces/{name}/logs", post(said::<I>))
        .route("/workspaces/{name}/mentions", post(mentions::<I>))
        .route("/workspaces/{name}/commands", post(commands::<I>))
        // The `GET` is here rather than in `api.rs` on purpose (ADR-0020): it
        // serves a file's bytes, which is the one thing the read model does not
        // publish, and it asks the same question the `POST` answers.
        .route(
            "/workspaces/{name}/repair",
            get(unusable::<I>).post(mend::<I>),
        )
        .route(
            "/machines/{machine}/sessions/{session}",
            axum::routing::delete(end::<I>),
        )
        .route("/machines/{machine}/probe", post(ask::<I>))
        .route("/machines/{machine}/dirs", post(walk::<I>))
        .route(
            "/workspaces/{name}/threads/{thread}/terminal",
            post(thread_terminal::<I>),
        )
        .with_state(authoriser.clone());

    // `{name}` rather than `{machine}`, which the routes above prefer: the `GET`
    // on this path spells it `{name}`, and two spellings of one route are a
    // matchit conflict rather than two routes (measured — it panics at startup).
    // `/relay` is here since Y-343 because its test send is an event (ADR-0025).
    let remembered: Router<S> = Router::new()
        .route("/machines/{name}/readiness", post(recheck::<I>))
        // Here to wake the agent sweep once the verb is done (Y-639).
        .route("/workspaces/{name}/up", post(open::<I>))
        .route("/workspaces/{name}/down", post(stop::<I>))
        .route("/workspaces/{name}/resume", post(again::<I>))
        .route("/here", get(here::<I>))
        .route("/viewing", post(viewing::<I>))
        .route("/relay", post(relay::<I>))
        .route("/github/login", post(login::<I>))
        .route("/github", axum::routing::delete(logout::<I>))
        .route(
            "/github/client-id",
            post(set_client_id::<I>).delete(clear_client_id::<I>),
        )
        .route("/join", post(join_as::<I>))
        .route("/join/forget-host-key", post(forget_host_key::<I>))
        .route("/update", post(renew::<I>))
        .route("/update/channel", put(rechannel::<I>))
        // Here for the store, which keeps where each clone came from (Y-782).
        .route("/machines/{machine}/clone", post(fetch::<I>))
        .route("/threads", get(threads_found::<I>))
        // Here for the grant: a thread's PR and its issue are read with it.
        .route(
            "/workspaces/{name}/threads",
            post(threads::<I>).get(thread_states::<I>),
        )
        .route("/workspaces/{name}/threads/new", post(thread_new::<I>))
        // A machine's threads, home threads among them (ADR-0046 decision 1.7).
        .route("/machines/{machine}/threads", get(machine_threads::<I>))
        .route("/machines/{machine}/threads/new", post(home_new::<I>))
        .route(
            "/machines/{machine}/threads/{thread}",
            axum::routing::delete(home_removing::<I>),
        )
        // Opening a PR reads refs and writes GitHub, so a running turn does not refuse it.
        .route(
            "/workspaces/{name}/threads/{thread}/pr",
            post(opening_pr::<I>),
        )
        // A merge writes GitHub alone, so a running turn does not refuse it either.
        .route(
            "/workspaces/{name}/threads/{thread}/merge",
            post(merging_pr::<I>),
        )
        // ADR-0019: the read awaits ssh and GitHub and nothing polls it, so it is a POST.
        .route(
            "/workspaces/{name}/threads/{thread}/pending",
            post(pending_pr::<I>),
        )
        .route(
            "/workspaces/{name}/threads/{thread}",
            axum::routing::delete(removing::<I>),
        )
        // Here for the chat registry: a running turn or revert refuses them.
        .route(
            "/workspaces/{name}/threads/{thread}/message",
            post(drafting::<I>),
        )
        .route(
            "/workspaces/{name}/threads/{thread}/commit",
            post(committing::<I>),
        )
        .route(
            "/workspaces/{name}/threads/{thread}/push",
            post(pushing::<I>),
        )
        .with_state(Remembered {
            authoriser: authoriser.clone(),
            fleet: fleet.clone(),
        });

    let tasks = crate::tasks::router(authoriser.clone(), fleet.closing.clone());
    let placement = crate::placement::router(authoriser.clone(), fleet.clone());
    let push = crate::push::router(authoriser.clone(), fleet.push.clone());

    let installs: Router<S> = Router::new()
        .route("/machines/{machine}/install", post(put_basics::<I>))
        .with_state(Installer {
            authoriser,
            fleet,
            running: Running::default(),
        });

    acts.merge(remembered)
        .merge(installs)
        .merge(tasks)
        .merge(placement)
        .merge(push)
}

/// `GET /join`, the script a person pipes into `sh` on a new machine (Y-387).
/// Apart from [`router`] because it is not under `/api`.
pub fn script<I, S>(authoriser: Authoriser<I>, fleet: Fleet) -> Router<S>
where
    I: Inventory + Clone + Send + Sync + 'static,
    S: Clone + Send + Sync + 'static,
{
    Router::new()
        .route("/join", get(serve_script::<I>))
        .with_state(Remembered { authoriser, fleet })
}

/// The state these two need: who the caller is, and what this daemon holds in
/// memory — the re-check reads it, the beacon writes to it, and a handler takes
/// one state.
#[derive(Clone)]
struct Remembered<I> {
    authoriser: Authoriser<I>,
    fleet: Fleet,
}

/// Every route that acts calls this, and only the two join routes call
/// [`joining`] in its place. It passes the owner alone; an agent token and a
/// read-only session get 403 here, and the routes an agent may use call
/// [`identify`].
pub(crate) async fn allowed<I: Inventory>(
    authoriser: &Authoriser<I>,
    peer: &Peer,
    headers: &HeaderMap,
) -> Result<Caller, Refused> {
    match identify(authoriser, peer, headers).await? {
        Who::Owner(caller, _) => Ok(caller),
        Who::Reader(_) => Err(Refused::ReadOnly),
        Who::Agent { .. } => Err(Refused::AgentScope),
        Who::Delegate { .. } => Err(Refused::DelegateScope),
    }
}

/// [`allowed`] for a `GET` that changes nothing, which also passes the
/// owner's read-only session. [`forget_host_key`] skips the gate and then
/// calls [`allowed`], so a route that acts must never call this.
pub(crate) async fn reading<I: Inventory>(
    authoriser: &Authoriser<I>,
    peer: &Peer,
    headers: &HeaderMap,
) -> Result<Caller, Refused> {
    match identify(authoriser, peer, headers).await? {
        Who::Owner(caller, _) | Who::Reader(caller) => Ok(caller),
        Who::Agent { .. } => Err(Refused::AgentScope),
        Who::Delegate { .. } => Err(Refused::DelegateScope),
    }
}

/// The owner or an agent, for the routes ADR-0044 decision 12 opens to one.
pub(crate) async fn identify<I: Inventory>(
    authoriser: &Authoriser<I>,
    peer: &Peer,
    headers: &HeaderMap,
) -> Result<Who, Refused> {
    let hop = authoriser.hop(peer).await;
    authoriser.decide(&hop, headers).await
}

/// ADR-0016's predicate alone, with no cookie: another account on the socket
/// may join itself (ADR-0042 §3). `GET /join` names no `user`, and `POST
/// /api/join` must name that account. It is then this machine, as the
/// owner's account is. A join from another machine also needs a code, which
/// [`join_as`] checks (ADR-0044 decision 13).
pub(crate) async fn joining<I: Inventory>(
    authoriser: &Authoriser<I>,
    peer: &Peer,
    headers: &HeaderMap,
    user: Option<&str>,
) -> Result<Caller, Refused> {
    let hop = admit(authoriser.hop(peer).await, user);
    authoriser.judge(&hop, headers, false).await
}

/// ADR-0016's predicate alone, with no cookie, for the four ceremony routes
/// (ADR-0044 decision 8, amended 2026-11-12). The `serve` hop from this
/// machine's own address passes: the owner on the hub signs in through it
/// before any cookie exists.
pub(crate) async fn owner_node<I: Inventory>(
    authoriser: &Authoriser<I>,
    peer: &Peer,
    headers: &HeaderMap,
) -> Result<Caller, Refused> {
    let hop = authoriser.hop(peer).await;
    authoriser.judge(&hop, headers, true).await
}

/// The address a guest calls from, by ADR-0042's rules and with no cookie.
/// [`crate::guest`] asks who holds it (ADR-0048 decision 2).
pub(crate) async fn calling_from<I: Inventory>(
    authoriser: &Authoriser<I>,
    peer: &Peer,
    headers: &HeaderMap,
) -> Result<IpAddr, Refused> {
    let hop = authoriser.hop(peer).await;
    authoriser.caller_address(&hop, headers, false)
}

/// [`allowed`] for a WebSocket upgrade, with the receiver that turns `true`
/// when the caller's session is revoked (ADR-0044 decision 9).
pub(crate) async fn allowed_socket<I: Inventory>(
    authoriser: &Authoriser<I>,
    peer: &Peer,
    headers: &HeaderMap,
) -> Result<(Caller, Option<tokio::sync::watch::Receiver<bool>>), Refused> {
    match identify(authoriser, peer, headers).await? {
        Who::Owner(caller, session) => {
            let revoked = session.map(|session| authoriser.passkeys.ended(&session.id));
            Ok((caller, revoked))
        }
        Who::Reader(_) => Err(Refused::ReadOnly),
        Who::Agent { .. } => Err(Refused::AgentScope),
        Who::Delegate { .. } => Err(Refused::DelegateScope),
    }
}

/// [`allowed_socket`] for the owner terminal, which is an admin shell: a live
/// session cookie and nothing else (ADR-0046 §2.6). The socket's own account
/// presents none, so it is refused as a caller with no cookie is.
pub(crate) async fn signed_in_socket<I: Inventory>(
    authoriser: &Authoriser<I>,
    peer: &Peer,
    headers: &HeaderMap,
) -> Result<(Caller, tokio::sync::watch::Receiver<bool>), Refused> {
    match identify(authoriser, peer, headers).await? {
        Who::Owner(caller, Some(session)) => Ok((caller, authoriser.passkeys.ended(&session.id))),
        Who::Owner(_, None) => Err(Refused::SignIn),
        Who::Reader(_) => Err(Refused::ReadOnly),
        Who::Agent { .. } => Err(Refused::AgentScope),
        Who::Delegate { .. } => Err(Refused::DelegateScope),
    }
}

/// Runs a socket's bridge until its session is revoked. Dropping the bridge
/// drops the socket, which closes it.
pub(crate) async fn until_revoked(
    revoked: Option<tokio::sync::watch::Receiver<bool>>,
    bridge: impl std::future::Future<Output = ()>,
) {
    let Some(mut revoked) = revoked else {
        return bridge.await;
    };
    tokio::select! {
        () = bridge => {}
        _ = revoked.wait_for(|ended| *ended) => tracing::info!("closed a revoked session's socket"),
    }
}

/// What the `/api` gate needs: who the caller is, and the model that names the
/// dashboard's origin.
#[derive(Clone)]
pub(crate) struct Gate<I> {
    pub(crate) authoriser: Authoriser<I>,
    pub(crate) fleet: Fleet,
}

/// ADR-0044 decision 8: every `/api` route checks its caller here, the reads
/// in `api.rs` among them, before its own handler runs. A write, and every
/// WebSocket upgrade, also needs the dashboard's `Origin` when it names one
/// (decision 5), an agent token reaches only [`agent_may`]'s routes, and a
/// read-only session only [`reader_may`]'s. A path under `/guest/` asks for a
/// lease in place of the owner (ADR-0048 decisions 3 and 5).
pub(crate) async fn gate<I: Inventory + Clone + Send + Sync + 'static>(
    State(gate): State<Gate<I>>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let peer = request
        .extensions()
        .get::<ConnectInfo<Peer>>()
        .map(|info| info.0);
    let (method, path) = (request.method().clone(), request.uri().path().to_owned());
    // Cloned, because the request's body is not `Sync` and the check awaits.
    let headers = request.headers().clone();
    match passes(&gate, &method, &path, &headers, peer).await {
        Ok(()) => next.run(request).await,
        Err(refused) => refused.into_response(),
    }
}

async fn passes<I: Inventory>(
    gate: &Gate<I>,
    method: &axum::http::Method,
    path: &str,
    headers: &HeaderMap,
    peer: Option<Peer>,
) -> Result<(), Refused> {
    let skips =
        unchecked(method, path) || (join_code(headers).is_some() && readiness(method, path));
    let guest = path.strip_prefix("/guest/");
    // These leave before `identify`, which is where a read-only cookie is
    // refused. `GET /about` stays open to it: the dashboard loads it.
    if (skips || guest.is_some() || ceremony(method, path))
        && *method != axum::http::Method::GET
        && passkey::token_in(headers)
            .and_then(|token| gate.authoriser.passkeys.session(token))
            .is_some_and(|session| session.read_only)
    {
        return Err(Refused::ReadOnly);
    }
    if skips {
        return Ok(());
    }
    let peer = peer.ok_or(Refused::Account(None))?;
    if ceremony(method, path) {
        return owner_node(&gate.authoriser, &peer, headers).await.map(drop);
    }
    let writes = !matches!(*method, axum::http::Method::GET | axum::http::Method::HEAD)
        || headers.contains_key(axum::http::header::UPGRADE);
    if let Some(route) = guest {
        if writes {
            own_origin(gate, headers).await?;
        }
        // The open presents a code and no lease. Its handler checks the code.
        if route == "join" && *method == axum::http::Method::POST {
            return Ok(());
        }
        return crate::guest::admitted(&gate.authoriser, &gate.fleet, &peer, headers)
            .await
            .map(drop);
    }
    let who = identify(&gate.authoriser, &peer, headers).await?;
    if matches!(who, Who::Reader(_)) && (writes || !reader_may(path)) {
        return Err(Refused::ReadOnly);
    }
    if writes {
        own_origin(gate, headers).await?;
    }
    match who {
        Who::Agent { .. } if !agent_may(method, path) => Err(Refused::AgentScope),
        // Denied by default: a new route is closed to a delegate until
        // `delegate_may` names it. No upgrade is on that list.
        Who::Delegate { delegation, .. }
            if !delegate_may(method, path) || headers.contains_key(axum::http::header::UPGRADE) =>
        {
            gate.fleet.delegations.refuse(
                &delegation.account,
                &format!("{method} {path}"),
                StatusCode::FORBIDDEN,
                "outside the delegated routes",
            );
            Err(Refused::DelegateScope)
        }
        Who::Owner(..) | Who::Reader(_) | Who::Agent { .. } | Who::Delegate { .. } => Ok(()),
    }
}

/// ADR-0044 decision 5: a write that names an `Origin` names the dashboard's.
async fn own_origin<I>(gate: &Gate<I>, headers: &HeaderMap) -> Result<(), Refused> {
    let Some(origin) = headers.get(axum::http::header::ORIGIN) else {
        return Ok(());
    };
    let origin = origin.to_str().unwrap_or("an unreadable origin");
    if Some(origin)
        != dashboard_origin(&gate.authoriser, &gate.fleet)
            .await
            .as_deref()
    {
        return Err(Refused::Origin(origin.to_owned()));
    }
    Ok(())
}

/// The paths a read-only session may `GET`: all but MCP, the passkey and
/// session routes, and the Web Push key, which its first `GET` makes and
/// writes. `/sessions` itself is the tmux sessions, a read.
fn reader_may(path: &str) -> bool {
    let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    !matches!(
        parts.as_slice(),
        ["mcp" | "passkey", ..] | ["sessions", _, ..] | ["push", "key"]
    )
}

/// `YANTRA_ORIGIN` when it is set, and otherwise `https://<MagicDNS>:8443`
/// from the last tailnet look.
pub(crate) async fn dashboard_origin<I>(
    authoriser: &Authoriser<I>,
    fleet: &Fleet,
) -> Option<String> {
    if let Some(origin) = &authoriser.origin {
        return Some(origin.to_string());
    }
    let model = fleet.model.read().await;
    let machines = model.machines.as_deref()?.value().as_ref().ok()?;
    crate::api::https_of(machines, &fleet.facts.listening_on)
}

/// The routes under `/api` that check their caller themselves, or need none:
/// About (decision 8), and the join and its last step, which need a code or
/// the socket (decision 13).
fn unchecked(method: &axum::http::Method, path: &str) -> bool {
    use axum::http::Method;
    match *method {
        Method::GET => path == "/about",
        Method::POST => matches!(path, "/join" | "/join/forget-host-key"),
        _ => false,
    }
}

/// The four halves of the two ceremonies (ADR-0044 decisions 1, 2). A browser
/// with no cookie must reach them, so the gate asks [`owner_node`] and no more.
fn ceremony(method: &axum::http::Method, path: &str) -> bool {
    *method == axum::http::Method::POST
        && matches!(
            path,
            "/passkey/register/start"
                | "/passkey/register/finish"
                | "/passkey/login/start"
                | "/passkey/login/finish"
        )
}

/// The join script's code on its login test, which [`recheck`] checks.
const JOIN_CODE: &str = "x-yantra-join-code";

fn join_code(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(JOIN_CODE)?
        .to_str()
        .ok()
        .filter(|code| !code.is_empty())
}

fn readiness(method: &axum::http::Method, path: &str) -> bool {
    let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    *method == axum::http::Method::POST && matches!(parts.as_slice(), ["machines", _, "readiness"])
}

/// ADR-0044 decision 12: the room and task tools, and nothing else. The task
/// and room handlers check the workspace.
fn agent_may(method: &axum::http::Method, path: &str) -> bool {
    let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    match parts.as_slice() {
        ["mcp"] | ["tasks"] | ["tasks", _] | ["tasks", _, _] => true,
        ["rooms", _, "messages"] => method == axum::http::Method::POST,
        _ => false,
    }
}

/// ADR-0049 decisions 7, 9 and 11: the delegated routes, and nothing else.
/// Each handler there checks the delegation, the workspace and the thread.
pub(crate) fn delegate_may(method: &axum::http::Method, path: &str) -> bool {
    use axum::http::Method;
    let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    match parts.as_slice() {
        ["delegated"] | ["delegated", "threads", _] | ["delegated", "threads", _, "wait"] => {
            method == Method::GET
        }
        ["delegated", "threads"] => method == Method::GET || method == Method::POST,
        ["delegated", "threads", _, "prompt" | "stop"] => method == Method::POST,
        _ => false,
    }
}

fn admit(hop: Hop, user: Option<&str>) -> Hop {
    match hop {
        Hop::Other(name, _) if user.is_none_or(|user| user == name) => Hop::Owner,
        hop => hop,
    }
}

/// `GET /api/here`: the tailnet machine the request came from, so the page can
/// say "you are using iphone". The caller is checked like every route
/// (ADR-0038 decision 6) and the machine is found by that caller's node id,
/// never by address (I-5, I-52); the name comes from the last tailnet look, and a look
/// that has not run or has failed is a 503, never a `null` (R-23).
#[derive(Debug, serde::Serialize)]
pub(crate) struct Here {
    machine: Option<String>,
}

async fn here<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Remembered<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
) -> Result<Json<Here>, Refused> {
    let caller = reading(&state.authoriser, &from, &headers).await?;
    let looked = state.fleet.model.read().await.machines.clone();
    let machines = match looked.as_deref().map(|reading| reading.value()) {
        None => {
            return Err(Refused::Unlooked(
                "the tailnet has not been looked at yet".to_owned(),
            ));
        }
        Some(Err(error)) => return Err(Refused::Unlooked(chain(error))),
        Some(Ok(machines)) => machines,
    };
    let machine = machines
        .iter()
        .find(|machine| machine.id == caller.node)
        .map(|machine| machine.name.clone());
    Ok(Json(Here { machine }))
}

/// `up` and `resume` open a session nobody is yet sitting at, and the readiness
/// sweep asks on nobody's behalf at all, so there is no client terminal to name
/// — the browser names its own when it attaches ([`crate::terminal`]).
/// `terminfo::FALLBACK` is the entry chosen precisely for far sides that may
/// know nothing better (I-36), and `Chosen` reports what was used.
pub(crate) fn term() -> &'static str {
    terminfo::FALLBACK
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Start {
    /// Absent is a plain shell, which is `yantra up` with no `--agent`.
    #[serde(default)]
    agent: Option<Agent>,
}

/// Spelled out rather than a bool for the same reason `AgentArg` is in the CLI:
/// a second agent becomes a variant, not a second field.
#[derive(Debug, Clone, Copy, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum Agent {
    Claude,
}

impl From<Agent> for up::Agent {
    fn from(agent: Agent) -> Self {
        match agent {
            Agent::Claude => Self::Claude,
        }
    }
}

/// The dashboard's half of `yantra new`. `startup` is a command and not a place
/// for values: the schema has no secrets field at all (ADR-0007), so §B4 is kept
/// by there being nowhere to put one rather than by a check here.
#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Create {
    name: String,
    machine: String,
    repo: PathBuf,
    #[serde(default)]
    startup: Option<String>,
}

async fn make<I: Inventory + Clone + Send + Sync + 'static>(
    State(authoriser): State<Authoriser<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
    Json(create): Json<Create>,
) -> Result<(StatusCode, Json<Made>), Refused> {
    let caller = allowed(&authoriser, &from, &headers).await?;
    tracing::info!("new {} for {}", create.name, caller.node);

    let workspace = workspace::create(
        &create.name,
        &create.machine,
        &create.repo,
        create.startup.as_deref(),
    )
    .map_err(|error| Refused::Verb {
        status: from_create(&error),
        said: chain(&error),
    })?;

    Ok((StatusCode::CREATED, Json(Made::from(workspace))))
}

/// Distinct from [`from_workspace`] because the errors that matter here are the
/// ones `load` cannot raise: a name already taken is a **409**, since the caller
/// asked for something reasonable that the world already answers.
fn from_create(error: &workspace::Error) -> StatusCode {
    match error {
        workspace::Error::Exists { .. } => StatusCode::CONFLICT,
        workspace::Error::InvalidName { .. }
        | workspace::Error::Reserved { .. }
        | workspace::Error::Empty { .. } => StatusCode::BAD_REQUEST,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

/// The bytes of a workspace file that will not load, and the reason it will not
/// — what `/w/{name}/repair` draws (D3 §7.5).
///
/// **A file that loads is a 409**, which is [ADR-0020]'s first bound answered on
/// the read as well as the write: a caller may not be shown a file it may not
/// send back. That makes opening this the whole question *is this broken*.
///
/// **Authorised like a write, though it reads** ([ADR-0016]). A file's raw bytes
/// are the one thing `GET /api/workspaces` does not publish, and the page that
/// asks for them already needs the gate for the `POST` beside it.
///
/// [ADR-0016]: ../../../docs/adr/0016-the-dashboard-writes-and-tailscale-identity-authorises-it.md
/// [ADR-0020]: ../../../docs/adr/0020-a-raw-write-only-from-broken-to-valid.md
async fn unusable<I: Inventory + Clone + Send + Sync + 'static>(
    State(authoriser): State<Authoriser<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
    Path(name): Path<String>,
) -> Result<Json<Broken>, Refused> {
    allowed(&authoriser, &from, &headers).await?;

    let broken = workspace::broken(&name).map_err(|error| Refused::Verb {
        status: from_repair(&error),
        said: chain(&error),
    })?;

    Ok(Json(Broken {
        name: broken.name,
        path: broken.path.display().to_string(),
        text: broken.text,
        error: chain(&broken.error),
    }))
}

/// `yantra repair` on the wire, and the only route that writes a workspace file
/// this daemon did not compose ([ADR-0020]).
///
/// Two refusals and nothing else between the bytes and the disk: **409** for a
/// file that already loads, **400** for bytes that still will not, naming the
/// next error. Together they mean this can move a file from broken to valid and
/// nowhere else.
///
/// [ADR-0020]: ../../../docs/adr/0020-a-raw-write-only-from-broken-to-valid.md
async fn mend<I: Inventory + Clone + Send + Sync + 'static>(
    State(authoriser): State<Authoriser<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
    Path(name): Path<String>,
    Json(sent): Json<Repair>,
) -> Result<Json<Made>, Refused> {
    let caller = allowed(&authoriser, &from, &headers).await?;
    tracing::info!("repair {name} for {}", caller.node);

    let repaired = workspace::repair(&name, &sent.text).map_err(|error| Refused::Verb {
        status: from_repair(&error),
        said: chain(&error),
    })?;

    Ok(Json(Made::from(repaired)))
}

/// **Where this differs from [`from_workspace`], and why it is a separate
/// mapper**: there, `Malformed` and `Blank` are this daemon reading its own
/// files and so a 500. Here they are the bytes the caller sent, so the caller is
/// who can fix them.
fn from_repair(error: &workspace::Error) -> StatusCode {
    match error {
        // The request is reasonable and the world already answers: the file
        // works, and `PATCH /api/workspaces/{name}` is what changes one.
        workspace::Error::Loads { .. } => StatusCode::CONFLICT,
        workspace::Error::Malformed { .. } | workspace::Error::Blank { .. } => {
            StatusCode::BAD_REQUEST
        }
        error => from_workspace(error),
    }
}

/// The dashboard's half of `yantra edit`. Only the fields named are rewritten,
/// so absent and `null` may not mean the same thing: `"startup": null` is
/// `--no-startup`, and no `startup` key at all leaves the command alone.
#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    #[serde(default)]
    machine: Option<String>,
    #[serde(default)]
    repo: Option<PathBuf>,
    #[serde(default, deserialize_with = "sent")]
    startup: Option<Option<String>>,
}

/// Serde reads an absent key and a `null` value alike, which for a PATCH is how
/// a field nobody mentioned gets blanked. Wrapping what the key held keeps the
/// outer `Option` meaning *the caller named this field*.
fn sent<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Option<String>>, D::Error> {
    serde::Deserialize::deserialize(deserializer).map(Some)
}

impl Change {
    /// `yantra edit` needs at least one field (clap's own group), for the reason
    /// that binds here too: a request that asks for nothing would answer as one
    /// that did something.
    fn names_a_field(&self) -> bool {
        self.machine.is_some() || self.repo.is_some() || self.startup.is_some()
    }
}

impl From<Change> for workspace::Changes {
    fn from(change: Change) -> Self {
        Self {
            machine: change.machine,
            repo: change.repo,
            startup: change.startup,
        }
    }
}

async fn change<I: Inventory + Clone + Send + Sync + 'static>(
    State(authoriser): State<Authoriser<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
    Path(name): Path<String>,
    Json(change): Json<Change>,
) -> Result<Json<Made>, Refused> {
    let caller = allowed(&authoriser, &from, &headers).await?;
    if !change.names_a_field() {
        return Err(Refused::Verb {
            status: StatusCode::BAD_REQUEST,
            said: "an edit that names no field has nothing to do".to_owned(),
        });
    }
    tracing::info!("edit {name} for {}", caller.node);

    let edited = edit::edit(&name, &change.into())
        .await
        .map_err(|error| Refused::Verb {
            status: from_edit(&error),
            said: chain(&error),
        })?;

    Ok(Json(Made::from(edited.workspace)))
}

/// The refusal Y-126 is about has to reach the client as something it can act
/// on. A session still open on the machine being left is **409**: the request is
/// reasonable and the world already answers, and `yantra down` is what changes
/// that. A machine that could not be asked is **503** for [`Refused::CannotAsk`]'s
/// reason — nothing was decided, so blaming the request names the wrong thing.
fn from_edit(error: &edit::Error) -> StatusCode {
    match error {
        edit::Error::SessionOpen { .. } => StatusCode::CONFLICT,
        edit::Error::CannotTell { .. } => StatusCode::SERVICE_UNAVAILABLE,
        edit::Error::Workspace(workspace::Error::Empty { .. }) => StatusCode::BAD_REQUEST,
        edit::Error::Workspace(error) => from_workspace(error),
        edit::Error::NoStateDir => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

async fn open<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Remembered<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
    Path(name): Path<String>,
    body: Option<Json<Start>>,
) -> Result<Json<Opened>, Refused> {
    let caller = allowed(&state.authoriser, &from, &headers).await?;
    let agent = body
        .and_then(|Json(start)| start.agent)
        .map(up::Agent::from);
    tracing::info!("up {name} for {}", caller.node);

    let report = up::up(&name, term(), agent)
        .await
        .map_err(|error| Refused::Verb {
            status: from_up(&error),
            said: chain(&error),
        })?;
    state.fleet.look_at_agents.notify_one();

    Ok(Json(Opened {
        machine: report.workspace.machine,
        session: match &report.opened {
            tmux::Opened::Created(_) => Session::Created,
            tmux::Opened::Attached(_) => Session::Attached,
        },
        // I-30 and §B4: `up` twice attaches, so "nothing launched" is the
        // idempotent success and not a failure to report.
        launched: report.launched.is_some(),
        term: chosen(&report.term),
    }))
}

async fn stop<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Remembered<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
    Path(name): Path<String>,
) -> Result<Json<Stopped>, Refused> {
    let caller = allowed(&state.authoriser, &from, &headers).await?;
    tracing::info!("down {name} for {}", caller.node);

    let report = down::down(&name).await.map_err(|error| Refused::Verb {
        status: from_down(&error),
        said: chain(&error),
    })?;
    state.fleet.look_at_agents.notify_one();

    Ok(Json(Stopped {
        machine: report.workspace.machine,
        stopped: report.stopped,
        // Y-099: a session opened as a shell never had an ending, and saying it
        // was "killed" says something untrue about a shell.
        ending: report.ending.map(|verdict| format!("{verdict:?}")),
    }))
}

/// Asks a machine whether a directory is there and what git origin it holds,
/// so a form can offer a choice instead of a blank field.
///
/// **A read reached over a `POST`, and that is [ADR-0019]** rather than a
/// mislabelled verb: the answer depends on a path nobody has typed yet, so no
/// snapshot can hold it, and a `GET` awaiting ssh is the bug the rule above
/// exists to prevent. It qualifies because a person typed it and nothing polls
/// it — both halves, which is the test the ADR sets for the next candidate.
///
/// [ADR-0019]: ../../../docs/adr/0019-a-probe-that-asks-a-machine-is-a-post.md
async fn ask<I: Inventory + Clone + Send + Sync + 'static>(
    State(authoriser): State<Authoriser<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
    Path(machine): Path<String>,
    Json(asked): Json<Asked>,
) -> Result<Json<Found>, Refused> {
    let caller = allowed(&authoriser, &from, &headers).await?;
    tracing::info!("probe {machine} for {}", caller.node);

    let found = probe::probe(&machine, &asked.path)
        .await
        .map_err(|error| Refused::Verb {
            status: match error {
                probe::Error::Ssh(_) => StatusCode::SERVICE_UNAVAILABLE,
                probe::Error::NoStateDir => StatusCode::INTERNAL_SERVER_ERROR,
            },
            said: chain(&error),
        })?;

    Ok(Json(Found {
        machine: found.machine,
        path: found.path,
        exists: found.exists,
        // Absent for three different reasons, which `exists` separates. The
        // route does not flatten them into one.
        origin: found.origin,
    }))
}

/// Asks a machine what one directory holds, so a form can walk to a path
/// instead of trusting one that was typed — `yantra ls dirs <machine> [path]`
/// on the wire.
///
/// **The sixth thing in this crate that holds ssh, and the fourth read on
/// [`ask`]'s licence** ([ADR-0019]): a person is walking a directory and
/// nothing polls it. It is **one level** and stays that way — D4 §2 measured a
/// whole-home `find` at 8.5 s against this listing's 0.23 s, and eight seconds
/// inside a handler would be a different decision from a probe's.
///
/// **A body is optional and so is its `path`**, because the machine's own
/// `$HOME` is the only directory this daemon can name without asking, and
/// composing one here would be the placement decision ADR-0009 declined.
///
/// **`make` beside `path` is `yantra ls dirs --make`** (Y-344): one directory
/// under `path`, and then the listing a picker was already drawing. A field
/// rather than a sibling route because the answer is this route's answer and
/// the picker has one call to make either way.
///
/// [ADR-0019]: ../../../docs/adr/0019-a-probe-that-asks-a-machine-is-a-post.md
async fn walk<I: Inventory + Clone + Send + Sync + 'static>(
    State(authoriser): State<Authoriser<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
    Path(machine): Path<String>,
    body: Option<Json<Walked>>,
) -> Result<Json<Listing>, Refused> {
    let caller = allowed(&authoriser, &from, &headers).await?;
    let Walked { path, make } = body.map(|Json(walked)| walked).unwrap_or_default();

    let listing = match make {
        Some(name) => {
            tracing::info!("mkdir on {machine} for {}", caller.node);
            dirs::make(&machine, path.as_deref(), &name).await
        }
        None => {
            tracing::info!("dirs {machine} for {}", caller.node);
            dirs::list(&machine, path.as_deref()).await
        }
    }
    .map_err(|error| Refused::Verb {
        status: from_dirs(&error),
        said: chain(&error),
    })?;

    Ok(Json(Listing::from(listing)))
}

/// **A path that is not there is a 409**, which is `up::Error::NoRepo`'s own
/// reading: the machine answered clearly, and a `mkdir` on that machine is what
/// changes the answer. An empty directory is none of this — it is a `200` with
/// no entries, and the two are different answers (R-23). A directory the
/// machine would not make is the same 409; a name it was never asked about,
/// because it is not one segment, is the caller's `400`.
fn from_dirs(error: &dirs::Error) -> StatusCode {
    match error {
        dirs::Error::Ssh(_) => StatusCode::SERVICE_UNAVAILABLE,
        dirs::Error::NotADirectory { .. } | dirs::Error::NotMade { .. } => StatusCode::CONFLICT,
        dirs::Error::InvalidName { .. } => StatusCode::BAD_REQUEST,
        // An answer this build cannot parse is this build's problem, and so is
        // having nowhere to keep a control socket.
        dirs::Error::Unreadable { .. } | dirs::Error::NoStateDir => {
            StatusCode::INTERNAL_SERVER_ERROR
        }
    }
}

/// `yantra clone <url> --machine <m> --into <path>` on the wire (Y-344).
///
/// **It answers before the clone has done anything but start**, which is the
/// whole design: `git clone` runs inside a tmux session on the machine, the
/// `202` names the session, progress is that session's terminal socket
/// ([ADR-0022]) and completion is [`ask`]. Nothing here awaits the clone, and
/// a handler that did would hold a request for as long as a repository takes.
///
/// **A task the daemon owns follows a github.com clone after the answer**
/// (Y-782), and [`record_clone`] says why. It holds ssh for one pane read
/// every three seconds until git ends, and for [`CLONE_BUDGET`] at most.
///
/// **No token goes with it** ([ADR-0023] §4): the machine's own git credential
/// fetches, and a URL carrying one is a `400` before any machine is asked.
///
/// [ADR-0022]: ../../../docs/adr/0022-a-socket-may-address-a-session-rather-than-a-workspace.md
/// [ADR-0023]: ../../../docs/adr/0023-the-github-grant-lives-beside-the-relay.md
async fn fetch<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Remembered<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
    Path(machine): Path<String>,
    Json(asked): Json<Fetch>,
) -> Result<(StatusCode, Json<Cloning>), Refused> {
    let caller = allowed(&state.authoriser, &from, &headers).await?;
    let plan = clone::plan(&asked.url, &asked.path).map_err(|error| Refused::Verb {
        status: from_clone(&error),
        said: chain(&error),
    })?;
    tracing::info!("clone into {machine}:{} for {}", plan.path, caller.node);

    let cloning = clone::clone(&machine, &plan)
        .await
        .map_err(|error| Refused::Verb {
            status: from_clone(&error),
            said: chain(&error),
        })?;
    let answer = Cloning {
        machine: cloning.machine.clone(),
        session: cloning.session.clone(),
    };
    if let (Some(store), Some(repo)) = (state.fleet.store.clone(), to_record(&plan, &cloning)) {
        tokio::spawn(async move {
            let landed = clone::landed(&cloning);
            record_clone(&store, &cloning.machine, &plan.path, &repo, landed).await;
        });
    }

    Ok((StatusCode::ACCEPTED, Json(answer)))
}

/// How long the daemon follows one clone.
const CLONE_BUDGET: std::time::Duration = std::time::Duration::from_secs(60 * 60);

/// The github.com repository a clone record would name, for a clone this call
/// started. A session that was already there can be another URL with the same
/// last segment, so it gets no record.
fn to_record(plan: &clone::Plan, cloning: &clone::Cloning) -> Option<String> {
    let (owner, repo) = github::repo_of(&plan.url)?;
    cloning
        .opened
        .was_created()
        .then(|| format!("{owner}/{repo}"))
}

/// Keeps which github.com repository Yantra cloned into the path (ADR-0045,
/// 2026-11-23 note), for the threads made there later. It writes only after
/// `landed` says `git clone` exited 0. A clone that git refused leaves the
/// folder as it was, and a record of it would bind every later thread to a
/// repository the folder does not hold (Y-782).
///
/// No record is the safe answer: those threads take the folder's `origin`
/// ([`crate::bind`]). A daemon restart, a clone longer than [`CLONE_BUDGET`]
/// and a failed write all end there. An older record of the path stays.
async fn record_clone(
    store: &Store,
    machine: &str,
    path: &str,
    repo: &str,
    landed: impl Future<Output = Result<bool, clone::Error>>,
) {
    let said = match tokio::time::timeout(CLONE_BUDGET, landed).await {
        Ok(Ok(true)) => {
            let kept = store.put_clone(machine, path, repo).await;
            kept.err().map(|error| chain(&error))
        }
        // git refused it and said why in the pane, or the session is gone.
        Ok(Ok(false)) => return,
        Ok(Err(error)) => Some(chain(&error)),
        Err(_) => Some(format!(
            "it still ran after {} minutes",
            CLONE_BUDGET.as_secs() / 60
        )),
    };
    if let Some(said) = said {
        tracing::warn!("clone into {machine}:{path}: the store has no record of it: {said}");
    }
}

/// The two refusals are the caller's; a macOS machine with no tmux server is
/// the world's answer a person changes (`up`'s 409); ssh and tmux decided
/// nothing (R-23).
fn from_clone(error: &clone::Error) -> StatusCode {
    match error {
        clone::Error::InvalidUrl { .. } | clone::Error::InvalidPath { .. } => {
            StatusCode::BAD_REQUEST
        }
        clone::Error::NoLoginServer { .. } => StatusCode::CONFLICT,
        clone::Error::Ssh(_) | clone::Error::Tmux(_) => StatusCode::SERVICE_UNAVAILABLE,
        clone::Error::NoStateDir => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

/// The machines an install is running on now, lowercased: ssh reads a name
/// without regard to case, so `pi` and `PI` are one machine.
type Running = Arc<std::sync::Mutex<std::collections::BTreeSet<String>>>;

/// A machine's place in [`Running`], given back when this drops — on every
/// path out of the task that holds it, a panic included.
struct Claim {
    running: Running,
    key: String,
}

impl Claim {
    fn take(running: &Running, machine: &str) -> Option<Self> {
        let key = machine.to_lowercase();
        let mut held = running
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        held.insert(key.clone()).then(|| Self {
            running: running.clone(),
            key,
        })
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        self.running
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.key);
    }
}

#[derive(Clone)]
struct Installer<I> {
    authoriser: Authoriser<I>,
    fleet: Fleet,
    running: Running,
}

/// Yantra stops waiting after this. Dropping the future kills only the local
/// `ssh`; the far side's installer can go on (I-27), so the event says so.
const INSTALL_BUDGET: std::time::Duration = std::time::Duration::from_secs(15 * 60);

/// `yantra install <machine>` on the wire ([ADR-0028] §4). **202, and nothing
/// here awaits the install**, which can take minutes: a task the daemon owns
/// runs it, puts the result in the ring (ADR-0025) and then runs the readiness
/// sweep. **One install per machine at a time**, so a second `POST` while one
/// runs is a **409**. `?mic=true` adds the microphone ([ADR-0031] §1); a `POST`
/// with no query installs the basics alone.
///
/// [ADR-0031]: ../../../docs/adr/0031-the-microphone-reaches-a-machine-as-a-virtual-source.md
///
/// [ADR-0028]: ../../../docs/adr/0028-yantra-installs-the-bare-minimum-on-a-machine.md
async fn put_basics<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Installer<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
    Path(machine): Path<String>,
    uri: Uri,
) -> Result<StatusCode, Refused> {
    let caller = allowed(&state.authoriser, &from, &headers).await?;
    // The name is a request value, and it reaches `ssh`'s argv (ADR-0009).
    install::check_machine(&machine).map_err(|error| Refused::Verb {
        status: StatusCode::BAD_REQUEST,
        said: error.to_string(),
    })?;
    let Some(claim) = Claim::take(&state.running, &machine) else {
        return Err(Refused::Verb {
            status: StatusCode::CONFLICT,
            said: format!("an install is already running on {machine}"),
        });
    };
    let mic = asked(&uri, "mic");
    tracing::info!("install on {machine} (mic: {mic}) for {}", caller.node);
    tokio::spawn(install_in_background(state.fleet, claim, machine, mic));
    Ok(StatusCode::ACCEPTED)
}

/// [ADR-0030]: the commands the latest install on each machine left for a
/// person, keyed as [`Running`] is. The one-off terminal runs these by index
/// and nothing else. Memory only, so a restart forgets them.
///
/// [ADR-0030]: ../../../docs/adr/0030-a-one-off-terminal-runs-only-a-command-an-install-left.md
/// Each list sits beside the `at` of the event that carried it, so a socket
/// that names an older install is refused rather than run under its name.
pub type Left = Arc<std::sync::Mutex<std::collections::BTreeMap<String, (u64, Vec<String>)>>>;

/// The next result on a machine replaces its list, and one that left nothing
/// empties it.
fn remember_left(left: &Left, machine: &str, at: u64, commands: &[String]) {
    left.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(machine.to_lowercase(), (at, commands.to_vec()));
}

/// Why no command came back for a step.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Missed {
    /// Nothing is remembered at that place: a restart, or an index past the end.
    Nothing,
    /// A newer install on that machine replaced the list the caller read.
    Newer,
}

/// The command at `index` in what the install whose event is `at` left on
/// `machine`, while that install is still the latest one there.
pub(crate) fn left_command(
    left: &Left,
    machine: &str,
    index: usize,
    at: u64,
) -> Result<String, Missed> {
    let held = left
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some((latest, commands)) = held.get(&machine.to_lowercase()) else {
        return Err(Missed::Nothing);
    };
    if *latest != at {
        return Err(Missed::Newer);
    }
    commands.get(index).cloned().ok_or(Missed::Nothing)
}

async fn install_in_background(fleet: Fleet, claim: Claim, machine: String, mic: bool) {
    let event = match tokio::time::timeout(INSTALL_BUDGET, install::install(&machine, mic)).await {
        Ok(Ok(report)) => Event::install(&report),
        Ok(Err(error)) => Event::install_failed(
            &machine,
            &format!("{}: {}", from_install(&error), chain(&error)),
        ),
        Err(_) => Event::install_waited(&machine, INSTALL_BUDGET.as_secs() / 60),
    };
    // Before the event, so a page that reads it can open any step it names.
    remember_left(&fleet.left, &machine, event.at, &event.commands);
    events::remember(&fleet.events, event).await;
    drop(claim);
    crate::refresh::look_at_readiness(&fleet.model).await;
}

/// No wildcard, per Y-135: ssh, tmux and a lookup decided nothing about the
/// machine (R-23), and a missing state directory is this daemon's own fault.
fn from_install(error: &install::Error) -> &'static str {
    match error {
        install::Error::Ssh(_) | install::Error::Tmux(_) | install::Error::Agent(_) => {
            "the machine could not be asked, so what it has is not known"
        }
        install::Error::NoStateDir => "this daemon has no directory for ssh control sockets",
        // `put_basics` refuses it with a 400 first; this arm keeps the map whole.
        install::Error::InvalidMachine { .. } => "the name is not one Yantra passes to ssh",
    }
}

/// `yantra doctor <machine>`, asked now rather than read off the sweep.
///
/// **A read reached over a `POST`, for [`ask`]'s reason** ([ADR-0019]): the
/// `GET` beside it serves a reading up to 30 s old, and someone who has just
/// installed `tmux` by hand needs to know it took before the next sweep. A
/// person taps it and nothing polls it, which is both halves of the ADR's test.
///
/// **It costs an ssh round trip, and an asleep machine costs all ten seconds of
/// `ConnectTimeout` before it answers.** What it answers then is fourteen
/// *unknown* checks and never a 500: [`doctor::machine`] cannot fail, because a
/// machine that could not be asked is not a machine that failed (R-23). A name
/// nothing answers to reads the same way, and deliberately — ADR-0009 leaves
/// this daemon no register of ssh destinations to refuse one against, which is
/// why [`ask`] takes any machine too.
///
/// [ADR-0019]: ../../../docs/adr/0019-a-probe-that-asks-a-machine-is-a-post.md
async fn recheck<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Remembered<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
    Path(name): Path<String>,
) -> Result<Json<Answer<Checked>>, Refused> {
    // The join script tests the login of the machine its code joined, and no other.
    let caller = match join_code(&headers) {
        Some(code) => {
            let caller = joining(&state.authoriser, &from, &headers, None).await?;
            if !state.authoriser.passkeys.joined(code, &caller.node)
                || caller_machine(&state.authoriser, &caller).await? != name
            {
                return Err(Refused::JoinCode);
            }
            caller
        }
        None => allowed(&state.authoriser, &from, &headers).await?,
    };
    tracing::info!("doctor {name} for {}", caller.node);

    let report = doctor::machine(&name, term()).await;
    let snapshot = {
        let mut model = state.fleet.model.write().await;
        model.keep(report.clone());
        model.clone()
    };
    let beats = state.fleet.beats.read().await;
    Ok(Json(Answer::Ok {
        // Asked on this request, so there is no staleness to report — and the
        // envelope is the sweep's so the browser needs no second type.
        age_seconds: 0,
        retrying: None,
        data: Checked {
            report: crate::api::answered(&report, &snapshot, &beats),
            age_seconds: 0,
        },
    }))
}

/// `/settings`' whole surface, and `yantra relay` on the wire.
///
/// **The token is written to disk in plain text**, which §B4 forbids for a
/// workspace and [ADR-0021] permits for this one file. The read path is
/// untouched: `yantrad` still takes both values out of its environment, and
/// `systemd` is what puts them there at the next start — so what this route
/// changes is the *next* daemon and never the running one.
///
/// **It sends after it writes**, and reports both. A relay written down and
/// never reached is the failure a headless box has no other way to show, so the
/// test message is the answer rather than a second button — and a send that
/// fails does not un-write the file, which is what the 502 has to say.
///
/// Nothing is logged but the caller: the topic is a password on a public relay,
/// and the token is one everywhere.
///
/// [ADR-0021]: ../../../docs/adr/0021-the-relay-is-written-to-an-environment-file.md
#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Publish {
    url: String,
    /// Absent is an open topic, which is one of the two states ntfy has.
    #[serde(default)]
    token: Option<String>,
}

/// [`notify::NotWritten`] named exhaustively, so a variant added there will
/// not compile here until it is given one: `relay` and `set_client_id`
/// share it rather than each carrying a wildcard that would quietly send a
/// new fault — a failed pre-read of `daemon.env`, say — to the wrong side of
/// the 400/500 line (Y-393's review).
fn status_of(error: &notify::NotWritten) -> StatusCode {
    match error {
        notify::NotWritten::NotAUrl
        | notify::NotWritten::Unholdable { .. }
        | notify::NotWritten::InvalidClientId => StatusCode::BAD_REQUEST,
        notify::NotWritten::Read { .. } | notify::NotWritten::Write { .. } => {
            StatusCode::INTERNAL_SERVER_ERROR
        }
    }
}

async fn relay<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Remembered<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
    Json(publish): Json<Publish>,
) -> Result<StatusCode, Refused> {
    let caller = allowed(&state.authoriser, &from, &headers).await?;
    tracing::info!("relay written for {}", caller.node);

    let file = std::path::Path::new(notify::RELAY_FILE);
    {
        // Held for the whole read-modify-write: three routes in this daemon
        // reach this file, and `notify::rewrite`'s own `flock` only keeps a
        // contending writer from clobbering another — it does not stop a
        // tokio worker blocking on the syscall while it waits (Y-393's
        // review).
        let _write = state.fleet.env.lock().await;
        notify::write_relay(file, &publish.url, publish.token.as_deref()).map_err(|error| {
            Refused::Verb {
                status: status_of(&error),
                said: chain(&error),
            }
        })?;
    }

    let relay = notify::Relay::new(publish.url, publish.token);
    // ADR-0025 §2: remembered before the send, so a 502 is still an event.
    events::remember(&state.fleet.events, Event::relay_test()).await;
    notify::post(&relay, notify::test_message())
        .await
        .map_err(|error| Refused::Verb {
            status: StatusCode::BAD_GATEWAY,
            said: format!(
                "the relay is written down in {}, and the test message did not arrive: {}",
                notify::RELAY_FILE,
                chain(&error)
            ),
        })?;

    Ok(StatusCode::NO_CONTENT)
}

/// Step 1 of the device flow, as the page draws it: the code to type and where
/// to type it. **`device_code` is not in it** — with the client id it is
/// enough to collect the token, so it stays in the task that polls.
#[derive(Debug, serde::Serialize)]
struct Device {
    user_code: String,
    verification_uri: String,
    expires_in: u64,
    interval: u64,
}

impl Device {
    fn of(device: &github::Device) -> Self {
        Self {
            user_code: device.user_code.clone(),
            verification_uri: device.verification_uri.clone(),
            expires_in: device.expires_in,
            interval: device.interval,
        }
    }
}

/// `yantra github login` on the wire ([ADR-0023] §5). It answers as soon as
/// GitHub has issued a code, and the rest of the flow — the poll, the write,
/// the grant going live — runs in a task the daemon owns, because the person
/// is now on their phone at github.com and nothing here should wait on them.
/// `GET /api/github` says when it is done.
///
/// **One flow at a time**: a second `POST` while a code is waiting is a
/// **409**, since two would race for one file. A daemon with no client id is
/// a **500** naming the variable — that is this deployment's own fault — and
/// a GitHub that refused or could not be reached is a **502**.
///
/// [ADR-0023]: ../../../docs/adr/0023-the-github-grant-lives-beside-the-relay.md
async fn login<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Remembered<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
) -> Result<Json<Device>, Refused> {
    let caller = allowed(&state.authoriser, &from, &headers).await?;
    let client_id = github::client_id().ok_or_else(|| Refused::Verb {
        status: StatusCode::INTERNAL_SERVER_ERROR,
        said: github::Error::NoClientId.to_string(),
    })?;
    let grant = &state.fleet.github;
    if !grant.begin().await {
        return Err(Refused::Verb {
            status: StatusCode::CONFLICT,
            said: "a sign-in is already waiting for its code to be entered at github.com"
                .to_owned(),
        });
    }
    let device = match github::Github::default().begin(&client_id).await {
        Ok(device) => device,
        Err(error) => {
            grant.clear().await;
            return Err(Refused::Verb {
                status: match error {
                    github::Error::Rejected { .. } => StatusCode::INTERNAL_SERVER_ERROR,
                    _ => StatusCode::BAD_GATEWAY,
                },
                said: chain(&error),
            });
        }
    };
    tracing::info!("github sign-in begun for {}", caller.node);
    tokio::spawn(crate::github::sign_in(
        grant.clone(),
        client_id,
        device.clone(),
        state.fleet.env.clone(),
    ));
    Ok(Json(Device::of(&device)))
}

/// `yantra github logout` on the wire: the line leaves the file, then the
/// grant leaves memory. In that order, so a file that could not be written
/// answers **500** naming it while the daemon still holds what the file does
/// — the two never disagree in the direction that brings a revoked grant back
/// at the next start.
async fn logout<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Remembered<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
) -> Result<StatusCode, Refused> {
    let caller = allowed(&state.authoriser, &from, &headers).await?;
    {
        let _write = state.fleet.env.lock().await;
        notify::write_github(std::path::Path::new(notify::RELAY_FILE), None).map_err(|error| {
            Refused::Verb {
                status: StatusCode::INTERNAL_SERVER_ERROR,
                said: chain(&error),
            }
        })?;
    }
    state.fleet.github.clear().await;
    tracing::info!("github grant removed by {}", caller.node);
    Ok(StatusCode::NO_CONTENT)
}

/// `yantra github client-id <id>` on the wire (Y-393): a self-hoster's own
/// OAuth App instead of the one this build carries. Same file, same writer
/// ADR-0021 built — the id is not a secret (ADR-0023), so it goes down beside
/// the two that are.
///
/// **This takes effect at `yantrad`'s next start**, exactly like the relay:
/// [`github::client_id`] rereads the process environment, and nothing here
/// holds a value live in between.
#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ClientId {
    id: String,
}

async fn set_client_id<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Remembered<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
    Json(sent): Json<ClientId>,
) -> Result<StatusCode, Refused> {
    let caller = allowed(&state.authoriser, &from, &headers).await?;
    let file = std::path::Path::new(notify::RELAY_FILE);
    {
        let _write = state.fleet.env.lock().await;
        notify::write_client_id(file, Some(&sent.id)).map_err(|error| Refused::Verb {
            status: status_of(&error),
            said: chain(&error),
        })?;
    }
    tracing::info!("github client id written for {}", caller.node);
    Ok(StatusCode::NO_CONTENT)
}

/// `yantra github client-id --clear`: the line leaves the file. Absence is
/// the state asked for (I-30), so this succeeds whether or not one was there.
async fn clear_client_id<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Remembered<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
) -> Result<StatusCode, Refused> {
    let caller = allowed(&state.authoriser, &from, &headers).await?;
    let file = std::path::Path::new(notify::RELAY_FILE);
    {
        let _write = state.fleet.env.lock().await;
        notify::write_client_id(file, None).map_err(|error| Refused::Verb {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            said: chain(&error),
        })?;
    }
    tracing::info!("github client id cleared by {}", caller.node);
    Ok(StatusCode::NO_CONTENT)
}

/// `yantra update` on the wire ([ADR-0027] §3). The daemon only asks: it
/// creates the trigger `yantra-update.path` watches and answers **202**, and
/// the root unit installs the release and restarts this process. It fetches
/// nothing (§2). A box with no updater is a **409** naming `install.sh`.
///
/// [ADR-0027]: ../../../docs/adr/0027-the-appliance-pulls-its-own-update.md
async fn renew<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Remembered<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
) -> Result<StatusCode, Refused> {
    let caller = allowed(&state.authoriser, &from, &headers).await?;
    let facts = &state.fleet.facts;
    update::request(&facts.trigger, &facts.updater).map_err(|error| Refused::Verb {
        status: from_update(&error),
        said: chain(&error),
    })?;
    tracing::info!("update asked for by {}", caller.node);
    Ok(StatusCode::ACCEPTED)
}

#[derive(serde::Deserialize)]
struct Rechannel {
    channel: update::Channel,
}

/// Settings' channel switch (Y-662). The daemon writes one word to the file
/// the root unit reads, and names no version, then wakes the release look.
/// It answers once the look holds the new channel's release, because the page
/// reads About again on this answer (Y-735). A box whose updater has not yet
/// made the file is a **409**.
async fn rechannel<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Remembered<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
    Json(asked): Json<Rechannel>,
) -> Result<StatusCode, Refused> {
    let caller = allowed(&state.authoriser, &from, &headers).await?;
    let fleet = &state.fleet;
    let path = fleet.facts.channel.clone();
    let written = tokio::task::spawn_blocking(move || update::set_channel(&path, asked.channel))
        .await
        .map_err(|_| Refused::Verb {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            said: "the channel write did not finish".to_owned(),
        })?;
    written.map_err(|error| Refused::Verb {
        status: from_update(&error),
        said: chain(&error),
    })?;
    tracing::info!("update channel set to {} by {}", asked.channel, caller.node);
    fleet.look_at_release.notify_one();
    let looked = async {
        while fleet
            .model
            .read()
            .await
            .release
            .as_ref()
            .is_none_or(|(on, _)| *on != asked.channel)
        {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    };
    // A look that has not answered by then leaves About saying `never`, not
    // the old channel's release.
    if tokio::time::timeout(RELEASE_LOOK, looked).await.is_err() {
        tracing::warn!(
            "the release look did not read the {} channel in time",
            asked.channel
        );
    }
    Ok(StatusCode::NO_CONTENT)
}

/// A look already in flight on the old channel and the new channel's own look
/// can each take GitHub's 15 s, so a slow pair leaves Published at `never`
/// until About's next poll. It never shows the old channel's release.
const RELEASE_LOOK: std::time::Duration = std::time::Duration::from_secs(20);

fn from_update(error: &update::Error) -> StatusCode {
    match error {
        update::Error::NotInstalled { .. }
        | update::Error::ChannelMissing { .. }
        | update::Error::ChannelUnwritable { .. } => StatusCode::CONFLICT,
        update::Error::NoPrivilege { .. }
        | update::Error::Failed { .. }
        | update::Error::Io(_)
        | update::Error::Unreadable { .. }
        | update::Error::UnknownStep { .. }
        | update::Error::ArchivePath { .. }
        | update::Error::NotAChannel { .. } => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

/// The dashboard saying it is on screen (D3 §13), so the notifier stops pushing
/// what the page is already showing. A subscribed browser names its push
/// endpoint, and Web Push then skips that device alone (ADR-0047 decision 6).
/// A beacon with no body quiets the relay only.
///
/// **It is a write and it is authorised like one**: silencing someone's phone
/// is an act, and `whois` costs one subprocess per beacon — the page beacons
/// once every `BEACON_MS` and only while the tab is visible, which is the same
/// order as the sweep this daemon already runs.
///
/// **The state is a few timestamps in memory** and a restart forgets them,
/// which is what Y-044 means here. It is not the exception ADR-0021 carved:
/// nothing about a viewer needs to survive anything. The endpoint is a
/// capability, so it is never logged.
async fn viewing<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Remembered<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
    named: Option<Json<crate::push::Named>>,
) -> Result<StatusCode, Refused> {
    allowed(&state.authoriser, &from, &headers).await?;
    let endpoint = named.map(|Json(named)| named.endpoint);
    state.fleet.viewers.write().await.beacon(endpoint);
    Ok(StatusCode::NO_CONTENT)
}

/// `yantra join-script` on the wire ([ADR-0029]). **A `GET` that may write**,
/// once: the owner ruled that the daemon makes its key on the first join, and
/// the script is where the key is first needed. Authorised like a write for
/// that reason, though what it serves is a public key and an address.
///
/// [ADR-0029]: ../../../docs/adr/0029-a-machine-joins-itself.md
async fn serve_script<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Remembered<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
    uri: Uri,
) -> Result<Response, Refused> {
    let caller = joining(&state.authoriser, &from, &headers, None).await?;
    let code = (!on_this_machine(&state.authoriser, &from))
        .then(|| code_in(&uri))
        .flatten();
    let dir = state.fleet.facts.ssh_dir.clone();
    let one_at_a_time = state.fleet.joins.lock().await;
    // `ssh-keygen` is a subprocess, so off the worker (I-13).
    let prepared = tokio::task::spawn_blocking(move || identity::prepare_in(&dir, &[]))
        .await
        .map_err(|_| Refused::Verb {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            said: "making the ssh key did not finish".to_owned(),
        })?
        .map_err(|error| Refused::Verb {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            said: chain(&error),
        })?;
    drop(one_at_a_time);
    let bound: Vec<IpAddr> = state
        .fleet
        .facts
        .listening_on
        .iter()
        .map(SocketAddr::ip)
        .collect();
    let script = join::daemon_address(&bound)
        .and_then(|daemon| {
            // ADR-0042: a script fetched on the socket reports on it too, but
            // a proxy's caller is another machine with no socket.
            let socket =
                on_this_machine(&state.authoriser, &from).then_some(&*state.authoriser.socket);
            join::script(daemon, &prepared.public_key, socket, code.as_deref())
        })
        .map_err(|error| Refused::Verb {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            said: chain(&error),
        })?;
    if prepared.generated {
        tracing::info!("made {} for the first join", prepared.key.display());
    }
    tracing::info!("join script served to {}", caller.node);
    // Plain text, so a person who opens the URL in a browser reads it first.
    Ok((
        [(
            axum::http::header::CONTENT_TYPE,
            "text/plain; charset=utf-8",
        )],
        script,
    )
        .into_response())
}

/// What the join command reports: the account it ran as, and nothing else.
/// **There is no `machine` field** and `deny_unknown_fields` makes one a
/// refusal — the machine is the caller, named by the tailnet (ADR-0016 §2).
#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Join {
    user: String,
    /// The code `GET /join?code=` put in the script (ADR-0044 decision 13).
    #[serde(default)]
    code: Option<String>,
}

/// Whether `peer` is an account on this machine's socket other than a proxy,
/// so it joins with no code (ADR-0044 decision 13).
fn on_this_machine<I: Inventory>(authoriser: &Authoriser<I>, peer: &Peer) -> bool {
    matches!(peer, Peer::Unix(Some(_))) && !authoriser.is_proxy(peer)
}

/// `yantra ssh-identity --machine <m> --user <u>` on the wire, with the
/// machine taken from the caller's address rather than typed (ADR-0029). A
/// machine can therefore only join itself.
async fn join_as<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Remembered<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
    Json(join): Json<Join>,
) -> Result<Json<Joined>, Refused> {
    let caller = joining(&state.authoriser, &from, &headers, Some(&join.user)).await?;
    if !identity::usable_user(&join.user) {
        return Err(Refused::Verb {
            status: StatusCode::BAD_REQUEST,
            said: identity::Error::UnusableUser { user: join.user }.to_string(),
        });
    }
    if !on_this_machine(&state.authoriser, &from)
        && !join
            .code
            .as_deref()
            .is_some_and(|code| state.authoriser.passkeys.take_join(code, &caller.node))
    {
        return Err(Refused::JoinCode);
    }
    let machine = caller_machine(&state.authoriser, &caller).await?;

    let dir = state.fleet.facts.ssh_dir.clone();
    let (named, user) = (machine.clone(), join.user.clone());
    let one_at_a_time = state.fleet.joins.lock().await;
    let joined = tokio::task::spawn_blocking(move || identity::join_in(&dir, &named, &user))
        .await
        .map_err(|_| Refused::Verb {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            said: "writing the ssh config did not finish".to_owned(),
        })?
        .map_err(|error| Refused::Verb {
            status: from_identity(&error),
            said: chain(&error),
        })?;
    drop(one_at_a_time);
    tracing::info!("{machine} joined as {} for {}", joined.user, caller.node);

    events::remember(
        &state.fleet.events,
        Event::joined(
            &joined.machine,
            &joined.user,
            joined.kept,
            joined.logs_in_as.as_deref(),
        ),
    )
    .await;
    // The re-check runs after the answer: the script is still on the person's
    // screen, and ssh back into that machine can take `ConnectTimeout`.
    tokio::spawn(check_joined(
        state.fleet.model.clone(),
        state.fleet.events.clone(),
        machine,
    ));

    Ok(Json(Joined {
        machine: joined.machine,
        user: joined.user,
        kept: joined.kept,
        logs_in_as: joined.logs_in_as,
    }))
}

/// The tailnet's name for the caller, so a machine acts only on itself.
/// I-5 and I-52: `whois` spells the stable id `StableID`, which is what
/// `status` calls `ID`, so the two join on it and never on an address.
async fn caller_machine<I: Inventory>(
    authoriser: &Authoriser<I>,
    caller: &Caller,
) -> Result<String, Refused> {
    authoriser
        .inventory
        .machines()
        .await
        .map_err(Refused::CannotAsk)?
        .into_iter()
        .find(|machine| machine.id == caller.node)
        .map(|machine| machine.name)
        .ok_or_else(|| Refused::Verb {
            status: StatusCode::SERVICE_UNAVAILABLE,
            said: format!(
                "tailscale knows the caller as {} but does not list it, so there is no machine name to act on",
                caller.node
            ),
        })
}

/// What `forget_host_key` answers: the caller's name, and whether a line was there.
#[derive(Debug, serde::Serialize)]
struct Forgotten {
    machine: String,
    removed: bool,
}

/// `yantra forget-host-key <machine>` on the wire, with the machine taken from
/// the caller as [`join_as`] takes it (Y-621). Tailscale SSH has a host key of
/// its own, so the join's switch to sshd changes the key this daemon recorded.
/// The owner, or the machine a join code joined a moment ago, which is the
/// join script's last step (ADR-0044 decision 13).
async fn forget_host_key<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Remembered<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Result<Json<Forgotten>, Refused> {
    // An empty body is the owner's own call, which carries no code.
    let code = serde_json::from_slice::<Joining>(&body)
        .ok()
        .and_then(|joined| joined.code)
        .filter(|code| !code.is_empty());
    let caller = match code {
        Some(code) => {
            let caller = joining(&state.authoriser, &from, &headers, None).await?;
            if !state.authoriser.passkeys.joined(&code, &caller.node) {
                return Err(Refused::JoinCode);
            }
            caller
        }
        None => allowed(&state.authoriser, &from, &headers).await?,
    };
    let machine = caller_machine(&state.authoriser, &caller).await?;
    let target = ssh::Machine {
        host: machine.clone(),
        user: None,
        port: None,
        identity: None,
        state_dir: state.fleet.facts.ssh_state.clone(),
    };
    let one_at_a_time = state.fleet.joins.lock().await;
    let removed = target
        .forget_host_key()
        .await
        .map_err(|error| Refused::Verb {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            said: chain(&error),
        })?;
    drop(one_at_a_time);
    tracing::info!("forgot {machine}'s host key for {}: {removed}", caller.node);
    Ok(Json(Forgotten { machine, removed }))
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Joining {
    code: Option<String>,
}

/// `doctor` on the machine that just joined. Only a *refused* reach is an
/// event: an unknown one decided nothing (R-23), and a reached one is what the
/// `joined` event already implied.
async fn check_joined(model: Model, events: events::Events, machine: String) {
    let report = doctor::machine(&machine, term()).await;
    if let Some(check) = report
        .checks
        .iter()
        .find(|check| check.check == "reachable" && check.state == doctor::State::Absent)
    {
        events::remember(&events, Event::not_reached(&machine, &check.detail)).await;
    }
    model.write().await.keep(report);
}

/// No wildcard, per Y-135. A tailnet name that cannot be one `Host` pattern is
/// a **409**: the person renames the machine in Tailscale, and nothing here can.
fn from_identity(error: &identity::Error) -> StatusCode {
    match error {
        identity::Error::UnusableUser { .. } => StatusCode::BAD_REQUEST,
        identity::Error::UnusableMachine { .. } => StatusCode::CONFLICT,
        identity::Error::Workspaces(_)
        | identity::Error::NoHome
        | identity::Error::Write { .. }
        | identity::Error::Read { .. }
        | identity::Error::Spawn(_)
        | identity::Error::Keygen(_) => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

/// What the join command reads back (owner, 2026-09-12: *"dashboard should
/// say it"*). `kept` is a config that already named the machine and was left as
/// it was. `logs_in_as` is what `ssh -G` resolves, which can differ from `user`
/// — a kept block, or an owner's `Host *` above the new one — and `null` is a
/// config ssh could not read.
#[derive(Debug, serde::Serialize)]
struct Joined {
    machine: String,
    user: String,
    kept: bool,
    logs_in_as: Option<String>,
}

/// What the agent in this workspace has spent — `yantra tokens <workspace>` on
/// the wire.
///
/// **On request only, and a `POST` for [`recheck`]'s reason** ([ADR-0019]). It
/// opens a transcript over ssh and reads a file that grows all session, which
/// makes it the dearest read this crate has. Nothing may sweep it and nothing
/// may poll it: a `$` on a row the fleet page refreshes every few seconds would
/// put that read back into the loop, which is why D3 §11.4 keeps money on a tab
/// somebody opens.
///
/// **Numbers, never records.** [`tokens::spent`] sums on the far machine and
/// ships back counts, so no conversation crosses the wire (Y-181), and [`Spend`]
/// has nowhere to put one.
///
/// **A window is an instant the browser sends** (Y-354): the daemon and the far
/// machine never guess whose midnight *today* starts at.
///
/// [ADR-0019]: ../../../docs/adr/0019-a-probe-that-asks-a-machine-is-a-post.md
async fn spent<I: Inventory + Clone + Send + Sync + 'static>(
    State(authoriser): State<Authoriser<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
    Path(name): Path<String>,
    body: Option<Json<Since>>,
) -> Result<Json<Spend>, Refused> {
    let caller = allowed(&authoriser, &from, &headers).await?;
    let Json(Since { since }) = body.unwrap_or_default();
    tracing::info!("tokens {name} for {}", caller.node);

    let spend = tokens::tokens(&name, since)
        .await
        .map_err(|error| Refused::Verb {
            status: from_logs(&error),
            said: chain(&error),
        })?;

    Ok(Json(Spend::of(&spend)))
}

/// What the agent in this workspace has been saying — `yantra logs
/// <workspace>` on the wire, a window at a time.
///
/// **A `POST` for [`spent`]'s reason** ([ADR-0019]), and it opens the same file:
/// a transcript grows all session, so nothing may sweep this and nothing may
/// poll it. Landing on the transcript tab is the request (D5 §4.3).
///
/// **The two empty cases are 409 rather than 404** — a workspace whose agent
/// has written no turn is the world's answer and not a mistake, and its first
/// message changes it (I-49). [`from_logs`] is the mapper [`spent`] already
/// uses, because both routes read one file and fail in one set of ways.
///
/// [ADR-0019]: ../../../docs/adr/0019-a-probe-that-asks-a-machine-is-a-post.md
async fn said<I: Inventory + Clone + Send + Sync + 'static>(
    State(authoriser): State<Authoriser<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
    Path(name): Path<String>,
    body: Option<Json<Window>>,
) -> Result<Json<Transcript>, Refused> {
    let caller = allowed(&authoriser, &from, &headers).await?;
    let Json(window) = body.unwrap_or_default();
    tracing::info!("logs {name} for {}", caller.node);

    let read = logs::logs(&name, window.lines, window.before)
        .await
        .map_err(|error| Refused::Verb {
            status: from_logs(&error),
            said: chain(&error),
        })?;

    Ok(Json(Transcript::of(&read)))
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct MentionsAsked {
    harness: String,
    thread: Option<String>,
}

/// What the Chat composer offers after `@` and `$` (Y-562): the files of the
/// thread's worktree, or of the workspace's repository before a thread opens,
/// and the skills the harness loads.
///
/// **A `POST` for [`spent`]'s reason** ([ADR-0019]): one ssh round trip, a
/// person asks for it by typing a trigger, and nothing polls it.
///
/// [ADR-0019]: ../../../docs/adr/0019-a-probe-that-asks-a-machine-is-a-post.md
async fn mentions<I: Inventory + Clone + Send + Sync + 'static>(
    State(authoriser): State<Authoriser<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
    Path(name): Path<String>,
    Json(asked): Json<MentionsAsked>,
) -> Result<Json<Mentions>, Refused> {
    let caller = allowed(&authoriser, &from, &headers).await?;
    let harness = crate::chat::harness_named(&asked.harness).map_err(|said| Refused::Verb {
        status: StatusCode::BAD_REQUEST,
        said,
    })?;
    tracing::info!("mentions {name} for {}", caller.node);
    let found = mention::for_workspace(&name, asked.thread.as_deref(), harness)
        .await
        .map_err(|error| Refused::Verb {
            status: from_mention(&error),
            said: chain(&error),
        })?;
    Ok(Json(Mentions::of(found)))
}

/// No wildcard, per Y-135. A directory that is not a repository and a thread
/// git does not know are the world's state, so `409`.
fn from_mention(error: &mention::Error) -> StatusCode {
    match error {
        mention::Error::Ssh(_) => StatusCode::SERVICE_UNAVAILABLE,
        mention::Error::NotARepo { .. }
        | mention::Error::UnknownThread { .. }
        | mention::Error::Thread(thread::Error::NotARepo { .. }) => StatusCode::CONFLICT,
        mention::Error::Thread(thread) => crate::tasks::from_delegate(thread),
        mention::Error::Workspace(workspace) => from_workspace(workspace),
        mention::Error::Unreadable { .. } | mention::Error::NoStateDir => {
            StatusCode::INTERNAL_SERVER_ERROR
        }
    }
}

/// What the Chat composer offers after `/` (Y-563): Claude's slash commands in
/// the thread's worktree, or in the workspace's repository before a thread
/// opens. An ACP agent sends its own on the chat stream, so it is answered
/// with none here and no machine is asked.
///
/// **A `POST` for [`mentions`]'s reason** ([ADR-0019]).
///
/// [ADR-0019]: ../../../docs/adr/0019-a-probe-that-asks-a-machine-is-a-post.md
async fn commands<I: Inventory + Clone + Send + Sync + 'static>(
    State(authoriser): State<Authoriser<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
    Path(name): Path<String>,
    Json(asked): Json<MentionsAsked>,
) -> Result<Json<Commands>, Refused> {
    let caller = allowed(&authoriser, &from, &headers).await?;
    let harness = crate::chat::harness_named(&asked.harness).map_err(|said| Refused::Verb {
        status: StatusCode::BAD_REQUEST,
        said,
    })?;
    if harness.is_some() {
        return Ok(Json(Commands { commands: vec![] }));
    }
    tracing::info!("commands {name} for {}", caller.node);
    let commands = command::for_workspace(&name, asked.thread.as_deref())
        .await
        .map_err(|error| Refused::Verb {
            status: from_command(&error),
            said: chain(&error),
        })?;
    Ok(Json(Commands { commands }))
}

/// No wildcard, per Y-135. A machine with no claude is the world's state, as
/// a directory that is not a repository is, so `409`.
fn from_command(error: &command::Error) -> StatusCode {
    match error {
        command::Error::Ssh(_) => StatusCode::SERVICE_UNAVAILABLE,
        command::Error::NotARepo { .. }
        | command::Error::NoClaude { .. }
        | command::Error::UnknownThread { .. }
        | command::Error::Thread(thread::Error::NotARepo { .. }) => StatusCode::CONFLICT,
        command::Error::Thread(thread) => crate::tasks::from_delegate(thread),
        command::Error::Workspace(workspace) => from_workspace(workspace),
        command::Error::Unreadable { .. } | command::Error::NoStateDir => {
            StatusCode::INTERNAL_SERVER_ERROR
        }
    }
}

/// `yantra chat ls <workspace>` on the wire (Y-488): each thread's branch,
/// issue and PR.
///
/// **A `POST` for [`spent`]'s reason** ([ADR-0019]): it lists worktrees over
/// ssh and asks GitHub for each upstream's PR, a person asks for it, and
/// nothing polls it. A daemon with no grant still lists, and says each PR it
/// could not read is unknown.
///
/// [ADR-0019]: ../../../docs/adr/0019-a-probe-that-asks-a-machine-is-a-post.md
async fn threads<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Remembered<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
    Path(name): Path<String>,
) -> Result<Json<Vec<Thread>>, Refused> {
    let caller = allowed(&state.authoriser, &from, &headers).await?;
    tracing::info!("threads {name} for {}", caller.node);
    let token = state.fleet.github.token().await;
    let github = github::Github::default();
    let found = thread::threads(&name, token.as_ref().map(|token| (&github, token))).await;
    let doing: Doings = state.fleet.chats.doing(&name).into_iter().collect();
    let store = state.fleet.store.as_ref();
    let refused = |error: &thread::Failed| Refused::Verb {
        status: from_thread(error),
        said: chain(error),
    };
    match found {
        Ok(found) => {
            let machine = workspace::load(&name)
                .map_err(|error| refused(&thread::Failed::Workspace(error)))?
                .machine;
            Ok(Json(
                live_threads(store, &name, &machine, found, &doing).await,
            ))
        }
        Err(error) => {
            let Some(store) = store.filter(|_| error.is_unreachable()) else {
                return Err(refused(&error));
            };
            tracing::warn!("threads {name}: the machine is offline: {}", chain(&error));
            offline_threads(store, &name, &doing)
                .await
                .map(Json)
                .map_err(|failed| {
                    tracing::warn!("threads {name}: the store was not read: {}", chain(&failed));
                    refused(&error)
                })
        }
    }
}

type Doings = std::collections::HashMap<String, Doing>;

/// The machine's answer, kept in the store first: each thread the store lacks
/// is adopted from git config, each row takes the machine's status, branch and
/// worktree, and the rows it no longer has follow as gone (ADR-0045 decisions
/// 4, 6 and 7). A store that fails leaves the machine's answer alone.
async fn live_threads(
    store: Option<&Store>,
    name: &str,
    machine: &str,
    found: Vec<thread::Thread>,
    doing: &Doings,
) -> Vec<Thread> {
    let now = store::now();
    let rows: Vec<Row> = found
        .iter()
        .map(|thread| row_of(name, machine, thread, doing.get(&thread.id).copied(), now))
        .collect();
    let mut threads: Vec<Thread> = found
        .into_iter()
        .map(|thread| {
            let doing = doing.get(&thread.id).copied();
            Thread::of(thread, doing, Some(now))
        })
        .collect();
    let Some(store) = store else {
        return threads;
    };
    let kept = async {
        store.adopt(rows.clone()).await?;
        store.observe(name, machine, rows).await?;
        store.list(name).await
    };
    match kept.await {
        Ok(rows) => {
            for thread in &mut threads {
                let row = rows.iter().find(|row| row.id == thread.id);
                thread.opened_by = row.and_then(|row| row.opened_by.clone());
            }
            threads.extend(
                rows.into_iter()
                    .filter(|row| row.status == Status::Gone)
                    .map(|row| Thread::stored(row, None)),
            );
        }
        Err(error) => tracing::warn!("threads {name}: the store was not kept: {}", chain(&error)),
    }
    threads
}

/// Every row the store keeps for workspace `name`, for a machine that did not
/// answer (decision 7).
async fn offline_threads(
    store: &Store,
    name: &str,
    doing: &Doings,
) -> Result<Vec<Thread>, store::Error> {
    Ok(store
        .list(name)
        .await?
        .into_iter()
        .map(|row| {
            let doing = doing.get(&row.id).copied();
            Thread::stored(row, doing)
        })
        .collect())
}

/// A listed thread's row. A thread with no harness in git config is Claude's.
fn row_of(
    name: &str,
    machine: &str,
    thread: &thread::Thread,
    doing: Option<Doing>,
    now: i64,
) -> Row {
    let kept = thread.kept.clone();
    let (harness, session) = match kept.harness {
        Some(harness) => (harness, kept.session),
        None => ("claude".to_owned(), kept.claude_session),
    };
    Row {
        workspace: name.to_owned(),
        id: thread.id.clone(),
        machine: machine.to_owned(),
        branch: thread.branch.clone(),
        worktree: thread.worktree.clone(),
        harness: Some(harness),
        session,
        title: thread.title.clone(),
        status: match doing {
            Some(Doing::Working(_)) => Status::Running,
            Some(Doing::Idle) | None => Status::Idle,
        },
        created: now,
        active: now,
        seen: Some(now),
        repo: None,
        opened_by: None,
    }
}

/// What each thread the daemon holds is doing, read from memory (Y-649).
///
/// **A `GET`, unlike [`threads`]**: it asks no machine and no GitHub, so the
/// page may poll it ([ADR-0019]).
///
/// [ADR-0019]: ../../../docs/adr/0019-a-probe-that-asks-a-machine-is-a-post.md
async fn thread_states<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Remembered<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
    Path(name): Path<String>,
) -> Result<Json<Vec<ThreadState>>, Refused> {
    reading(&state.authoriser, &from, &headers).await?;
    let mut states: Vec<_> = state
        .fleet
        .chats
        .doing(&name)
        .into_iter()
        .map(|(id, doing)| ThreadState::of(id, doing))
        .collect();
    states.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(Json(states))
}

/// The threads whose title holds `?q=`, from the store alone (Y-689). It asks no
/// machine, so a thread of an offline machine is found, and it is a `GET`
/// ([ADR-0019]).
///
/// [ADR-0019]: ../../../docs/adr/0019-a-probe-that-asks-a-machine-is-a-post.md
async fn threads_found<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Remembered<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
    uri: Uri,
) -> Result<Json<Vec<ThreadFound>>, Refused> {
    reading(&state.authoriser, &from, &headers).await?;
    let store = state.fleet.store.as_ref().ok_or_else(|| Refused::Verb {
        status: StatusCode::SERVICE_UNAVAILABLE,
        said: "the daemon keeps no thread store".to_owned(),
    })?;
    let rows = store
        .search(&query_value(&uri, "q"))
        .await
        .map_err(|error| Refused::Verb {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            said: chain(&error),
        })?;
    Ok(Json(rows.into_iter().map(ThreadFound::of).collect()))
}

/// The decoded value of `<key>=` in the query, empty when it is absent. `Query`
/// is not enabled (see [`forced`]).
fn query_value(uri: &Uri, key: &str) -> String {
    let Some(raw) = uri
        .query()
        .into_iter()
        .flat_map(|q| q.split('&'))
        .find_map(|pair| pair.strip_prefix(key)?.strip_prefix('='))
    else {
        return String::new();
    };
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let hex = (bytes[at] == b'%')
            .then(|| bytes.get(at + 1..at + 3))
            .flatten()
            .and_then(|hex| std::str::from_utf8(hex).ok())
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        match (bytes[at], hex) {
            (_, Some(byte)) => {
                out.push(byte);
                at += 3;
            }
            (b'+', None) => {
                out.push(b' ');
                at += 1;
            }
            (byte, None) => {
                out.push(byte);
                at += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// One hit of [`threads_found`]. `status` is the store's word, and `seen` is the
/// last time the machine answered, in Unix milliseconds.
#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct ThreadFound {
    workspace: String,
    machine: String,
    id: String,
    title: Option<String>,
    status: &'static str,
    seen: Option<u64>,
}

impl ThreadFound {
    fn of(row: Row) -> Self {
        Self {
            workspace: row.workspace,
            machine: row.machine,
            id: row.id,
            title: row.title,
            status: row.status.name(),
            seen: row.seen.and_then(|at| u64::try_from(at).ok()),
        }
    }
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct FromIssue {
    issue: String,
}

/// `yantra chat new <workspace> --issue owner/repo#n` on the wire (Y-488). It
/// reads the issue with the grant, opens a worktree and answers the draft the
/// composer starts from. The issue's text is never logged (ADR-0034
/// decision 4).
async fn thread_new<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Remembered<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
    Path(name): Path<String>,
    Json(asked): Json<FromIssue>,
) -> Result<Json<ThreadOpened>, Refused> {
    let caller = allowed(&state.authoriser, &from, &headers).await?;
    let refuse = |error: thread::Failed| Refused::Verb {
        status: from_thread(&error),
        said: chain(&error),
    };
    let issue: github::IssueRef = asked
        .issue
        .parse()
        .map_err(|error| refuse(thread::Failed::Github(error)))?;
    let token = state
        .fleet
        .github
        .token()
        .await
        .ok_or_else(|| refuse(thread::Failed::Github(github::Error::NoGrant)))?;
    tracing::info!("thread new {name} for {}", caller.node);
    let opened = thread::start(&name, &issue, &github::Github::default(), &token)
        .await
        .map_err(refuse)?;
    if let Some(store) = &state.fleet.store {
        bind_new(store, &name, &opened).await;
    }
    Ok(Json(ThreadOpened::of(opened)))
}

/// [`crate::bind::created`] for the thread `opened` names. The thread is made
/// by now, so a workspace or a machine that cannot be read leaves it unbound.
pub(crate) async fn bind_new(store: &Store, name: &str, opened: &thread::Opened) {
    let reached = workspace::load(name).ok().and_then(|workspace| {
        let ssh = ssh::Ssh::new(ssh::machine_at(&workspace.machine)?).ok()?;
        Some((workspace, ssh))
    });
    match reached {
        Some((workspace, ssh)) => crate::bind::created(store, &workspace, &ssh, opened).await,
        None => tracing::warn!("thread new {name}: the thread is not bound to a repository"),
    }
}

/// The machine name reaches `ssh`'s argv, so it is checked first (I-63).
pub(crate) fn checked(machine: &str) -> Result<(), Refused> {
    install::check_machine(machine).map_err(|error| Refused::Verb {
        status: StatusCode::BAD_REQUEST,
        said: error.to_string(),
    })
}

pub(crate) fn no_store() -> Refused {
    Refused::Verb {
        status: StatusCode::SERVICE_UNAVAILABLE,
        said: "this daemon has no thread store".to_owned(),
    }
}

/// Every thread the store keeps for `machine`, the newest first (ADR-0046
/// decision 1.7). A workspace thread shows as the store last saw it; a home
/// thread is here while its row is.
///
/// **A `GET`**: it reads the store and memory and asks no machine ([ADR-0019]).
///
/// [ADR-0019]: ../../../docs/adr/0019-a-probe-that-asks-a-machine-is-a-post.md
async fn machine_threads<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Remembered<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
    Path(machine): Path<String>,
) -> Result<Json<Vec<MachineThread>>, Refused> {
    reading(&state.authoriser, &from, &headers).await?;
    checked(&machine)?;
    let store = state.fleet.store.as_ref().ok_or_else(no_store)?;
    let rows = store
        .list_machine(&machine)
        .await
        .map_err(|error| Refused::Verb {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            said: chain(&error),
        })?;
    Ok(Json(
        rows.into_iter()
            .map(|row| MachineThread::of(row, &state.fleet.chats))
            .collect(),
    ))
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct HomeAsked {
    prompt: String,
}

/// `yantra chat new --home <machine>` on the wire (ADR-0046 decision 1.1):
/// a home thread whose first turn runs with `prompt`. The prompt is never
/// logged (Q5).
async fn home_new<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Remembered<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
    Path(machine): Path<String>,
    Json(HomeAsked { prompt }): Json<HomeAsked>,
) -> Result<Json<HomeOpened>, Refused> {
    let caller = allowed(&state.authoriser, &from, &headers).await?;
    checked(&machine)?;
    if prompt.trim().is_empty() {
        return Err(Refused::Verb {
            status: StatusCode::BAD_REQUEST,
            said: "a home chat needs a prompt".to_owned(),
        });
    }
    tracing::info!("thread new home on {machine} for {}", caller.node);
    let thread = crate::chat::start_home(state.fleet.chats.clone(), &machine, prompt)
        .await
        .map_err(|said| Refused::Verb {
            status: StatusCode::SERVICE_UNAVAILABLE,
            said,
        })?;
    Ok(Json(HomeOpened { thread, machine }))
}

/// Removes a home thread's keeper, journals and row (ADR-0046 decision 1.7).
async fn home_removing<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Remembered<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
    Path((machine, id)): Path<(String, String)>,
) -> Result<StatusCode, Refused> {
    let caller = allowed(&state.authoriser, &from, &headers).await?;
    checked(&machine)?;
    idle(&state.fleet.chats, yantra_core::keep::HOME, &id)?;
    tracing::info!("thread remove home {id} on {machine} for {}", caller.node);
    match crate::chat::remove_home(state.fleet.chats.clone(), &machine, &id).await {
        Ok(true) => Ok(StatusCode::NO_CONTENT),
        Ok(false) => Err(Refused::Verb {
            status: StatusCode::NOT_FOUND,
            said: format!("{machine} has no home thread {id}"),
        }),
        Err(said) => Err(Refused::Verb {
            status: StatusCode::SERVICE_UNAVAILABLE,
            said,
        }),
    }
}

/// `yantra chat terminal <workspace> <thread>` on the wire (Y-498): opens or
/// attaches the thread's tmux session in its worktree, and answers the
/// session socket's address. A running turn does not refuse it: the owner's
/// shell shares the worktree with the agent, and the Chat says so.
async fn thread_terminal<I: Inventory + Clone + Send + Sync + 'static>(
    State(authoriser): State<Authoriser<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
    Path((name, id)): Path<(String, String)>,
) -> Result<Json<ThreadTerminal>, Refused> {
    let caller = allowed(&authoriser, &from, &headers).await?;
    tracing::info!("chat terminal {name} {id} for {}", caller.node);
    let opened = thread::terminal_for(&name, &id)
        .await
        .map_err(|error| Refused::Verb {
            status: from_thread(&error),
            said: chain(&error),
        })?;
    Ok(Json(ThreadTerminal {
        machine: opened.machine,
        session: opened.session,
    }))
}

/// No wildcard, per Y-135. A machine that could not be asked is `503`, as in
/// [`from_logs`]; a GitHub that refused or could not be reached is `502`.
pub(crate) fn from_thread(error: &thread::Failed) -> StatusCode {
    match error {
        thread::Failed::Workspace(workspace) => from_workspace(workspace),
        thread::Failed::Thread(thread) => crate::tasks::from_delegate(thread),
        thread::Failed::Github(github) => from_github(github),
        thread::Failed::NoThread { .. } => StatusCode::NOT_FOUND,
        thread::Failed::Tmux(_) => StatusCode::SERVICE_UNAVAILABLE,
        thread::Failed::Up(up) => from_up(up),
        thread::Failed::NoStateDir => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

fn from_github(error: &github::Error) -> StatusCode {
    match error {
        github::Error::NotAnIssue { .. } | github::Error::IsAPull { .. } => StatusCode::BAD_REQUEST,
        github::Error::Status { status: 404, .. } => StatusCode::NOT_FOUND,
        // No commits between the branches; a lost race is answered before here.
        github::Error::NoGrant
        | github::Error::Unprocessable { .. }
        | github::Error::NotMergeable { .. }
        | github::Error::HeadMoved => StatusCode::CONFLICT,
        github::Error::Refused
        | github::Error::Status { .. }
        | github::Error::Unreachable { .. }
        | github::Error::Parse { .. } => StatusCode::BAD_GATEWAY,
        // The sign-in and release reads' own failures; no thread reaches them.
        github::Error::NoClientId
        | github::Error::Expired
        | github::Error::Denied
        | github::Error::Expiring
        | github::Error::Rejected { .. }
        | github::Error::NotAVersion { .. } => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

/// `yantra commit <workspace> <thread> --draft` on the wire (Y-492): the message
/// `claude -p` writes on the machine. Neither it nor the diff is logged (Q5).
async fn drafting<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Remembered<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
    Path((name, id)): Path<(String, String)>,
) -> Result<Json<ThreadMessage>, Refused> {
    let caller = allowed(&state.authoriser, &from, &headers).await?;
    idle(&state.fleet.chats, &name, &id)?;
    tracing::info!("commit draft {name} {id} for {}", caller.node);
    let message = commit::draft_for(&name, &id).await.map_err(refuse_commit)?;
    Ok(Json(ThreadMessage { message }))
}

#[derive(Debug, Default, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct CommitBody {
    /// Absent drafts one first, as `yantra commit` with no `-m` does.
    #[serde(default)]
    message: Option<String>,
}

/// `yantra commit <workspace> <thread> [-m MSG]` on the wire (Y-492), with the
/// machine's own git identity (ADR-0034 decision 2).
async fn committing<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Remembered<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
    Path((name, id)): Path<(String, String)>,
    body: Option<Json<CommitBody>>,
) -> Result<Json<ThreadCommitted>, Refused> {
    let caller = allowed(&state.authoriser, &from, &headers).await?;
    idle(&state.fleet.chats, &name, &id)?;
    let Json(CommitBody { message }) = body.unwrap_or_default();
    tracing::info!("commit {name} {id} for {}", caller.node);
    let committed = commit::commit_for(&name, &id, message.as_deref())
        .await
        .map_err(refuse_commit)?;
    Ok(Json(ThreadCommitted {
        commit: committed.commit,
        subject: committed.subject,
    }))
}

/// `yantra push <workspace> <thread>` on the wire (Y-492), with the machine's
/// own credential. The answer names the remote, never its URL.
async fn pushing<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Remembered<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
    Path((name, id)): Path<(String, String)>,
) -> Result<Json<ThreadPushed>, Refused> {
    let caller = allowed(&state.authoriser, &from, &headers).await?;
    idle(&state.fleet.chats, &name, &id)?;
    tracing::info!("push {name} {id} for {}", caller.node);
    let pushed = commit::push_for(&name, &id).await.map_err(refuse_commit)?;
    Ok(Json(ThreadPushed {
        remote: pushed.remote,
        branch: pushed.branch,
    }))
}

#[derive(Debug, Default, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct PrBody {
    /// Absent takes the tip commit's subject.
    #[serde(default)]
    title: Option<String>,
    /// Absent takes the tip commit's body.
    #[serde(default)]
    body: Option<String>,
}

/// `yantra pr open <workspace> <thread>` on the wire (Y-449), with the
/// daemon's grant (ADR-0034 decision 1). Neither the title nor the body is
/// logged (Q5).
async fn opening_pr<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Remembered<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
    Path((name, id)): Path<(String, String)>,
    body: Option<Json<PrBody>>,
) -> Result<Json<ThreadPrOpened>, Refused> {
    let caller = allowed(&state.authoriser, &from, &headers).await?;
    let Json(PrBody { title, body }) = body.unwrap_or_default();
    let token = state
        .fleet
        .github
        .token()
        .await
        .ok_or_else(|| refuse_commit(github::Error::NoGrant.into()))?;
    tracing::info!("pr open {name} {id} for {}", caller.node);
    let (ssh, found, bound) = bound_thread(&state.fleet, &name, &id).await?;
    let opened = commit::open_pr(
        &ssh,
        &found,
        &github::Github::default(),
        &token,
        title.as_deref(),
        body.as_deref(),
        Some(&bound),
    )
    .await
    .map_err(refuse_commit)?;
    crate::watch::track(
        &state.fleet.pulls,
        yantra_core::thread::Watched {
            workspace: name,
            owner: opened.owner,
            repo: opened.repo,
            number: opened.number,
            url: opened.url.clone(),
        },
        false,
    )
    .await;
    Ok(Json(ThreadPrOpened {
        number: opened.number,
        url: opened.url,
        created: opened.created,
        repo: bound,
    }))
}

/// What `yantra pr merge` reads before it asks (Y-781): the thread's open PR, its head and its
/// commit count, with the daemon's grant. The merge dialog shows them and sends the head back.
async fn pending_pr<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Remembered<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
    Path((name, id)): Path<(String, String)>,
) -> Result<Json<ThreadPrPending>, Refused> {
    let caller = allowed(&state.authoriser, &from, &headers).await?;
    let token = state
        .fleet
        .github
        .token()
        .await
        .ok_or_else(|| refuse_commit(github::Error::NoGrant.into()))?;
    tracing::info!("pr pending {name} {id} for {}", caller.node);
    let (_, found, bound) = bound_thread(&state.fleet, &name, &id).await?;
    let pending = commit::pending_pr(&found, &github::Github::default(), &token, Some(&bound))
        .await
        .map_err(refuse_commit)?;
    Ok(Json(ThreadPrPending {
        number: pending.number,
        url: pending.url,
        head_sha: pending.head_sha,
        commits: pending.commits,
        repo: bound,
    }))
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct MergeBody {
    /// The PR the owner confirmed; another one open is refused.
    number: u64,
    /// The head the owner was shown. Optional so that its absence is a 409 with a next step,
    /// not serde's 422.
    #[serde(default)]
    head_sha: Option<String>,
}

/// `yantra pr merge <workspace> <thread>` on the wire (Y-496): a squash with the daemon's grant
/// (ADR-0034 decision 1), then the remote branch is deleted. The body names the head the owner
/// was shown (Y-781): a body with no head is refused before the grant is read, and a head that
/// moved since is refused before GitHub is written.
async fn merging_pr<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Remembered<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
    Path((name, id)): Path<(String, String)>,
    Json(MergeBody { number, head_sha }): Json<MergeBody>,
) -> Result<Json<ThreadPrMerged>, Refused> {
    let caller = allowed(&state.authoriser, &from, &headers).await?;
    let seen = head_sha.ok_or_else(|| Refused::Verb {
        status: StatusCode::CONFLICT,
        said: NO_HEAD.to_owned(),
    })?;
    let token = state
        .fleet
        .github
        .token()
        .await
        .ok_or_else(|| refuse_commit(github::Error::NoGrant.into()))?;
    tracing::info!("pr merge {name} {id} #{number} for {}", caller.node);
    let (_, found, bound) = bound_thread(&state.fleet, &name, &id).await?;
    let merged = commit::merge_pr(
        &found,
        &github::Github::default(),
        &token,
        number,
        &seen,
        Some(&bound),
    )
    .await
    .map_err(refuse_commit)?;
    Ok(Json(ThreadPrMerged {
        number: merged.number,
        url: merged.url,
        branch_deleted: merged.kept.is_none(),
    }))
}

/// Thread `id` of workspace `name`, and the repository its PR verbs may write
/// (ADR-0045, Y-782). The CLI's verbs stay unbound; these three do not.
async fn bound_thread(
    fleet: &Fleet,
    name: &str,
    id: &str,
) -> Result<(ssh::Ssh, thread::Listed, String), Refused> {
    let store = fleet.store.as_ref().ok_or_else(no_store)?;
    let (workspace, ssh, found) = commit::find_listed(name, id).await.map_err(refuse_commit)?;
    let bound = crate::bind::bound(store, &workspace, &found)
        .await
        .map_err(|error| match error {
            crate::bind::Error::Commit(failed) => refuse_commit(failed),
            crate::bind::Error::Store(failed) => Refused::Verb {
                status: StatusCode::INTERNAL_SERVER_ERROR,
                said: chain(&failed),
            },
        })?;
    Ok((ssh, found, bound))
}

/// `yantra chat rm <workspace> <thread>` on the wire (Y-496): the thread's keeper, worktree and
/// branch go. The keeper's reader ends with its pane, which lets the chat registry drop the thread.
async fn removing<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Remembered<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
    Path((name, id)): Path<(String, String)>,
) -> Result<StatusCode, Refused> {
    let caller = allowed(&state.authoriser, &from, &headers).await?;
    idle(&state.fleet.chats, &name, &id)?;
    tracing::info!("thread remove {name} {id} for {}", caller.node);
    let removed = commit::remove_for(&name, &id).await;
    // A gone thread has no worktree left, so only its row goes (ADR-0045 decision 4).
    let forgot = match &state.fleet.store {
        Some(store) if matches!(removed, Ok(()) | Err(commit::Failed::NoThread { .. })) => {
            store.remove(&name, &id).await.unwrap_or_else(|error| {
                tracing::warn!(
                    "thread remove {name} {id}: the store keeps it: {}",
                    chain(&error)
                );
                false
            })
        }
        _ => false,
    };
    match removed {
        Ok(()) => Ok(StatusCode::NO_CONTENT),
        Err(commit::Failed::NoThread { .. }) if forgot => Ok(StatusCode::NO_CONTENT),
        Err(error) => Err(refuse_commit(error)),
    }
}

/// A turn or a revert would race the commit for the worktree and its index.
fn idle(chats: &crate::chat::Registry, name: &str, id: &str) -> Result<(), Refused> {
    if chats.occupied(&format!("chat/{name}/{id}")) {
        return Err(Refused::Verb {
            status: StatusCode::CONFLICT,
            said: "a turn or a revert is running in this thread; wait for it to end".to_owned(),
        });
    }
    Ok(())
}

/// A merge body from a dashboard older than Y-781. It does not say "head moved", which the web
/// reads as [`github::Error::HeadMoved`].
const NO_HEAD: &str =
    "the merge names no head; reload the dashboard, read the pull request again and confirm";

fn refuse_commit(error: commit::Failed) -> Refused {
    Refused::Unlogged {
        status: from_commit(&error),
        said: chain(&error),
    }
}

/// No wildcard, per Y-135. What the owner can fix on the machine is `409`; a
/// `claude` that could not answer is `502`, as a GitHub that could not is.
fn from_commit(error: &commit::Failed) -> StatusCode {
    match error {
        commit::Failed::Workspace(workspace) => from_workspace(workspace),
        commit::Failed::NoThread { .. } => StatusCode::NOT_FOUND,
        commit::Failed::NotPushed
        | commit::Failed::Ahead
        | commit::Failed::Behind
        | commit::Failed::Diverged
        | commit::Failed::NotGithub
        | commit::Failed::NoTitle
        | commit::Failed::NoPr
        | commit::Failed::AlreadyMerged { .. }
        | commit::Failed::NotThatPr { .. }
        | commit::Failed::OtherRepository { .. }
        | commit::Failed::Unseen { .. } => StatusCode::CONFLICT,
        commit::Failed::Github(github) => from_github(github),
        commit::Failed::Thread(thread) => crate::tasks::from_delegate(thread),
        commit::Failed::NoStateDir => StatusCode::INTERNAL_SERVER_ERROR,
        commit::Failed::Tmux(_) => StatusCode::SERVICE_UNAVAILABLE,
        commit::Failed::Commit(error) => match error {
            commit::Error::EmptyMessage => StatusCode::BAD_REQUEST,
            commit::Error::NoIdentity
            | commit::Error::NothingToCommit
            | commit::Error::NoRemote
            | commit::Error::NoLoginServer
            | commit::Error::Refused { .. } => StatusCode::CONFLICT,
            commit::Error::Claude { .. } => StatusCode::BAD_GATEWAY,
            commit::Error::TimedOut { .. } => StatusCode::GATEWAY_TIMEOUT,
            commit::Error::Ssh(_) => StatusCode::SERVICE_UNAVAILABLE,
            commit::Error::Git { .. } => StatusCode::INTERNAL_SERVER_ERROR,
        },
    }
}

/// Stops a session by machine and name — the sessions `ls sessions` finds that
/// no workspace claims, so `POST /workspaces/{name}/down` cannot reach them.
///
/// A **write**, and it awaits ssh for the reason the exception exists: a person
/// tapped a button once. Nothing polls this.
async fn end<I: Inventory + Clone + Send + Sync + 'static>(
    State(authoriser): State<Authoriser<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
    Path((machine, session)): Path<(String, String)>,
) -> Result<Json<Ended>, Refused> {
    let caller = allowed(&authoriser, &from, &headers).await?;
    tracing::info!("kill {session} on {machine} for {}", caller.node);

    let report = sessions::kill(&machine, &session)
        .await
        .map_err(|error| Refused::Verb {
            status: from_sessions(&error),
            said: chain(&error),
        })?;

    Ok(Json(Ended {
        machine: report.machine,
        session: report.session,
        // False is "nothing was there", which is the state asked for and never
        // a failure (I-30).
        killed: report.killed,
    }))
}

/// `DELETE` rather than a `POST /delete`, because the verb HTTP already has
/// means this and nothing here needs a body. `?force=true` is the CLI's
/// `--force`: it skips asking the machine rather than ignoring its answer.
async fn erase<I: Inventory + Clone + Send + Sync + 'static>(
    State(authoriser): State<Authoriser<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
    Path(name): Path<String>,
    uri: Uri,
) -> Result<Json<Removed>, Refused> {
    let caller = allowed(&authoriser, &from, &headers).await?;
    tracing::info!("rm {name} for {}", caller.node);

    match remove::remove(&name, forced(&uri)).await {
        Ok(report) => Ok(Json(Removed {
            // `None` is a file that was deleted without ever parsing, so there
            // is nothing true to say about where it pointed.
            machine: report.workspace.map(|workspace| workspace.machine),
            removed: true,
        })),
        // Absence is the state asked for, so a second delete succeeds — the
        // shape `down` already uses for a session that was not running. A `404`
        // here would make two tabs deleting one workspace show a failure for
        // something that worked.
        Err(remove::Error::Workspace(workspace::Error::NotFound { .. })) => Ok(Json(Removed {
            machine: None,
            removed: false,
        })),
        Err(error) => Err(Refused::Verb {
            status: from_remove(&error),
            said: chain(&error),
        }),
    }
}

async fn again<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Remembered<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
    Path(name): Path<String>,
) -> Result<Json<Resumed>, Refused> {
    let caller = allowed(&state.authoriser, &from, &headers).await?;
    tracing::info!("resume {name} for {}", caller.node);

    let report = resume::resume(&name, term())
        .await
        .map_err(|error| Refused::Verb {
            status: from_resume(&error),
            said: chain(&error),
        })?;
    state.fleet.look_at_agents.notify_one();

    Ok(Json(Resumed {
        machine: report.workspace.machine,
        resumed: matches!(report.outcome, resume::Outcome::Resumed(_)),
        term: chosen(&report.term),
    }))
}

/// A workspace that is not there is the caller's mistake and the likeliest one
/// by far, since a fresh install has none at all. Everything else is the
/// daemon's to explain — and everything else here really is this daemon reading
/// its own files, which is what the mappers below took an `Option` away to keep
/// true (Y-135).
/// Read from the URI rather than through `Query`, whose axum feature this
/// workspace does not enable — one flag is a real cost on a binary this repo
/// measures, and the whole requirement is a single boolean.
fn forced(uri: &Uri) -> bool {
    asked(uri, "force")
}

/// Whether the query carries `<flag>=true`.
fn asked(uri: &Uri, flag: &str) -> bool {
    let wanted = format!("{flag}=true");
    uri.query()
        .is_some_and(|query| query.split('&').any(|pair| pair == wanted))
}

fn from_workspace(error: &workspace::Error) -> StatusCode {
    match error {
        workspace::Error::NotFound { .. } => StatusCode::NOT_FOUND,
        workspace::Error::InvalidName { .. } | workspace::Error::Reserved { .. } => {
            StatusCode::BAD_REQUEST
        }
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

/// `up`'s refusals, one variant at a time and **no wildcard**: a variant added
/// later must be given a status here rather than defaulting into a 500 the
/// operator cannot act on (Y-135).
fn from_up(error: &up::Error) -> StatusCode {
    match error {
        up::Error::Workspace(workspace) => from_workspace(workspace),
        up::Error::Ssh(_) | up::Error::Tmux(_) | up::Error::Terminfo(_) => {
            StatusCode::SERVICE_UNAVAILABLE
        }
        up::Error::Agent(agent) => from_agent(agent),
        // `Exists` one verb along: the request is reasonable, the world already
        // answers, and `yantra edit --no-startup` is what changes the answer.
        up::Error::StartupConflict { .. } => StatusCode::CONFLICT,
        // The machine answered, and what it said is that the directory is not
        // there — which a `git clone` or an edit to `repo` changes.
        up::Error::NoRepo { .. } => StatusCode::CONFLICT,
        // ADR-0018 §1: a refusal about state, and the person at that Mac is who
        // changes it by starting a tmux server from their own login session.
        up::Error::NoLoginServer { .. } => StatusCode::CONFLICT,
        up::Error::NoStateDir => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

/// **`NotLoggedIn` is a 409**, and it is the commonest instance of what Y-135 is
/// about: on macOS an agent launched over ssh cannot read the login keychain
/// (I-44), so the machine answered clearly and the answer is *not yet*. A person
/// logging in at that machine is what changes it. `Unreadable` is the opposite —
/// the check could not know, so it may not claim (R-23).
fn from_agent(error: &agent::Error) -> StatusCode {
    match error {
        agent::Error::NotFound { .. } | agent::Error::NotLoggedIn { .. } => StatusCode::CONFLICT,
        agent::Error::Unreadable | agent::Error::Ssh(_) => StatusCode::SERVICE_UNAVAILABLE,
        agent::Error::Random(_) => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

fn from_status(error: &status::Error) -> StatusCode {
    match error {
        status::Error::Workspace(workspace) => from_workspace(workspace),
        status::Error::Ssh(_) | status::Error::Tmux(_) | status::Error::Interrupted { .. } => {
            StatusCode::SERVICE_UNAVAILABLE
        }
        status::Error::NoStateDir => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

fn from_down(error: &down::Error) -> StatusCode {
    match error {
        down::Error::Workspace(workspace) => from_workspace(workspace),
        down::Error::Ssh(_) | down::Error::Tmux(_) => StatusCode::SERVICE_UNAVAILABLE,
        down::Error::Status(status) => from_status(status),
        down::Error::NoStateDir => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

/// No wildcard, for Y-135's reason: a variant added later must be given a
/// status rather than defaulting into a 500 nobody can act on.
fn from_remove(error: &remove::Error) -> StatusCode {
    match error {
        remove::Error::Workspace(workspace) => from_workspace(workspace),
        // The session is still open, so the request conflicts with the state of
        // the thing it names. `force` is how a caller means it anyway.
        remove::Error::SessionOpen { .. } => StatusCode::CONFLICT,
        remove::Error::CannotTell { .. } => StatusCode::SERVICE_UNAVAILABLE,
        remove::Error::NoStateDir => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

/// No wildcard, per Y-135. **A transcript that is not there yet is a 409**: the
/// machine answered clearly and what it said is that this agent has written no
/// turn, which its first message changes and nothing here can (I-46, I-49).
fn from_logs(error: &logs::Error) -> StatusCode {
    match error {
        logs::Error::Workspace(workspace) => from_workspace(workspace),
        logs::Error::Ssh(_) => StatusCode::SERVICE_UNAVAILABLE,
        logs::Error::NoTranscript { .. } | logs::Error::NoTurnYet { .. } => StatusCode::CONFLICT,
        // The far side's shell answered, and what it said was that it could not
        // look — so nothing was decided and the caller is not to blame (R-23).
        logs::Error::Probe { .. } => StatusCode::SERVICE_UNAVAILABLE,
        // An answer this build cannot parse is this build's problem, and so is
        // having nowhere to keep a control socket.
        logs::Error::Unreadable | logs::Error::NoStateDir => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

/// No wildcard, per Y-135.
fn from_sessions(error: &sessions::Error) -> StatusCode {
    match error {
        sessions::Error::Workspace(workspace) => from_workspace(workspace),
        sessions::Error::Ssh(_) | sessions::Error::Tmux(_) => StatusCode::SERVICE_UNAVAILABLE,
        sessions::Error::NoStateDir | sessions::Error::Interrupted { .. } => {
            StatusCode::INTERNAL_SERVER_ERROR
        }
    }
}

fn from_resume(error: &resume::Error) -> StatusCode {
    match error {
        resume::Error::Workspace(workspace) => from_workspace(workspace),
        resume::Error::Ssh(_) | resume::Error::Tmux(_) | resume::Error::Terminfo(_) => {
            StatusCode::SERVICE_UNAVAILABLE
        }
        resume::Error::Agent(agent) => from_agent(agent),
        resume::Error::Status(status) => from_status(status),
        resume::Error::Up(up) => from_up(up),
        // Three states the world already answers and a person can change: I-49's
        // agent holding at the trust dialog, which ADR-0011 leaves to whoever is
        // at that machine; a session opened as a shell; a workspace that runs
        // something of its own.
        resume::Error::AwaitingTrust { .. }
        | resume::Error::NoAgent { .. }
        | resume::Error::Startup { .. } => StatusCode::CONFLICT,
        // The two sources disagree, so nothing was decided about that pane and
        // naming either the caller or this daemon would be a guess (R-23).
        resume::Error::Unclear { .. } => StatusCode::SERVICE_UNAVAILABLE,
        resume::Error::NoStateDir => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

/// `thiserror`'s `Display` is one line and the cause is the useful half, so the
/// chain is walked rather than shown as a bare summary the operator must guess
/// behind.
pub(crate) fn chain(error: &dyn std::error::Error) -> String {
    let mut said = error.to_string();
    let mut source = error.source();
    while let Some(next) = source {
        said.push_str(": ");
        said.push_str(&next.to_string());
        source = next.source();
    }
    said
}

fn chosen(term: &terminfo::Chosen) -> String {
    match term {
        terminfo::Chosen::Known(name) => name.clone(),
        terminfo::Chosen::Substituted { .. } => terminfo::FALLBACK.to_string(),
    }
}

/// What both routes that write a workspace file answer with. The whole of it,
/// because `refresh.rs` looks every 30 s and a client that re-read the list to
/// see what it just wrote would draw what it replaced.
#[derive(Debug, serde::Serialize)]
struct Made {
    name: String,
    machine: String,
    repo: String,
    startup: Option<String>,
}

impl From<workspace::Workspace> for Made {
    fn from(workspace: workspace::Workspace) -> Self {
        Self {
            name: workspace.name,
            machine: workspace.machine,
            repo: workspace.repo.display().to_string(),
            startup: workspace.startup,
        }
    }
}

#[derive(Debug, serde::Serialize)]
struct Opened {
    machine: String,
    session: Session,
    launched: bool,
    term: String,
}

#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "snake_case")]
enum Session {
    Created,
    Attached,
}

#[derive(Debug, serde::Serialize)]
struct Stopped {
    machine: String,
    stopped: bool,
    ending: Option<String>,
}

#[derive(Debug, serde::Deserialize)]
struct Asked {
    path: String,
}

#[derive(Debug, serde::Serialize)]
struct Found {
    machine: String,
    path: String,
    exists: bool,
    origin: Option<String>,
}

/// Absent, and an absent `path` inside it, both mean the machine's `$HOME`.
#[derive(Debug, Default, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Walked {
    #[serde(default)]
    path: Option<String>,
    /// One directory to make under `path` before listing it (Y-344).
    #[serde(default)]
    make: Option<String>,
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Fetch {
    url: String,
    path: String,
}

#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct Thread {
    id: String,
    branch: String,
    worktree: String,
    issue: Option<String>,
    title: Option<String>,
    /// The repository branch the thread left.
    from: Option<String>,
    /// `"working"` or `"idle"`, as the daemon held the thread when asked.
    state: &'static str,
    /// Unix milliseconds the working turn started, or null when idle or unknown.
    since: Option<u64>,
    pr: ThreadPr,
    /// `"here"` from the machine, `"offline"` from the store for a machine that
    /// did not answer, `"gone"` for a worktree the machine no longer has
    /// (ADR-0045 decision 7).
    presence: &'static str,
    /// Unix milliseconds the machine last answered.
    seen: Option<u64>,
    /// The hub account whose delegation opened the thread (ADR-0049 decision
    /// 11), or null for a thread the owner opened.
    opened_by: Option<String>,
}

impl Thread {
    fn of(thread: thread::Thread, doing: Option<Doing>, seen: Option<i64>) -> Self {
        let (state, since) = wire(doing);
        Self {
            id: thread.id,
            branch: thread.branch,
            worktree: thread.worktree,
            issue: thread.issue,
            title: thread.title,
            from: thread.from,
            state,
            since,
            pr: ThreadPr::of(thread.pr),
            presence: "here",
            seen: seen.and_then(|at| u64::try_from(at).ok()),
            opened_by: None,
        }
    }

    /// A row the machine did not answer for. Its PR is not read.
    fn stored(row: Row, doing: Option<Doing>) -> Self {
        let (state, since) = wire(doing);
        let (presence, said) = match row.status {
            Status::Gone => ("gone", "the thread's worktree is gone"),
            _ => ("offline", "the machine is offline"),
        };
        Self {
            id: row.id,
            branch: row.branch,
            worktree: row.worktree,
            issue: None,
            title: row.title,
            from: None,
            state,
            since,
            pr: ThreadPr::Unknown {
                said: said.to_owned(),
            },
            presence,
            seen: row.seen.and_then(|at| u64::try_from(at).ok()),
            opened_by: row.opened_by,
        }
    }
}

/// A stored thread with its workspace, which is null for a home thread.
#[derive(Debug, serde::Serialize)]
struct MachineThread {
    workspace: Option<String>,
    #[serde(flatten)]
    thread: Thread,
}

impl MachineThread {
    fn of(row: Row, chats: &crate::chat::Registry) -> Self {
        let workspace = (!row.workspace.is_empty()).then(|| row.workspace.clone());
        let doing = chats.doing_in(
            workspace.as_deref().unwrap_or(yantra_core::keep::HOME),
            &row.id,
        );
        let mut thread = Thread::stored(row, doing);
        if workspace.is_none() {
            // A home thread has no worktree to lose and no PR to read.
            thread.presence = "here";
            thread.pr = ThreadPr::None;
        }
        Self { workspace, thread }
    }
}

#[derive(Debug, serde::Serialize)]
struct HomeOpened {
    thread: String,
    machine: String,
}

fn wire(doing: Option<Doing>) -> (&'static str, Option<u64>) {
    match doing {
        Some(Doing::Working(since)) => (
            "working",
            since
                .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
                .and_then(|elapsed| u64::try_from(elapsed.as_millis()).ok()),
        ),
        Some(Doing::Idle) | None => ("idle", None),
    }
}

#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct ThreadState {
    id: String,
    state: &'static str,
    since: Option<u64>,
}

impl ThreadState {
    fn of(id: String, doing: Doing) -> Self {
        let (state, since) = wire(Some(doing));
        Self { id, state, since }
    }
}

/// Five states by name, so the page never reads *no PR* from a missing field.
#[derive(Debug, serde::Serialize)]
#[serde(tag = "state", rename_all = "camelCase")]
enum ThreadPr {
    None,
    Open { number: u64, url: String },
    Closed { number: u64, url: String },
    Merged { number: u64, url: String },
    Unknown { said: String },
}

impl ThreadPr {
    fn of(pr: thread::Pr) -> Self {
        match pr {
            thread::Pr::None => Self::None,
            thread::Pr::Open { number, url } => Self::Open { number, url },
            thread::Pr::Closed { number, url } => Self::Closed { number, url },
            thread::Pr::Merged { number, url } => Self::Merged { number, url },
            thread::Pr::Unknown { said } => Self::Unknown { said },
        }
    }
}

#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct ThreadOpened {
    thread: String,
    branch: String,
    worktree: String,
    issue: String,
    draft: String,
}

impl ThreadOpened {
    fn of(opened: thread::Opened) -> Self {
        Self {
            thread: opened.thread,
            branch: opened.branch,
            worktree: opened.worktree,
            issue: opened.issue,
            draft: opened.draft,
        }
    }
}

#[derive(Debug, serde::Serialize)]
struct Mentions {
    files: Vec<String>,
    truncated: bool,
    skills: Vec<MentionSkill>,
}

#[derive(Debug, serde::Serialize)]
struct MentionSkill {
    name: String,
    description: String,
    scope: &'static str,
    mention: String,
}

impl Mentions {
    fn of(found: mention::Mentions) -> Self {
        Self {
            files: found.files,
            truncated: found.truncated,
            skills: found
                .skills
                .into_iter()
                .map(|skill| MentionSkill {
                    name: skill.name,
                    description: skill.description,
                    scope: match skill.scope {
                        mention::Scope::User => "user",
                        mention::Scope::Project => "project",
                    },
                    mention: skill.mention,
                })
                .collect(),
        }
    }
}

#[derive(Debug, serde::Serialize)]
struct Commands {
    commands: Vec<chat::Command>,
}

/// The message is never logged (Q5).
#[derive(Debug, serde::Serialize)]
struct ThreadMessage {
    message: String,
}

#[derive(Debug, serde::Serialize)]
struct ThreadCommitted {
    commit: String,
    subject: String,
}

/// The remote's name, never its URL, which can carry a credential.
#[derive(Debug, serde::Serialize)]
struct ThreadPushed {
    remote: String,
    branch: String,
}

/// The session socket's address:
/// `GET /api/machines/{machine}/sessions/{session}/terminal`.
#[derive(Debug, serde::Serialize)]
struct ThreadTerminal {
    machine: String,
    session: String,
}

#[derive(Debug, serde::Serialize)]
struct ThreadPrOpened {
    number: u64,
    url: String,
    /// `false` when the PR was already open.
    created: bool,
    /// `owner/repo`, the repository the thread is bound to (Y-782).
    repo: String,
}

/// `head_sha` is spelled as `/api/pulls` spells it, and the merge body sends it back.
#[derive(Debug, serde::Serialize)]
struct ThreadPrPending {
    number: u64,
    url: String,
    head_sha: String,
    commits: u64,
    /// `owner/repo`, which the merge dialog names (Y-782).
    repo: String,
}

#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct ThreadPrMerged {
    number: u64,
    url: String,
    /// `false` when the merge kept the remote branch.
    branch_deleted: bool,
}

/// What a `202` carries: where to watch. The session is
/// `GET /api/machines/{machine}/sessions/{session}/terminal`'s address.
#[derive(Debug, serde::Serialize)]
struct Cloning {
    machine: String,
    session: String,
}

/// One level of a machine's filesystem: directories, files and dotfiles, each
/// marked, since Y-414 reversed D4 §3.1. The browser decides what to show and
/// what may be chosen.
#[derive(Debug, serde::Serialize)]
struct Listing {
    machine: String,
    /// The directory that was listed, as the far side spells it: a caller that
    /// sent no path reads its `$HOME` off this and nowhere else.
    path: String,
    /// `false` when the login account cannot read `path`; `entries` is then
    /// empty for that reason and not because the directory is.
    access: bool,
    entries: Vec<Entry>,
    /// The machine stopped at `dirs::CAP` entries and there were more.
    truncated: bool,
}

#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Dir,
    File,
}

#[derive(Debug, serde::Serialize)]
struct Entry {
    path: String,
    name: String,
    kind: Kind,
    access: bool,
    repo: bool,
    /// Absent for two different reasons — not a repository, and a repository
    /// with no origin — which the route leaves together exactly as [`ask`]
    /// does.
    origin: Option<String>,
}

impl From<dirs::Listing> for Listing {
    fn from(listing: dirs::Listing) -> Self {
        Self {
            machine: listing.machine,
            path: listing.path,
            access: listing.access,
            entries: listing
                .entries
                .into_iter()
                .map(|entry| Entry {
                    path: entry.path,
                    name: entry.name,
                    kind: match entry.kind {
                        dirs::Kind::Dir => Kind::Dir,
                        dirs::Kind::File => Kind::File,
                    },
                    access: entry.access,
                    repo: entry.repo,
                    origin: entry.origin,
                })
                .collect(),
            truncated: listing.truncated,
        }
    }
}

#[derive(Debug, serde::Serialize)]
struct Ended {
    machine: String,
    session: String,
    killed: bool,
}

#[derive(Debug, serde::Serialize)]
struct Removed {
    machine: Option<String>,
    removed: bool,
}

/// A workspace file that will not load. `error` is the whole `source()` chain,
/// because the sentence the page draws beside the bytes is what a repair
/// answers.
#[derive(Debug, serde::Serialize)]
struct Broken {
    name: String,
    /// On the machine running this daemon, which is the other way to fix it.
    path: String,
    text: String,
    error: String,
}

/// The whole file, never a patch: [ADR-0020] refuses bytes that do not parse,
/// and a fragment of TOML never does.
///
/// [ADR-0020]: ../../../docs/adr/0020-a-raw-write-only-from-broken-to-valid.md
#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Repair {
    text: String,
}

#[derive(Debug, serde::Serialize)]
struct Resumed {
    machine: String,
    resumed: bool,
    term: String,
}

/// What a session spent, and the day the prices it was charged at were true.
///
/// Counts and dollars and nothing else. [`tokens::Spend`] is summed on the far
/// machine (Y-181), and this shape has no field a conversation could arrive in.
#[derive(Debug, serde::Serialize)]
struct Spend {
    /// The transcript that was read, on the machine that wrote it.
    path: String,
    total: Counts,
    /// One entry per model the transcript named, because models do not share a
    /// rate.
    models: Vec<ModelSpend>,
    /// Responses Claude Code recorded as fast mode, billed at twice base input
    /// and twice output. One is enough to withhold every figure below rather
    /// than understate it.
    fast: usize,
    /// Dollars for the models the table prices. `null` is *no figure to give* —
    /// fast mode, or a session that has spent nothing yet — and never zero
    /// dollars.
    cost: Option<f64>,
    /// [`price::AS_OF`], beside the figure rather than in a release note: a
    /// table written into a binary reports wrong money the day a rate changes,
    /// and this date is the only thing that says so.
    as_of: &'static str,
}

/// Deliberately no total across the four: they are not the same unit of
/// anything, and money is the one figure that adds them.
#[derive(Debug, serde::Serialize)]
struct Counts {
    /// API responses rather than transcript records, which are not the same
    /// number (I-61).
    responses: usize,
    input: u64,
    output: u64,
    cache_write: u64,
    cache_read: u64,
}

impl Counts {
    /// `cache_write_1h` stays off the wire: it is a share of `cache_write`
    /// that only the price needs.
    fn of(counts: &tokens::Counts) -> Self {
        Self {
            responses: counts.responses,
            input: counts.input,
            output: counts.output,
            cache_write: counts.cache_write,
            cache_read: counts.cache_read,
        }
    }
}

#[derive(Debug, serde::Serialize)]
struct ModelSpend {
    model: String,
    #[serde(flatten)]
    counts: Counts,
    /// `null` is a model the price table does not carry — **unpriced**, which
    /// is a different thing from free. Its tokens are still in `total`, and its
    /// dollars are in nobody's figure.
    cost: Option<f64>,
}

impl Spend {
    /// The CLI's `render_tokens`, as JSON: the same three refusals to price, so
    /// the browser can draw neither more nor less than the terminal does.
    fn of(spend: &tokens::Spend) -> Self {
        let total = spend.total();
        // Fast mode is billed at a premium the table does not carry, so nothing
        // is priced — per model or in total.
        let priced = spend.fast == 0;
        let models: Vec<ModelSpend> = spend
            .by_model
            .iter()
            .map(|(model, counts)| ModelSpend {
                model: model.clone(),
                counts: Counts::of(counts),
                cost: priced
                    .then(|| price::rate(model))
                    .flatten()
                    .map(|rate| rate.charge(counts)),
            })
            .collect();
        // R-23: a sum over an empty list is `0.0`, and `$0.00` for a session the
        // table priced none of is a figure a reader would act on. Found while
        // building `/usage` (Y-199); `render_tokens` had the same arithmetic.
        let charged = (priced && total.responses > 0)
            .then(|| {
                let costs: Vec<f64> = models.iter().filter_map(|model| model.cost).collect();
                (!costs.is_empty()).then(|| costs.iter().sum())
            })
            .flatten();

        Self {
            path: spend.path.clone(),
            total: Counts::of(&total),
            models,
            fast: spend.fast,
            cost: charged,
            as_of: price::AS_OF,
        }
    }
}

/// Where a spend window starts. No body, or no `since`, is the whole session.
#[derive(Debug, Default, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Since {
    #[serde(default, with = "time::serde::rfc3339::option")]
    since: Option<time::OffsetDateTime>,
}

/// Which records to read. A caller that sends no body gets the first window,
/// which is what landing on the transcript tab asks for.
#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Window {
    /// **Records, not turns** — the far side counts what it selected, and nine
    /// of the last fifty measured as tool results the parse drops (D5 §2.3).
    #[serde(default = "records")]
    lines: usize,
    /// How many newer records to skip, which is what `Older` asks for.
    #[serde(default)]
    before: usize,
}

/// D5 §4.4's window: fifty records, measured as forty-one turns.
const fn records() -> usize {
    50
}

impl Default for Window {
    fn default() -> Self {
        Self {
            lines: records(),
            before: 0,
        }
    }
}

/// One window of the conversation, projected to who spoke and what they said.
///
/// **The tool *results* are not here and never cross the wire** — they are the
/// bulk of the file and the agent's input rather than its output (I-46).
#[derive(Debug, serde::Serialize)]
struct Transcript {
    /// The file that was read, on the machine that wrote it — [`Spend`]'s field
    /// of the same name, for the same reason.
    path: String,
    /// Every record the far side selected, counted before the window cut it
    /// down. A caller that pages backwards compares this against its first read
    /// to see that the conversation moved on (D5 §4.4).
    total: usize,
    turns: Vec<Turn>,
}

#[derive(Debug, serde::Serialize)]
struct Turn {
    who: Speaker,
    /// The record's own ISO-8601 instant. `null` on the few records that carry
    /// none, which a reader draws as no time rather than as *unknown*.
    at: Option<String>,
    text: String,
    tools: Vec<ToolCall>,
}

/// `you` and `claude`, which are `render_logs`'s own two words — there is no
/// reason for the browser to invent two more (D5 §4.1).
#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "snake_case")]
enum Speaker {
    You,
    Claude,
}

#[derive(Debug, serde::Serialize)]
struct ToolCall {
    name: String,
    /// The one string the call acted on, capped on the far side. `null` for a
    /// tool whose input names none of the eight keys, which renders as the
    /// name alone (D5 §4.2).
    target: Option<String>,
}

impl Transcript {
    fn of(read: &logs::Transcript) -> Self {
        Self {
            path: read.path.clone(),
            total: read.total,
            turns: read
                .entries
                .iter()
                .map(|entry| Turn {
                    who: match entry.who {
                        logs::Who::User => Speaker::You,
                        logs::Who::Assistant => Speaker::Claude,
                    },
                    at: entry.at.clone(),
                    text: entry.text.clone(),
                    tools: entry
                        .tools
                        .iter()
                        .map(|call| ToolCall {
                            name: call.name.clone(),
                            target: call.target.clone(),
                        })
                        .collect(),
                })
                .collect(),
        }
    }
}

/// What these routes put on the wire, for the seam check in
/// [`crate::contract`] — built rather than fetched, because every handler here
/// authorises a real tailnet caller and then awaits ssh.
///
/// Spend appears twice because the nulls are the interesting half: a state
/// nothing generates is a state nothing checks.
#[cfg(test)]
#[allow(clippy::expect_used)]
pub(crate) fn answers() -> Vec<(&'static str, &'static str, serde_json::Value)> {
    fn of<T: serde::Serialize>(value: &T) -> serde_json::Value {
        serde_json::to_value(value).expect("a DTO of owned strings and numbers")
    }
    let working = Doing::Working(Some(
        std::time::UNIX_EPOCH + std::time::Duration::from_millis(1_790_000_000_000),
    ));
    const SEEN: i64 = 1_790_000_100_000;
    vec![
        (
            "here",
            "Here",
            of(&Here {
                machine: Some("iphone".to_owned()),
            }),
        ),
        (
            "device",
            "Device",
            of(&Device {
                user_code: "WDJB-MJHT".to_owned(),
                verification_uri: "https://github.com/login/device".to_owned(),
                expires_in: 900,
                interval: 5,
            }),
        ),
        (
            "made",
            "Workspace",
            of(&Made {
                name: "site".to_owned(),
                machine: "cachyos-g14".to_owned(),
                repo: "/home/<user>/Github/site".to_owned(),
                startup: Some("npm run dev".to_owned()),
            }),
        ),
        (
            "opened",
            "Opened",
            of(&Opened {
                machine: "cachyos-g14".to_owned(),
                session: Session::Created,
                launched: true,
                term: terminfo::FALLBACK.to_owned(),
            }),
        ),
        (
            "stopped",
            "Stopped",
            of(&Stopped {
                machine: "cachyos-g14".to_owned(),
                stopped: true,
                ending: Some("Finished".to_owned()),
            }),
        ),
        (
            "resumed",
            "Resumed",
            of(&Resumed {
                machine: "cachyos-g14".to_owned(),
                resumed: false,
                term: terminfo::FALLBACK.to_owned(),
            }),
        ),
        (
            "broken",
            "Broken",
            of(&Broken {
                name: "site".to_owned(),
                path: "/home/<user>/.config/yantra/workspaces/site.toml".to_owned(),
                text: "machine = \"cachyos-g14\"\nrepo =\n".to_owned(),
                error: "workspace `site` at /home/<user>/.config/yantra/workspaces/site.toml is \
                        not valid TOML: TOML parse error at line 2, column 7"
                    .to_owned(),
            }),
        ),
        ("spend", "Spend", of(&Spend::of(&transcript(0)))),
        ("spendFast", "Spend", of(&Spend::of(&transcript(3)))),
        ("logs", "Transcript", of(&Transcript::of(&conversation()))),
        (
            "joined",
            "Joined",
            of(&Joined {
                machine: "cachyos-g14".to_owned(),
                user: "<user>".to_owned(),
                kept: false,
                logs_in_as: Some("<user>".to_owned()),
            }),
        ),
        // The owner's re-join ruling: a kept block that logs in as someone
        // else, which the page has to be able to say.
        (
            "joinedKept",
            "Joined",
            of(&Joined {
                machine: "cachyos-g14".to_owned(),
                user: "<user>".to_owned(),
                kept: true,
                logs_in_as: Some("yantra".to_owned()),
            }),
        ),
        (
            "threads",
            "Thread[]",
            of(&[
                (None, thread::Pr::None),
                (
                    Some("2002Bishwajeet/yantra#488"),
                    thread::Pr::Open {
                        number: 512,
                        url: "https://github.com/2002Bishwajeet/yantra/pull/512".to_owned(),
                    },
                ),
                (
                    None,
                    thread::Pr::Closed {
                        number: 511,
                        url: "https://github.com/2002Bishwajeet/yantra/pull/511".to_owned(),
                    },
                ),
                (
                    None,
                    thread::Pr::Merged {
                        number: 510,
                        url: "https://github.com/2002Bishwajeet/yantra/pull/510".to_owned(),
                    },
                ),
                (
                    None,
                    thread::Pr::Unknown {
                        said: "no GitHub grant — run `yantra github login`".to_owned(),
                    },
                ),
            ]
            .into_iter()
            .enumerate()
            .map(|(n, (issue, pr))| {
                let id = format!("{n}a1b2c3d4e5f6a7b");
                Thread::of(
                    thread::Thread {
                        branch: format!("yantra/chat/site/{id}"),
                        worktree: format!("/home/<user>/.yantra/worktrees/chat/site/{id}"),
                        id,
                        issue: issue.map(str::to_owned),
                        title: Some(match issue {
                            Some(_) => "#488 A workspace lists its threads".to_owned(),
                            None => "Fix the login redirect".to_owned(),
                        }),
                        from: Some("main".to_owned()),
                        pr,
                        kept: thread::Kept::default(),
                    },
                    (n == 1).then_some(working),
                    Some(SEEN),
                )
            })
            .collect::<Vec<_>>()),
        ),
        (
            "threadsOffline",
            "Thread[]",
            of(&[Status::Idle, Status::Gone]
                .into_iter()
                .enumerate()
                .map(|(n, status)| {
                    let id = format!("{}a1b2c3d4e5f6a7b", n + 5);
                    Thread::stored(
                        Row {
                            workspace: "site".to_owned(),
                            branch: format!("yantra/chat/site/{id}"),
                            worktree: format!("/home/<user>/.yantra/worktrees/chat/site/{id}"),
                            id,
                            machine: "mac".to_owned(),
                            harness: Some("claude".to_owned()),
                            session: None,
                            title: Some("Keep a thread store".to_owned()),
                            status,
                            created: SEEN,
                            active: SEEN,
                            seen: Some(SEEN),
                            repo: None,
                            opened_by: None,
                        },
                        None,
                    )
                })
                .collect::<Vec<_>>()),
        ),
        (
            "machineThreads",
            "MachineThread[]",
            of(&[
                (
                    "site",
                    "5a1b2c3d4e5f6a7b",
                    Some("Keep a thread store"),
                    format!("yantra/chat/site/{}", "5a1b2c3d4e5f6a7b"),
                    format!(
                        "/home/<user>/.yantra/worktrees/chat/site/{}",
                        "5a1b2c3d4e5f6a7b"
                    ),
                ),
                (
                    "",
                    "6a1b2c3d4e5f6a7b",
                    Some("Say hello"),
                    String::new(),
                    String::new(),
                ),
            ]
            .into_iter()
            .map(|(workspace, id, title, branch, worktree)| {
                MachineThread::of(
                    Row {
                        workspace: workspace.to_owned(),
                        id: id.to_owned(),
                        machine: "mac".to_owned(),
                        branch,
                        worktree,
                        harness: Some("claude".to_owned()),
                        session: None,
                        title: title.map(str::to_owned),
                        status: Status::Idle,
                        created: SEEN,
                        active: SEEN,
                        seen: Some(SEEN),
                        repo: None,
                        opened_by: None,
                    },
                    &crate::chat::Registry::default(),
                )
            })
            .collect::<Vec<_>>()),
        ),
        (
            "homeOpened",
            "HomeOpened",
            of(&HomeOpened {
                thread: "6a1b2c3d4e5f6a7b".to_owned(),
                machine: "mac".to_owned(),
            }),
        ),
        (
            "threadsFound",
            "ThreadFound[]",
            of(&[ThreadFound::of(Row {
                workspace: "site".to_owned(),
                id: "5a1b2c3d4e5f6a7b".to_owned(),
                machine: "bishwajeets-macbook-pro".to_owned(),
                branch: "yantra/chat/site/5a1b2c3d4e5f6a7b".to_owned(),
                worktree: "/home/<user>/.yantra/worktrees/chat/site/5a1b2c3d4e5f6a7b".to_owned(),
                harness: Some("claude".to_owned()),
                session: None,
                title: Some("Keep a thread store".to_owned()),
                status: Status::Idle,
                created: SEEN,
                active: SEEN,
                seen: Some(SEEN),
                repo: None,
                opened_by: None,
            })]),
        ),
        (
            "threadStates",
            "ThreadState[]",
            of(&[
                ThreadState::of("0a1b2c3d4e5f6a7b".to_owned(), Doing::Idle),
                ThreadState::of("1a1b2c3d4e5f6a7b".to_owned(), working),
                ThreadState::of("2a1b2c3d4e5f6a7b".to_owned(), Doing::Working(None)),
            ]),
        ),
        (
            "threadOpened",
            "ThreadOpened",
            of(&ThreadOpened {
                thread: "0a1b2c3d4e5f6a7b".to_owned(),
                branch: "yantra/chat/site/0a1b2c3d4e5f6a7b".to_owned(),
                worktree: "/home/<user>/.yantra/worktrees/chat/site/0a1b2c3d4e5f6a7b".to_owned(),
                issue: "2002Bishwajeet/yantra#488".to_owned(),
                draft: "Work on 2002Bishwajeet/yantra#488: A workspace lists its threads\n\nThe \
                        listing is a POST."
                    .to_owned(),
            }),
        ),
        (
            "mentions",
            "Mentions",
            of(&Mentions::of(mention::Mentions {
                files: vec!["README.md".to_owned(), "src/main.rs".to_owned()],
                truncated: false,
                skills: vec![
                    mention::Skill {
                        name: "code-review".to_owned(),
                        description: "Reviews a diff for correctness.".to_owned(),
                        scope: mention::Scope::User,
                        mention: "$code-review".to_owned(),
                    },
                    mention::Skill {
                        name: "deploy-staging".to_owned(),
                        description: String::new(),
                        scope: mention::Scope::Project,
                        mention: "$deploy-staging".to_owned(),
                    },
                ],
            })),
        ),
        (
            "commands",
            "Commands",
            of(&Commands {
                commands: vec![
                    chat::Command {
                        name: "compact".to_owned(),
                        description: "Free up context by summarizing the conversation so far"
                            .to_owned(),
                        hint: None,
                    },
                    chat::Command {
                        name: "review".to_owned(),
                        description: "Review a pull request".to_owned(),
                        hint: Some("<pr>".to_owned()),
                    },
                ],
            }),
        ),
        (
            "threadMessage",
            "ThreadMessage",
            of(&ThreadMessage {
                message: "Add the commit and push verbs\n\n- yantra commit\n- yantra push"
                    .to_owned(),
            }),
        ),
        (
            "threadCommitted",
            "ThreadCommitted",
            of(&ThreadCommitted {
                commit: "89abcdef0123456789abcdef0123456789abcdef".to_owned(),
                subject: "Add the commit and push verbs".to_owned(),
            }),
        ),
        (
            "threadPushed",
            "ThreadPushed",
            of(&ThreadPushed {
                remote: "origin".to_owned(),
                branch: "yantra/492-0a1b2c3d4e5f6a7b".to_owned(),
            }),
        ),
        (
            "threadPrOpened",
            "ThreadPrOpened",
            of(&ThreadPrOpened {
                number: 497,
                url: "https://github.com/2002Bishwajeet/yantra/pull/497".to_owned(),
                created: true,
                repo: "2002Bishwajeet/yantra".to_owned(),
            }),
        ),
        (
            "threadPrPending",
            "ThreadPrPending",
            of(&ThreadPrPending {
                number: 497,
                url: "https://github.com/2002Bishwajeet/yantra/pull/497".to_owned(),
                head_sha: "89abcdef0123456789abcdef0123456789abcdef".to_owned(),
                commits: 3,
                repo: "2002Bishwajeet/yantra".to_owned(),
            }),
        ),
        (
            "threadPrMerged",
            "ThreadPrMerged",
            of(&ThreadPrMerged {
                number: 497,
                url: "https://github.com/2002Bishwajeet/yantra/pull/497".to_owned(),
                branch_deleted: true,
            }),
        ),
        (
            "threadTerminal",
            "ThreadTerminal",
            of(&ThreadTerminal {
                machine: "cachyos-g14".to_owned(),
                session: "yantra-term-site-0a1b2c3d4e5f6a7b".to_owned(),
            }),
        ),
        (
            "cloning",
            "Cloning",
            of(&Cloning {
                machine: "cachyos-g14".to_owned(),
                session: "clone-yantra".to_owned(),
            }),
        ),
        (
            "listing",
            "Listing",
            of(&Listing::from(dirs::Listing {
                machine: "cachyos-g14".to_owned(),
                path: "/home/<user>/Github".to_owned(),
                access: true,
                entries: vec![
                    dirs::Entry {
                        path: "/home/<user>/Github/yantra".to_owned(),
                        name: "yantra".to_owned(),
                        kind: dirs::Kind::Dir,
                        access: true,
                        repo: true,
                        origin: Some("https://github.com/2002Bishwajeet/yantra.git".to_owned()),
                    },
                    // Both `null`s the browser has to draw: a repository whose
                    // origin nothing answered for, and a plain directory.
                    dirs::Entry {
                        path: "/home/<user>/Github/scratch".to_owned(),
                        name: "scratch".to_owned(),
                        kind: dirs::Kind::Dir,
                        access: true,
                        repo: false,
                        origin: None,
                    },
                    dirs::Entry {
                        path: "/home/<user>/Github/private".to_owned(),
                        name: "private".to_owned(),
                        kind: dirs::Kind::Dir,
                        access: false,
                        repo: false,
                        origin: None,
                    },
                    dirs::Entry {
                        path: "/home/<user>/Github/notes.md".to_owned(),
                        name: "notes.md".to_owned(),
                        kind: dirs::Kind::File,
                        access: true,
                        repo: false,
                        origin: None,
                    },
                ],
                truncated: false,
            })),
        ),
    ]
}

/// Both turns a reader can meet, and every `null` under them: a stamp the
/// record did not carry, and a call whose input names none of the eight keys.
#[cfg(test)]
fn conversation() -> logs::Transcript {
    logs::Transcript {
        path: "/home/<user>/.claude/projects/-home-<user>-Github-site/1f0c1a2e.jsonl".to_owned(),
        modified: 1_785_522_600,
        now: 1_785_522_642,
        total: 1_944,
        entries: vec![
            logs::Entry {
                who: logs::Who::User,
                at: Some("2026-08-11T18:09:33.178Z".to_owned()),
                text: "run the tests".to_owned(),
                tools: Vec::new(),
            },
            logs::Entry {
                who: logs::Who::Assistant,
                at: None,
                text: "Running them now.".to_owned(),
                tools: vec![
                    logs::Call {
                        name: "Bash".to_owned(),
                        target: Some("cargo nextest run --workspace".to_owned()),
                    },
                    logs::Call {
                        name: "SendUserFile".to_owned(),
                        target: None,
                    },
                ],
            },
        ],
    }
}

/// A session on two models, one of which the price table does not carry, so the
/// fixture holds a `cost` of both kinds. `fast` above zero withholds all three.
#[cfg(test)]
fn transcript(fast: usize) -> tokens::Spend {
    let counts = |responses, input, output| tokens::Counts {
        responses,
        input,
        output,
        cache_write: 120_400,
        cache_write_1h: 40_000,
        cache_read: 4_812_003,
    };
    tokens::Spend {
        path: "/home/<user>/.claude/projects/-home-<user>-Github-site/1f0c1a2e.jsonl".to_owned(),
        by_model: [
            (
                "claude-opus-5-20260115".to_owned(),
                counts(66, 9_412, 84_310),
            ),
            (tokens::UNKNOWN_MODEL.to_owned(), counts(2, 118, 640)),
        ]
        .into(),
        fast,
    }
}

#[derive(Debug)]
pub(crate) enum Refused {
    NotAPeer(IpAddr),
    NotYours(String),
    Tagged(Vec<String>),
    CannotAsk(inventory::Error),
    /// ADR-0017 §3, kept apart from [`Self::CannotAsk`] because nothing broke:
    /// something unmeasured is in the local path, and a guess repaired out of
    /// it would be the confident lie R-23 is about.
    Forwarded(&'static str),
    /// ADR-0042 §5: a TCP peer that is this machine, which names the socket.
    OwnAddress(Arc<std::path::Path>),
    /// ADR-0042 §3: the `serve` hop could not name a caller off this machine.
    Hop(&'static str),
    /// ADR-0042 §3: an account on the socket that is not this machine's owner,
    /// by name when it has one.
    Account(Option<String>),
    /// ADR-0044 decision 11: no live session cookie and no agent token.
    SignIn,
    /// ADR-0044 decision 13: a join from another machine with no live code.
    JoinCode,
    /// ADR-0044 decision 5: a write whose `Origin` is not the dashboard's.
    Origin(String),
    /// ADR-0044 decision 12: an agent token outside its workspace's room and
    /// task routes.
    AgentScope,
    /// ADR-0049 decision 14: a delegate outside the delegated routes.
    DelegateScope,
    /// The 2026-11-24 note on decisions 4 and 9: a read-only session on
    /// anything but a `GET` that only reads.
    ReadOnly,
    /// The last tailnet look is missing or failed, so "which machine" has no
    /// answer yet; 503, because `null` would read as "no machine holds it".
    Unlooked(String),
    Verb {
        status: StatusCode,
        said: String,
    },
    /// A commit verb's refusal. Its text can hold hook output, which can
    /// hold code, so the log names the status alone (Q5).
    Unlogged {
        status: StatusCode,
        said: String,
    },
}

impl IntoResponse for Refused {
    fn into_response(self) -> Response {
        if let Self::Unlogged { status, said } = self {
            tracing::warn!("refused: a commit verb failed with {status}");
            return (status, said).into_response();
        }
        let (status, said) = match self {
            // Named rather than logged only, because the operator reading this
            // is the same person who can fix it.
            Self::NotAPeer(from) => (
                StatusCode::FORBIDDEN,
                format!("{from} is not a peer of this tailnet"),
            ),
            Self::NotYours(node) => (
                StatusCode::FORBIDDEN,
                format!("node {node} is on this tailnet but is not yours"),
            ),
            Self::Tagged(tags) => (
                StatusCode::FORBIDDEN,
                format!(
                    "a tagged node has no person accountable for it, so it may not drive Yantra ({})",
                    tags.join(", ")
                ),
            ),
            // 503 and not 403: nothing was decided about the caller, and an
            // authoriser that cannot answer must not read as a refusal of *them*.
            Self::CannotAsk(error) => (
                StatusCode::SERVICE_UNAVAILABLE,
                format!("could not establish who is calling: {}", chain(&error)),
            ),
            // 503 for the same reason: the caller did not write this header and
            // is not what went wrong, so a 4xx would name them.
            Self::Forwarded(said) => (
                StatusCode::SERVICE_UNAVAILABLE,
                format!("could not establish who is calling: {said}"),
            ),
            Self::OwnAddress(socket) => (
                StatusCode::FORBIDDEN,
                format!(
                    "a request from this machine's own address may not act, because any account here could have sent it. \
                     From this machine, send it on the socket: curl --unix-socket {socket} http://yantra/…. \
                     Through HTTPS, point the proxy at the socket: tailscale serve --bg --https=8443 unix:{socket}",
                    socket = socket.display()
                ),
            ),
            Self::Hop(said) => (StatusCode::FORBIDDEN, said.to_owned()),
            Self::Account(Some(name)) => (
                StatusCode::FORBIDDEN,
                format!(
                    "the account {name} is not this machine's owner, so it may only join itself. \
                     To let it start Chat threads, the owner approves a delegation in the dashboard: Settings, Delegations"
                ),
            ),
            Self::Account(None) => (
                StatusCode::FORBIDDEN,
                "the account on the socket could not be looked up, so it may not act".to_owned(),
            ),
            Self::Unlooked(said) => (
                StatusCode::SERVICE_UNAVAILABLE,
                format!("could not name the machine: {said}"),
            ),
            Self::SignIn => (
                StatusCode::UNAUTHORIZED,
                "sign in from the dashboard, or run this on the hub".to_owned(),
            ),
            Self::JoinCode => (
                StatusCode::UNAUTHORIZED,
                "a join from another machine needs a fresh code: open Add a machine in the dashboard and run the command it shows".to_owned(),
            ),
            Self::Origin(origin) => (
                StatusCode::FORBIDDEN,
                format!(
                    "a write from {origin} is refused: only the dashboard's own page may write"
                ),
            ),
            Self::AgentScope => (
                StatusCode::FORBIDDEN,
                "an agent reaches only its own workspace's room and task tools".to_owned(),
            ),
            Self::DelegateScope => (
                StatusCode::FORBIDDEN,
                "a delegate starts, steers, stops and reads its own Chat threads, and nothing else. \
                 The owner does the rest in the dashboard"
                    .to_owned(),
            ),
            // The dashboard reads this prefix (`web/src/api/errors.ts`).
            Self::ReadOnly => (
                StatusCode::FORBIDDEN,
                "this session is read-only: it reads the dashboard and changes nothing".to_owned(),
            ),
            Self::Verb { status, said } | Self::Unlogged { status, said } => (status, said),
        };
        tracing::warn!("refused: {said}");
        (status, said).into_response()
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use yantra_core::inventory::Fake;

    const ME: u64 = 1;
    /// The uid of the account `karigar`, which is not this machine's owner.
    const KARIGAR: u32 = 1001;

    fn caller(user: u64, tags: &[&str]) -> Caller {
        Caller {
            node: "nSOME000000011CNTRL".to_string(),
            user,
            tags: tags.iter().map(|tag| (*tag).to_string()).collect(),
        }
    }

    fn address(last: u8) -> IpAddr {
        IpAddr::from([100, 64, 0, last])
    }

    fn tailnet(entries: Vec<(IpAddr, Caller)>) -> Fake {
        Fake {
            machines: Vec::new(),
            addresses: Vec::new(),
            callers: entries.into_iter().collect::<BTreeMap<_, _>>(),
            owner: ME,
        }
    }

    fn mine(last: u8) -> Fake {
        tailnet(vec![(address(last), caller(ME, &[]))])
    }

    /// Bound to nothing, so no peer is ever ours and every test below reads the
    /// address exactly as ADR-0016 wrote it.
    fn direct(fake: Fake) -> Authoriser<Fake> {
        Authoriser::new(
            fake,
            &[],
            std::path::Path::new("yantrad.sock"),
            crate::passkey::Passkeys::trusting(),
        )
    }

    /// Bound to [`address(1)`], so that address is this machine.
    fn on_this_machine(fake: Fake) -> Authoriser<Fake> {
        Authoriser::new(
            fake,
            &[SocketAddr::new(address(1), 7717)],
            std::path::Path::new("/run/yantra/yantrad.sock"),
            crate::passkey::Passkeys::trusting(),
        )
    }

    fn tcp(at: IpAddr) -> Peer {
        Peer::from(SocketAddr::new(at, 61620))
    }

    /// `tailscaled` runs as root, so uid 0 on the socket is the `serve` hop.
    const SERVE: Peer = Peer::Unix(Some(0));

    fn daemon_account() -> Peer {
        Peer::Unix(Some(nix::unistd::geteuid().as_raw()))
    }

    fn forwarded(values: &[&str]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for value in values {
            headers.append(
                FORWARDED_FOR,
                value.parse().expect("a header value of ASCII"),
            );
        }
        headers
    }

    const CALLER_NODE: &str = "nSOME000000011CNTRL";

    fn on_the_tailnet(machines: &[(&str, &str, &[IpAddr])]) -> Fleet {
        let machines = machines
            .iter()
            .map(
                |(id, name, addresses)| yantra_core::inventory::MachineInfo {
                    id: (*id).to_owned(),
                    name: (*name).to_owned(),
                    dns_name: format!("{name}.tail.ts.net."),
                    os: yantra_core::inventory::Os::Ios,
                    online: true,
                    control_lost: false,
                    last_seen: None,
                    expired: false,
                    key_expires: None,
                    addresses: addresses.to_vec(),
                    ownership: yantra_core::inventory::Ownership::Yours,
                },
            )
            .collect();
        let fleet = Fleet::default();
        fleet
            .model
            .try_write()
            .expect("nothing else holds it")
            .machines = Some(Arc::new(yantra_core::snapshot::Reading::new(Ok(machines))));
        fleet
    }

    async fn ask_here(
        authoriser: Authoriser<Fake>,
        fleet: Fleet,
        peer: Peer,
        headers: &[&str],
    ) -> (StatusCode, serde_json::Value) {
        use axum::body::Body;
        use axum::http::Request;
        use tower::ServiceExt as _;

        let mut asked = Request::get("/here");
        for value in headers {
            asked = asked.header(FORWARDED_FOR, *value);
        }
        let mut asked = asked.body(Body::empty()).expect("a GET");
        asked.extensions_mut().insert(ConnectInfo(peer));
        let answer = router::<Fake, ()>(authoriser, fleet)
            .with_state(())
            .oneshot(asked)
            .await
            .expect("the router is infallible");
        let status = answer.status();
        let bytes = axum::body::to_bytes(answer.into_body(), 64 * 1024)
            .await
            .expect("in memory");
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null),
        )
    }

    #[tokio::test]
    async fn here_names_a_direct_peer() {
        let (status, body) = ask_here(
            direct(mine(2)),
            on_the_tailnet(&[(CALLER_NODE, "iphone", &[address(2)])]),
            tcp(address(2)),
            &[],
        )
        .await;

        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["machine"], "iphone");
    }

    #[tokio::test]
    async fn here_names_the_forwarded_caller_and_not_the_appliance() {
        let fleet = on_the_tailnet(&[(CALLER_NODE, "iphone", &[address(2)])]);
        let (_, body) = ask_here(on_this_machine(mine(2)), fleet, SERVE, &["100.64.0.2"]).await;

        assert_eq!(body["machine"], "iphone");
    }

    #[tokio::test]
    async fn here_names_the_caller_node_and_not_a_machine_that_holds_its_address() {
        let fleet = on_the_tailnet(&[
            ("n-impostor", "impostor", &[address(2)]),
            (CALLER_NODE, "iphone", &[address(9)]),
        ]);
        let (_, body) = ask_here(direct(mine(2)), fleet, tcp(address(2)), &[]).await;

        assert_eq!(body["machine"], "iphone");
    }

    #[tokio::test]
    async fn here_is_null_for_a_node_the_look_does_not_list() {
        let (status, body) = ask_here(
            direct(mine(2)),
            on_the_tailnet(&[("n-other", "laptop", &[address(2)])]),
            tcp(address(2)),
            &[],
        )
        .await;

        assert_eq!(status, StatusCode::OK);
        assert!(body["machine"].is_null(), "{body}");
    }

    #[tokio::test]
    async fn here_refuses_a_list_of_forwarded_addresses() {
        let (status, _) = ask_here(
            on_this_machine(mine(2)),
            on_the_tailnet(&[(CALLER_NODE, "iphone", &[address(2)])]),
            SERVE,
            &["100.64.0.2, 100.64.0.3"],
        )
        .await;

        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    }

    #[tokio::test]
    async fn here_refuses_a_node_that_is_not_yours() {
        let fake = tailnet(vec![(address(3), caller(ME + 1, &[]))]);
        let (status, _) = ask_here(
            direct(fake),
            on_the_tailnet(&[(CALLER_NODE, "iphone", &[address(3)])]),
            tcp(address(3)),
            &[],
        )
        .await;

        assert_eq!(status, StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn here_refuses_an_address_that_is_no_peer() {
        let (status, _) = ask_here(
            direct(tailnet(vec![])),
            on_the_tailnet(&[(CALLER_NODE, "iphone", &[address(2)])]),
            tcp(address(2)),
            &[],
        )
        .await;

        assert_eq!(status, StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn here_is_503_before_the_first_tailnet_look() {
        let (status, _) = ask_here(direct(mine(2)), Fleet::default(), tcp(address(2)), &[]).await;

        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    }

    #[tokio::test]
    async fn here_is_503_when_the_tailnet_look_failed() {
        let fleet = Fleet::default();
        fleet
            .model
            .try_write()
            .expect("nothing else holds it")
            .machines = Some(Arc::new(yantra_core::snapshot::Reading::new(Err(
            inventory::Error::Command {
                stderr: "failed to connect to local tailscaled".to_owned(),
            },
        ))));
        let (status, _) = ask_here(direct(mine(2)), fleet, tcp(address(2)), &[]).await;

        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    }

    fn signed_in(fake: Fake, bound: &[SocketAddr]) -> (Authoriser<Fake>, HeaderMap) {
        let passkeys = Passkeys::memory();
        let (_, token, _) = crate::passkey::tests::enrolled(&passkeys, "iPhone");
        let mut headers = HeaderMap::new();
        headers.insert(
            axum::http::header::COOKIE,
            format!("{}={token}", passkey::COOKIE)
                .parse()
                .expect("ASCII"),
        );
        let authoriser = Authoriser::new(
            fake,
            bound,
            std::path::Path::new("/run/yantra/yantrad.sock"),
            passkeys,
        );
        (authoriser, headers)
    }

    /// ADR-0044 decision 5: the owner's node with no cookie is 401, and with
    /// one it is the owner.
    #[tokio::test]
    async fn the_owners_node_needs_a_live_cookie() {
        let (authoriser, cookie) = signed_in(mine(2), &[]);

        let refused = allowed(&authoriser, &tcp(address(2)), &HeaderMap::new())
            .await
            .expect_err("no cookie");
        assert!(matches!(refused, Refused::SignIn), "{refused:?}");
        assert_eq!(refused.into_response().status(), StatusCode::UNAUTHORIZED);

        let caller = allowed(&authoriser, &tcp(address(2)), &cookie).await;
        assert!(caller.is_ok(), "{caller:?}");
    }

    /// A cookie names the person, and it does not make a stranger's node theirs.
    #[tokio::test]
    async fn a_live_cookie_from_someone_elses_node_is_still_refused() {
        let fake = tailnet(vec![(address(3), caller(ME + 1, &[]))]);
        let (authoriser, cookie) = signed_in(fake, &[]);

        let refused = allowed(&authoriser, &tcp(address(3)), &cookie)
            .await
            .expect_err("not this owner");
        assert!(matches!(refused, Refused::NotYours(_)), "{refused:?}");
    }

    /// The one change to ADR-0042 decision 3: `serve` forwarding this
    /// machine's own address passes with a live cookie, and only with one.
    #[tokio::test]
    async fn the_serve_hop_from_this_machine_passes_only_with_a_cookie() {
        let fake = tailnet(vec![(address(1), caller(ME, &[]))]);
        let (authoriser, mut cookie) = signed_in(fake, &[SocketAddr::new(address(1), 7717)]);
        cookie.insert(FORWARDED_FOR, "100.64.0.1".parse().expect("ASCII"));

        assert!(allowed(&authoriser, &SERVE, &cookie).await.is_ok());

        let refused = allowed(&authoriser, &SERVE, &forwarded(&["100.64.0.1"]))
            .await
            .expect_err("no cookie");
        assert!(matches!(refused, Refused::SignIn), "{refused:?}");
    }

    /// The proxy account `YANTRA_PROXY_ACCOUNT` names passes the same gate as `serve`.
    #[tokio::test]
    async fn the_proxy_account_needs_a_cookie_as_serve_does() {
        let fake = tailnet(vec![(address(2), caller(ME, &[]))]);
        let (authoriser, mut cookie) = signed_in(fake, &[SocketAddr::new(address(1), 7717)]);
        let authoriser = authoriser.proxied_by(Some(4242));
        let proxy = Peer::Unix(Some(4242));
        cookie.insert(FORWARDED_FOR, "100.64.0.2".parse().expect("ASCII"));

        assert!(allowed(&authoriser, &proxy, &cookie).await.is_ok());

        let refused = allowed(&authoriser, &proxy, &forwarded(&["100.64.0.2"]))
            .await
            .expect_err("no cookie");
        assert!(matches!(refused, Refused::SignIn), "{refused:?}");
    }

    /// This machine is `hub` on the tailnet, at [`address(1)`].
    fn hub_fleet() -> Fleet {
        Fleet {
            facts: join_fleet(std::path::Path::new("")).facts,
            ..on_the_tailnet(&[(CALLER_NODE, "hub", &[address(1)])])
        }
    }

    async fn write_from(gate: &Gate<Fake>, origin: &str) -> Result<(), Refused> {
        let mut headers = HeaderMap::new();
        headers.insert(axum::http::header::ORIGIN, origin.parse().expect("ASCII"));
        let method = axum::http::Method::POST;
        passes(
            gate,
            &method,
            "/workspaces",
            &headers,
            Some(daemon_account()),
        )
        .await
    }

    const MAGIC: &str = "https://hub.tail.ts.net:8443";

    /// With no `YANTRA_ORIGIN`, the dashboard's origin is the MagicDNS one.
    #[tokio::test]
    async fn with_no_origin_set_the_magicdns_origin_is_the_dashboard() {
        let gate = Gate {
            authoriser: on_this_machine(mine(1)),
            fleet: hub_fleet(),
        };

        assert_eq!(
            dashboard_origin(&gate.authoriser, &gate.fleet)
                .await
                .as_deref(),
            Some(MAGIC)
        );
        assert!(write_from(&gate, MAGIC).await.is_ok());
        let refused = write_from(&gate, "https://yantra.cloudx.run")
            .await
            .expect_err("not the dashboard");
        assert!(matches!(refused, Refused::Origin(_)), "{refused:?}");
    }

    /// The 2026-11-12 amendment: a configured origin is the only one a write may name.
    #[tokio::test]
    async fn a_configured_origin_refuses_a_write_from_the_magicdns_origin() {
        let own = "https://yantra.cloudx.run";
        let gate = Gate {
            authoriser: on_this_machine(mine(1)).served_at(Some(own.to_owned())),
            fleet: hub_fleet(),
        };

        assert_eq!(
            dashboard_origin(&gate.authoriser, &gate.fleet)
                .await
                .as_deref(),
            Some(own)
        );
        assert!(write_from(&gate, own).await.is_ok());
        let refused = write_from(&gate, MAGIC).await.expect_err("one origin");
        assert!(matches!(refused, Refused::Origin(_)), "{refused:?}");
    }

    /// Decision 10: the socket's owner needs no cookie, and another account
    /// on it is refused with one.
    #[tokio::test]
    async fn the_socket_owner_needs_no_cookie_and_another_account_gets_none() {
        let (authoriser, cookie) = signed_in(mine(1), &[SocketAddr::new(address(1), 7717)]);

        assert!(
            allowed(&authoriser, &daemon_account(), &HeaderMap::new())
                .await
                .is_ok()
        );

        let hop = Hop::Other("karigar".to_owned(), KARIGAR);
        let refused = authoriser.decide(&hop, &cookie).await.expect_err("karigar");
        assert!(matches!(refused, Refused::Account(Some(_))), "{refused:?}");
    }

    /// A store with one passkey and a delegation for `account`, whose uid is `uid`.
    fn lending(account: &str, uid: u32) -> (Passkeys, passkey::Delegation) {
        let passkeys = Passkeys::memory();
        let (mut soft, ..) = passkey::tests::enrolled(&passkeys, "iPhone");
        let terms = passkey::tests::terms(account, &["web"]);
        let made = passkey::tests::delegated(&passkeys, &mut soft, &terms, uid);
        (passkeys, made)
    }

    /// ADR-0049 decision 2: the uid on the socket is the proof, while a live
    /// row names it and the account it resolves to.
    #[tokio::test]
    async fn an_account_with_a_live_delegation_is_a_delegate_and_this_machine_is_its_caller() {
        let (passkeys, made) = lending("karigar", KARIGAR);
        let bound = [SocketAddr::new(address(1), 7717)];
        let authoriser =
            Authoriser::new(mine(1), &bound, std::path::Path::new("s"), passkeys.clone());
        let none = HeaderMap::new();
        let karigar = Hop::Other("karigar".to_owned(), KARIGAR);

        let who = authoriser.decide(&karigar, &none).await;
        assert!(
            matches!(&who, Ok(Who::Delegate { caller, delegation })
                if *delegation == made && caller.user == ME),
            "{who:?}"
        );

        for (hop, why) in [
            (
                Hop::Other("karigar".to_owned(), KARIGAR + 1),
                "another uid with the same name",
            ),
            (
                Hop::Other("deploy".to_owned(), KARIGAR),
                "the uid names another account now",
            ),
        ] {
            let refused = authoriser.decide(&hop, &none).await.expect_err(why);
            assert!(matches!(refused, Refused::Account(Some(_))), "{why}");
        }

        passkeys.revoke_delegation("karigar").expect("in memory");
        let refused = authoriser
            .decide(&karigar, &none)
            .await
            .expect_err("revoked");
        assert!(matches!(refused, Refused::Account(Some(_))), "{refused:?}");
    }

    /// ADR-0049 decision 2: a delegation opens no TCP door. A request from the
    /// hub's own address is refused as before, and the refusal names the socket.
    #[tokio::test]
    async fn the_hubs_own_address_is_refused_on_tcp_with_a_delegation() {
        let (passkeys, _) = lending("karigar", KARIGAR);
        let bound = [SocketAddr::new(address(1), 7717)];
        let authoriser = Authoriser::new(mine(1), &bound, std::path::Path::new("s"), passkeys);

        let refused = identify(&authoriser, &tcp(address(1)), &HeaderMap::new())
            .await
            .expect_err("any account here could have sent it");

        assert!(matches!(refused, Refused::OwnAddress(_)), "{refused:?}");
    }

    /// An account of this machine that is not the daemon's and is in no
    /// `yantra` group, for a test that needs a real peer uid.
    fn nobody() -> (String, u32) {
        let user = User::from_name("nobody")
            .ok()
            .flatten()
            .expect("this machine has the account nobody");
        (user.name, user.uid.as_raw())
    }

    /// ADR-0049 decision 14: every check of a caller refuses a delegate, and
    /// the gate passes it on the delegated routes alone, with no upgrade.
    #[tokio::test]
    async fn a_delegate_passes_no_owner_check_and_the_gate_opens_only_the_delegated_routes() {
        use axum::http::Method;

        let (name, uid) = nobody();
        let (passkeys, _) = lending(&name, uid);
        let bound = [SocketAddr::new(address(1), 7717)];
        let authoriser = Authoriser::new(mine(1), &bound, std::path::Path::new("s"), passkeys);
        let (peer, none) = (Peer::Unix(Some(uid)), HeaderMap::new());

        let who = identify(&authoriser, &peer, &none).await;
        assert!(matches!(who, Ok(Who::Delegate { .. })), "{who:?}");
        for (check, refused) in [
            (
                "allowed",
                allowed(&authoriser, &peer, &none).await.map(drop),
            ),
            (
                "reading",
                reading(&authoriser, &peer, &none).await.map(drop),
            ),
            (
                "allowed_socket",
                allowed_socket(&authoriser, &peer, &none).await.map(drop),
            ),
            (
                "signed_in_socket",
                signed_in_socket(&authoriser, &peer, &none).await.map(drop),
            ),
        ] {
            assert!(
                matches!(refused, Err(Refused::DelegateScope)),
                "{check}: {refused:?}"
            );
        }
        assert_eq!(
            Refused::DelegateScope.into_response().status(),
            StatusCode::FORBIDDEN
        );

        let gate = Gate {
            authoriser,
            fleet: Fleet::default(),
        };
        let through = |method: Method, path: &'static str, headers: HeaderMap| {
            let gate = &gate;
            async move { passes(gate, &method, path, &headers, Some(peer)).await }
        };
        assert!(
            through(Method::GET, "/delegated", none.clone())
                .await
                .is_ok()
        );
        assert!(
            through(Method::POST, "/delegated/threads", none.clone())
                .await
                .is_ok()
        );
        for (method, path) in [
            (Method::GET, "/workspaces"),
            (Method::GET, "/delegations"),
            (Method::POST, "/passkey/code"),
            (Method::GET, "/about/more"),
        ] {
            let refused = through(method.clone(), path, none.clone()).await;
            assert!(
                matches!(refused, Err(Refused::DelegateScope)),
                "{method} {path}: {refused:?}"
            );
        }
        let mut upgrade = HeaderMap::new();
        upgrade.insert(
            axum::http::header::UPGRADE,
            "websocket".parse().expect("ASCII"),
        );
        let refused = through(Method::GET, "/delegated", upgrade).await;
        assert!(
            matches!(refused, Err(Refused::DelegateScope)),
            "{refused:?}"
        );
    }

    /// ADR-0049 decision 2: an account that holds more than a delegation
    /// lends takes none. The `yantra` group's case is `classify`'s.
    #[test]
    fn root_the_daemons_account_and_the_proxy_account_take_no_delegation() {
        let (name, uid) = nobody();
        let me = User::from_uid(nix::unistd::geteuid())
            .ok()
            .flatten()
            .expect("this account has a name")
            .name;
        let authoriser = on_this_machine(mine(1));
        let status =
            |authoriser: &Authoriser<Fake>, account: &str| match authoriser.delegable(account) {
                Ok(_) => None,
                Err(refused) => Some(refused.into_response().status()),
            };

        assert_eq!(authoriser.delegable(&name).ok(), Some(uid));
        assert_eq!(status(&authoriser, "root"), Some(StatusCode::BAD_REQUEST));
        assert_eq!(status(&authoriser, &me), Some(StatusCode::BAD_REQUEST));
        assert_eq!(
            status(&authoriser, "no-such-account-here"),
            Some(StatusCode::NOT_FOUND)
        );
        let proxied = authoriser.proxied_by(Some(uid));
        assert_eq!(status(&proxied, &name), Some(StatusCode::BAD_REQUEST));
    }

    /// Every `(method, path)` that the routers under `/api` declare, read
    /// from their sources: each `.route("…", …)` before the file's tests.
    fn declared() -> Vec<(String, String)> {
        let sources = [
            include_str!("api.rs"),
            include_str!("carry.rs"),
            include_str!("chat.rs"),
            include_str!("delegation.rs"),
            include_str!("dictate.rs"),
            include_str!("guest.rs"),
            include_str!("layout.rs"),
            include_str!("mcp.rs"),
            include_str!("mic.rs"),
            include_str!("passkey.rs"),
            include_str!("placement.rs"),
            include_str!("push.rs"),
            include_str!("tasks.rs"),
            include_str!("terminal.rs"),
            include_str!("write.rs"),
        ];
        let mut found = Vec::new();
        for source in sources {
            let routers = source.split("mod tests {").next().unwrap_or(source);
            for call in routers.split(".route(").skip(1) {
                // The call's own text, up to the bracket that closes it.
                let mut depth = 1usize;
                let end = call.find(|c| {
                    depth = match c {
                        '(' => depth + 1,
                        ')' => depth - 1,
                        _ => depth,
                    };
                    depth == 0
                });
                let call = &call[..end.expect("a route call closes")];
                let mut quoted = call.split('"');
                let (Some(_), Some(path), Some(_)) = (quoted.next(), quoted.next(), quoted.next())
                else {
                    panic!("a route with no path: {call}");
                };
                let handlers = &call[call.find(',').expect("a path and its handlers")..];
                for method in ["get", "post", "put", "patch", "delete"] {
                    let names = handlers
                        .match_indices(&format!("{method}("))
                        .any(|(at, _)| {
                            let before = handlers[..at].chars().next_back();
                            !before.is_some_and(|c| c.is_alphanumeric() || c == '_')
                        });
                    if names {
                        found.push((method.to_uppercase(), path.to_owned()));
                    }
                }
            }
        }
        // The one route in these files that is not under `/api`: the join script.
        found.retain(|route| *route != ("GET".to_owned(), "/join".to_owned()));
        found
    }

    /// ADR-0049 decision 14: the table holds every route, so a new route is
    /// decided for a delegate before it ships.
    #[test]
    fn the_route_table_holds_every_api_route_and_no_other() {
        use crate::routes::ROUTES;

        let declared = declared();
        assert!(declared.len() > 100, "the sources were read: {declared:?}");
        for (method, path) in &declared {
            assert!(
                ROUTES.iter().any(|(m, p, _)| m == method && p == path),
                "{method} {path} is not in tests/common/routes.rs: add it there, and say whether a delegate reaches it"
            );
        }
        for (method, path, _) in ROUTES {
            assert!(
                declared.iter().any(|(m, p)| m == method && p == path),
                "{method} {path} is in tests/common/routes.rs and no router declares it"
            );
        }
    }

    #[test]
    fn the_gate_opens_exactly_the_tables_lent_routes_to_a_delegate() {
        use crate::routes::{ROUTES, Reach, sample};

        for (method, path, reach) in ROUTES {
            let method: axum::http::Method = method.parse().expect("a method");
            assert_eq!(
                delegate_may(&method, &sample(path)),
                *reach == Reach::Lent,
                "{method} {path}"
            );
        }
        // `Open` is the gate's own short list, less the step that asks `allowed`.
        let open: Vec<_> = ROUTES
            .iter()
            .filter(|route| route.2 == Reach::Open)
            .collect();
        assert_eq!(
            open,
            [
                &("GET", "/about", Reach::Open),
                &("POST", "/join", Reach::Open)
            ]
        );
    }

    #[test]
    fn a_delegate_may_use_the_delegated_routes_and_nothing_else() {
        use axum::http::Method;

        for (method, path) in [
            (Method::GET, "/delegated"),
            (Method::GET, "/delegated/threads"),
            (Method::POST, "/delegated/threads"),
            (Method::GET, "/delegated/threads/0a1b"),
            (Method::POST, "/delegated/threads/0a1b/prompt"),
            (Method::POST, "/delegated/threads/0a1b/stop"),
            (Method::GET, "/delegated/threads/0a1b/wait"),
        ] {
            assert!(delegate_may(&method, path), "{method} {path}");
        }
        for (method, path) in [
            (Method::POST, "/delegated"),
            (Method::DELETE, "/delegated/threads/0a1b"),
            (Method::GET, "/delegated/threads/0a1b/prompt"),
            (Method::POST, "/delegated/threads/0a1b/answer"),
            (Method::POST, "/delegated/threads/0a1b/prompt/x"),
            (Method::GET, "/delegations"),
            (Method::DELETE, "/delegations/karigar"),
            (Method::POST, "/delegations/approve/start"),
            (Method::GET, "/delegatedx"),
            (Method::GET, "/workspaces/web/chat"),
            (Method::POST, "/mcp"),
            (Method::POST, "/tasks"),
            (Method::POST, "/join"),
        ] {
            assert!(!delegate_may(&method, path), "{method} {path}");
        }
    }

    /// The dashboard and `join.sh` read the first sentence, and the second
    /// says where a delegation comes from (ADR-0049 decision 14).
    #[tokio::test]
    async fn another_accounts_refusal_names_the_delegations_section() {
        let refused = Refused::Account(Some("karigar".to_owned())).into_response();

        assert_eq!(refused.status(), StatusCode::FORBIDDEN);
        let body = axum::body::to_bytes(refused.into_body(), 4096)
            .await
            .expect("in memory");
        let said = String::from_utf8_lossy(&body);
        assert!(said.contains("may only join itself"), "{said}");
        assert!(said.contains("Settings, Delegations"), "{said}");
    }

    /// Decision 12: an agent token is an agent, and [`allowed`] refuses it.
    #[tokio::test]
    async fn an_agent_token_is_an_agent_and_never_the_owner() {
        let passkeys = Passkeys::memory();
        let minted = passkeys.mint_agent("web");
        let authoriser = Authoriser::new(mine(2), &[], std::path::Path::new("s"), passkeys);
        let mut headers = HeaderMap::new();
        headers.insert(
            axum::http::header::AUTHORIZATION,
            format!("Bearer {}", minted.token).parse().expect("ASCII"),
        );

        let who = identify(&authoriser, &tcp(address(2)), &headers).await;
        assert!(
            matches!(&who, Ok(Who::Agent { workspace, .. }) if workspace == "web"),
            "{who:?}"
        );
        let refused = allowed(&authoriser, &tcp(address(2)), &headers)
            .await
            .expect_err("an agent");
        assert_eq!(refused.into_response().status(), StatusCode::FORBIDDEN);
    }

    #[test]
    fn an_agent_may_use_the_room_and_task_routes_and_nothing_else() {
        use axum::http::Method;

        for (method, path) in [
            (Method::POST, "/mcp"),
            (Method::POST, "/tasks"),
            (Method::GET, "/tasks/t1"),
            (Method::GET, "/tasks/t1/wait"),
            (Method::POST, "/rooms/r1/messages"),
        ] {
            assert!(agent_may(&method, path), "{method} {path}");
        }
        for (method, path) in [
            (Method::POST, "/rooms/r1/resume"),
            (Method::GET, "/rooms"),
            (Method::GET, "/rooms/r1"),
            (Method::DELETE, "/rooms/r1"),
            (Method::GET, "/workspaces"),
            (Method::POST, "/workspaces/web/up"),
            (Method::GET, "/passkey"),
            (Method::POST, "/passkey/code"),
            (Method::GET, "/repos"),
        ] {
            assert!(!agent_may(&method, path), "{method} {path}");
        }
    }

    const CEREMONIES: [&str; 4] = [
        "/passkey/register/start",
        "/passkey/register/finish",
        "/passkey/login/start",
        "/passkey/login/finish",
    ];

    #[test]
    fn only_about_and_the_join_skip_the_gate() {
        use axum::http::Method;

        assert!(unchecked(&Method::GET, "/about"));
        assert!(unchecked(&Method::POST, "/join"));
        assert!(
            !unchecked(&Method::GET, "/join"),
            "GET /join is outside /api"
        );
        assert!(!unchecked(&Method::POST, "/passkey/code"));
        assert!(!unchecked(&Method::POST, "/about"));
        for path in CEREMONIES {
            assert!(!unchecked(&Method::POST, path), "{path}");
            assert!(ceremony(&Method::POST, path), "{path}");
            assert!(!ceremony(&Method::GET, path), "{path}");
        }
        assert!(!ceremony(&Method::POST, "/passkey/code"));
    }

    /// No cookie, and no trusting store: the store in [`direct`] passes every
    /// request, so these build their own.
    fn signed_out(fake: Fake, bound: &[SocketAddr]) -> Authoriser<Fake> {
        Authoriser::new(
            fake,
            bound,
            std::path::Path::new("/run/yantra/yantrad.sock"),
            Passkeys::memory(),
        )
    }

    /// ADR-0044 decision 8, amended 2026-11-12: the owner's own node starts a
    /// ceremony with no cookie, and the gate asks nothing else of it.
    #[tokio::test]
    async fn the_owners_node_reaches_a_ceremony_with_no_cookie() {
        let gate = Gate {
            authoriser: signed_out(mine(2), &[]),
            fleet: Fleet::default(),
        };
        let post = axum::http::Method::POST;

        let caller = owner_node(&gate.authoriser, &tcp(address(2)), &HeaderMap::new()).await;
        assert!(caller.is_ok(), "{caller:?}");
        for path in CEREMONIES {
            let passed = passes(&gate, &post, path, &HeaderMap::new(), Some(tcp(address(2)))).await;
            assert!(passed.is_ok(), "{path}: {passed:?}");
        }
        let other = passes(
            &gate,
            &post,
            "/passkey/code",
            &HeaderMap::new(),
            Some(tcp(address(2))),
        )
        .await;
        assert!(matches!(other, Err(Refused::SignIn)), "{other:?}");
    }

    #[tokio::test]
    async fn a_caller_that_is_not_the_owners_node_reaches_no_ceremony() {
        let fake = tailnet(vec![
            (address(3), caller(ME + 1, &[])),
            (address(4), caller(ME, &["tag:ci"])),
        ]);
        let authoriser = signed_out(fake, &[]);
        let refusal = async |last| {
            owner_node(&authoriser, &tcp(address(last)), &HeaderMap::new())
                .await
                .expect_err("not the owner's node")
        };

        let (nobody, theirs, tagged) = (refusal(9).await, refusal(3).await, refusal(4).await);
        assert!(matches!(nobody, Refused::NotAPeer(_)), "{nobody:?}");
        assert!(matches!(theirs, Refused::NotYours(_)), "{theirs:?}");
        assert!(matches!(tagged, Refused::Tagged(_)), "{tagged:?}");
        for refused in [nobody, theirs, tagged] {
            assert_eq!(refused.into_response().status(), StatusCode::FORBIDDEN);
        }
    }

    /// The owner on the hub signs in through `serve`, which forwards this
    /// machine's own address. Any other way in from this machine stays shut
    /// (ADR-0042).
    #[tokio::test]
    async fn a_ceremony_from_this_machine_comes_through_serve_or_the_owners_account() {
        let authoriser = signed_out(mine(1), &[SocketAddr::new(address(1), 7717)]);

        let served = owner_node(&authoriser, &SERVE, &forwarded(&["100.64.0.1"])).await;
        assert!(served.is_ok(), "{served:?}");

        let direct = owner_node(&authoriser, &tcp(address(1)), &HeaderMap::new())
            .await
            .expect_err("any account here could have opened it");
        assert!(matches!(direct, Refused::OwnAddress(_)), "{direct:?}");
        assert_eq!(direct.into_response().status(), StatusCode::FORBIDDEN);

        let karigar = authoriser
            .judge(
                &Hop::Other("karigar".to_owned(), KARIGAR),
                &HeaderMap::new(),
                true,
            )
            .await
            .expect_err("another account on the socket");
        assert!(matches!(karigar, Refused::Account(Some(_))), "{karigar:?}");
        assert_eq!(karigar.into_response().status(), StatusCode::FORBIDDEN);

        let unnamed = owner_node(&authoriser, &Peer::Unix(None), &HeaderMap::new())
            .await
            .expect_err("no credentials");
        assert!(matches!(unnamed, Refused::Account(None)), "{unnamed:?}");
    }

    #[tokio::test]
    async fn this_owners_untagged_node_is_allowed() {
        let fake = tailnet(vec![(address(2), caller(ME, &[]))]);

        let allowed = allowed(&direct(fake), &tcp(address(2)), &HeaderMap::new())
            .await
            .expect("my own node");

        assert_eq!(allowed.user, ME);
    }

    /// The case that made ADR-0016 worth writing: a node on the tailnet that
    /// the bind address admits and the owner never added.
    #[tokio::test]
    async fn a_node_belonging_to_someone_else_is_refused() {
        let fake = tailnet(vec![(address(3), caller(ME + 1, &[]))]);

        let refused = allowed(&direct(fake), &tcp(address(3)), &HeaderMap::new())
            .await
            .expect_err("not this owner");

        assert!(matches!(refused, Refused::NotYours(_)), "{refused:?}");
        assert_eq!(refused.into_response().status(), StatusCode::FORBIDDEN);
    }

    /// Tags beat ownership: a tagged node is *owned* by the tailnet, so the
    /// user check alone would let a CI runner through.
    #[tokio::test]
    async fn a_tagged_node_is_refused_even_though_the_owner_matches() {
        let fake = tailnet(vec![(address(4), caller(ME, &["tag:ci"]))]);

        let refused = allowed(&direct(fake), &tcp(address(4)), &HeaderMap::new())
            .await
            .expect_err("tagged");

        assert!(matches!(refused, Refused::Tagged(_)), "{refused:?}");
    }

    #[tokio::test]
    async fn an_address_belonging_to_no_peer_is_refused() {
        let refused = allowed(
            &direct(tailnet(vec![])),
            &tcp(address(9)),
            &HeaderMap::new(),
        )
        .await
        .expect_err("nobody holds it");

        assert!(matches!(refused, Refused::NotAPeer(_)), "{refused:?}");
        assert_eq!(refused.into_response().status(), StatusCode::FORBIDDEN);
    }

    /// Fails closed, and says 503 rather than 403 — nothing was decided about
    /// the caller, so refusing *them* would be a lie about which thing broke.
    #[tokio::test]
    async fn a_tailscale_that_cannot_answer_refuses_and_does_not_blame_the_caller() {
        struct Down;
        impl Inventory for Down {
            async fn machines(
                &self,
            ) -> Result<Vec<yantra_core::inventory::MachineInfo>, inventory::Error> {
                unreachable!("authorisation does not list machines")
            }
            async fn addresses(&self) -> Result<Vec<IpAddr>, inventory::Error> {
                unreachable!("authorisation does not ask for addresses")
            }
            async fn whois(&self, _address: IpAddr) -> Result<Option<Caller>, inventory::Error> {
                Err(inventory::Error::Whois {
                    stderr: "failed to connect to local tailscaled".to_string(),
                })
            }
            async fn owner(&self) -> Result<u64, inventory::Error> {
                unreachable!("it never gets this far")
            }
        }

        let refused = allowed(
            &Authoriser::new(
                Down,
                &[],
                std::path::Path::new("yantrad.sock"),
                crate::passkey::Passkeys::trusting(),
            ),
            &tcp(address(2)),
            &HeaderMap::new(),
        )
        .await
        .expect_err("cannot ask");

        assert!(matches!(refused, Refused::CannotAsk(_)), "{refused:?}");
        assert_eq!(
            refused.into_response().status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
    }

    /// ADR-0042 §5, the hole with no header at all: this machine's own
    /// address over TCP is any account here, so it is refused, and the refusal
    /// names the socket and the `serve` command.
    #[tokio::test]
    async fn this_machines_own_address_over_tcp_is_refused_with_a_forged_header_and_without() {
        let fake = || {
            tailnet(vec![
                (address(1), caller(ME, &[])),
                (address(2), caller(ME, &[])),
            ])
        };
        for headers in [HeaderMap::new(), forwarded(&["100.64.0.2"])] {
            let refused = allowed(&on_this_machine(fake()), &tcp(address(1)), &headers)
                .await
                .expect_err("any account here could have sent it");

            assert!(matches!(refused, Refused::OwnAddress(_)), "{refused:?}");
            let answer = refused.into_response();
            assert_eq!(answer.status(), StatusCode::FORBIDDEN);
            let said = axum::body::to_bytes(answer.into_body(), 4096)
                .await
                .expect("in memory");
            let said = String::from_utf8_lossy(&said);
            assert!(
                said.contains("curl --unix-socket /run/yantra/yantrad.sock"),
                "{said}"
            );
            assert!(
                said.contains("tailscale serve --bg --https=8443 unix:/run/yantra/yantrad.sock"),
                "{said}"
            );
        }
    }

    /// ADR-0042 §4: TCP never reads the header, so a tagged node cannot
    /// launder itself through one.
    #[tokio::test]
    async fn a_header_on_tcp_is_never_read() {
        let fake = tailnet(vec![
            (address(2), caller(ME, &[])),
            (address(4), caller(ME, &["tag:ci"])),
        ]);

        let refused = allowed(
            &on_this_machine(fake),
            &tcp(address(4)),
            &forwarded(&["100.64.0.2"]),
        )
        .await
        .expect_err("the peer is the caller here");

        assert!(matches!(refused, Refused::Tagged(_)), "{refused:?}");
    }

    /// ADR-0042 §3: on the `serve` hop an absent header names nobody, and this
    /// machine's own address names an account nobody knows.
    #[tokio::test]
    async fn the_serve_hop_with_no_header_or_this_machines_address_is_refused() {
        let fake = || tailnet(vec![(address(1), caller(ME, &[]))]);
        for headers in [HeaderMap::new(), forwarded(&["100.64.0.1"])] {
            let refused = allowed(&on_this_machine(fake()), &SERVE, &headers)
                .await
                .expect_err("not proved");

            assert!(matches!(refused, Refused::Hop(_)), "{refused:?}");
            assert_eq!(refused.into_response().status(), StatusCode::FORBIDDEN);
        }
    }

    /// **The request through `serve` that still writes**, and the predicate
    /// judging the forwarded address rather than the hop.
    #[tokio::test]
    async fn the_serve_hop_names_the_phone_it_forwarded() {
        let fake = || {
            tailnet(vec![
                (address(1), caller(ME, &[])),
                (address(2), caller(ME, &[])),
                (address(4), caller(ME, &["tag:ci"])),
            ])
        };

        let phone = allowed(
            &on_this_machine(fake()),
            &SERVE,
            &forwarded(&["100.64.0.2"]),
        )
        .await
        .expect("the owner's phone");
        assert_eq!(phone.user, ME);

        let tagged = allowed(
            &on_this_machine(fake()),
            &SERVE,
            &forwarded(&["100.64.0.4"]),
        )
        .await
        .expect_err("tagged");
        assert!(matches!(tagged, Refused::Tagged(_)), "{tagged:?}");

        let stranger = allowed(
            &on_this_machine(fake()),
            &SERVE,
            &forwarded(&["100.64.0.9"]),
        )
        .await
        .expect_err("nobody holds it");
        assert!(
            matches!(stranger, Refused::NotAPeer(judged) if judged == address(9)),
            "{stranger:?}"
        );
    }

    /// The account `YANTRA_PROXY_ACCOUNT` names, such as `caddy`.
    const PROXY: u32 = 4242;

    /// ADR-0042, amended 2026-11-11: the named proxy account gets exactly uid
    /// 0's rules, and nothing more.
    #[tokio::test]
    async fn the_proxy_account_names_the_phone_it_forwarded() {
        let fake = || {
            tailnet(vec![
                (address(1), caller(ME, &[])),
                (address(2), caller(ME, &[])),
            ])
        };
        let proxied = || on_this_machine(fake()).proxied_by(Some(PROXY));

        let phone = allowed(
            &proxied(),
            &Peer::Unix(Some(PROXY)),
            &forwarded(&["100.64.0.2"]),
        )
        .await
        .expect("the owner's phone");
        assert_eq!(phone.user, ME);

        for headers in [HeaderMap::new(), forwarded(&["100.64.0.1"])] {
            let refused = allowed(&proxied(), &Peer::Unix(Some(PROXY)), &headers)
                .await
                .expect_err("not proved");
            assert!(matches!(refused, Refused::Hop(_)), "{refused:?}");
            assert_eq!(refused.into_response().status(), StatusCode::FORBIDDEN);
        }
    }

    #[tokio::test]
    async fn an_account_not_named_as_the_proxy_is_not_the_serve_hop() {
        let fake = tailnet(vec![
            (address(1), caller(ME, &[])),
            (address(2), caller(ME, &[])),
        ]);

        let refused = allowed(
            &on_this_machine(fake),
            &Peer::Unix(Some(PROXY)),
            &forwarded(&["100.64.0.2"]),
        )
        .await
        .expect_err("not a proxy");

        assert!(matches!(refused, Refused::Account(_)), "{refused:?}");
    }

    /// The join script reports on the socket only when no proxy fetched it.
    #[test]
    fn is_proxy_names_uid_0_and_the_proxy_account_only() {
        let authoriser = on_this_machine(tailnet(vec![])).proxied_by(Some(PROXY));

        assert!(authoriser.is_proxy(&SERVE));
        assert!(authoriser.is_proxy(&Peer::Unix(Some(PROXY))));
        assert!(!authoriser.is_proxy(&daemon_account()));
        assert!(!authoriser.is_proxy(&Peer::Unix(Some(PROXY + 1))));
        assert!(!authoriser.is_proxy(&Peer::Unix(None)));
        assert!(!authoriser.is_proxy(&tcp(address(2))));
    }

    #[test]
    fn a_proxy_account_that_is_unset_empty_or_unknown_trusts_nobody() {
        assert_eq!(proxy_account(None), None);
        assert_eq!(proxy_account(Some("")), None);
        assert_eq!(proxy_account(Some("root")), Some(0));
        assert_eq!(proxy_account(Some("no-such-yantra-proxy-account")), None);
    }

    /// ADR-0017 §3, kept for the `serve` hop: a list, a second line or a value
    /// that is not an address means something unmeasured is in the path —
    /// refused rather than repaired, and **not** by taking one entry of a list.
    #[tokio::test]
    async fn a_forwarded_header_that_is_not_one_address_is_refused() {
        let fleet = || {
            tailnet(vec![
                (address(1), caller(ME, &[])),
                (address(2), caller(ME, &[])),
            ])
        };

        for header in [
            forwarded(&["100.64.0.2, 100.64.0.9"]),
            forwarded(&["100.64.0.2", "100.64.0.9"]),
            forwarded(&[""]),
            forwarded(&["cachyos-g14"]),
        ] {
            let refused = allowed(&on_this_machine(fleet()), &SERVE, &header)
                .await
                .expect_err("one address or refuse");

            assert!(matches!(refused, Refused::Forwarded(_)), "{refused:?}");
            assert_eq!(
                refused.into_response().status(),
                StatusCode::SERVICE_UNAVAILABLE,
                "the caller did not write this header, so refusing them names the wrong thing"
            );
        }
    }

    /// The daemon's own account is this machine, and its header is not read:
    /// here it names a tagged node, which would be refused.
    #[tokio::test]
    async fn the_daemons_own_account_is_this_machine_whatever_it_forwards() {
        let fake = tailnet(vec![
            (address(1), caller(ME, &[])),
            (address(4), caller(ME, &["tag:ci"])),
        ]);

        let owner = allowed(
            &on_this_machine(fake),
            &daemon_account(),
            &forwarded(&["100.64.0.4"]),
        )
        .await
        .expect("this machine");

        assert_eq!(owner.user, ME);
    }

    #[test]
    fn a_member_of_the_yantra_group_is_this_machine_and_anyone_else_is_named() {
        let group = Group {
            name: GROUP.to_owned(),
            passwd: std::ffi::CString::default(),
            gid: Gid::from_raw(900),
            mem: vec!["alice".to_owned()],
        };

        assert_eq!(
            classify("alice".to_owned(), 1000, Gid::from_raw(1000), Some(&group)),
            Hop::Owner
        );
        assert_eq!(
            classify("yantra".to_owned(), 900, Gid::from_raw(900), Some(&group)),
            Hop::Owner,
            "a primary gid is membership too"
        );
        assert_eq!(
            classify(
                "karigar".to_owned(),
                KARIGAR,
                Gid::from_raw(1001),
                Some(&group)
            ),
            Hop::Other("karigar".to_owned(), KARIGAR)
        );
        assert_eq!(
            classify("karigar".to_owned(), KARIGAR, Gid::from_raw(900), None),
            Hop::Other("karigar".to_owned(), KARIGAR),
            "no group, no members"
        );
    }

    /// ADR-0042 §3: any other account, or one the kernel could not name, is
    /// refused on every route that calls [`allowed`].
    #[tokio::test]
    async fn another_account_on_the_socket_is_refused() {
        let authoriser = on_this_machine(tailnet(vec![(address(1), caller(ME, &[]))]));

        let other = authoriser
            .caller_address(
                &Hop::Other("karigar".to_owned(), KARIGAR),
                &forwarded(&["100.64.0.2"]),
                true,
            )
            .expect_err("only the owner's accounts act");
        assert!(matches!(&other, Refused::Account(Some(name)) if name == "karigar"));
        assert_eq!(other.into_response().status(), StatusCode::FORBIDDEN);

        let unnamed = allowed(&authoriser, &Peer::Unix(None), &HeaderMap::new())
            .await
            .expect_err("no credentials");
        assert!(matches!(unnamed, Refused::Account(None)), "{unnamed:?}");
        assert_eq!(unnamed.into_response().status(), StatusCode::FORBIDDEN);
    }

    /// ADR-0042 §3: another account may fetch the script and join as itself,
    /// and as nobody else.
    #[test]
    fn another_account_may_join_only_itself() {
        let karigar = || Hop::Other("karigar".to_owned(), KARIGAR);

        assert_eq!(admit(karigar(), None), Hop::Owner, "GET /join");
        assert_eq!(admit(karigar(), Some("karigar")), Hop::Owner);
        assert_eq!(admit(karigar(), Some("deploy")), karigar());
        assert_eq!(admit(Hop::Unknown, None), Hop::Unknown);
        assert_eq!(admit(Hop::Serve, Some("karigar")), Hop::Serve);
    }

    #[test]
    fn a_workspace_that_is_not_there_is_the_callers_mistake() {
        assert_eq!(
            from_workspace(&workspace::Error::NotFound {
                name: "personal-website".to_string(),
                path: "/nowhere".into(),
            }),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            from_workspace(&workspace::Error::NoConfigDir),
            StatusCode::INTERNAL_SERVER_ERROR,
            "a user with no config directory did not make a bad request"
        );
        assert_eq!(
            from_up(&up::Error::Workspace(workspace::Error::NotFound {
                name: "personal-website".to_string(),
                path: "/nowhere".into(),
            })),
            StatusCode::NOT_FOUND,
            "the verbs reach it through their own errors, which is all this takes now"
        );
    }

    /// A name already taken is the one create error that is neither the
    /// caller's typo nor the daemon's fault, and 409 is the only code that says
    /// *try another name* rather than *fix your request* or *something broke*.
    #[test]
    fn a_name_already_taken_is_a_conflict_and_not_a_bad_request() {
        assert_eq!(
            from_create(&workspace::Error::Exists {
                name: "personal-website".to_string(),
                path: "/nowhere".into(),
            }),
            StatusCode::CONFLICT
        );
        assert_eq!(
            from_create(&workspace::Error::InvalidName {
                name: "../etc/passwd".to_string(),
                path: "/srv/workspaces/../etc/passwd.toml".into(),
            }),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            from_create(&workspace::Error::Reserved {
                name: "yantra-keep-web".to_string(),
                path: "/srv/workspaces/yantra-keep-web.toml".into(),
            }),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            from_create(&workspace::Error::Empty { field: "machine" }),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            from_create(&workspace::Error::NoConfigDir),
            StatusCode::INTERNAL_SERVER_ERROR,
            "a user with no config directory did not make a bad request"
        );
    }

    #[test]
    fn the_create_body_needs_a_name_a_machine_and_a_repo() {
        let full: Create = serde_json::from_str(
            r#"{"name":"site","machine":"mac","repo":"/code/site","startup":"npm run dev"}"#,
        )
        .expect("every field");
        assert_eq!(full.repo, std::path::Path::new("/code/site"));
        assert_eq!(full.startup.as_deref(), Some("npm run dev"));

        let shell: Create =
            serde_json::from_str(r#"{"name":"site","machine":"mac","repo":"/code/site"}"#)
                .expect("startup is optional");
        assert!(shell.startup.is_none());

        serde_json::from_str::<Create>(r#"{"machine":"mac","repo":"/code/site"}"#)
            .expect_err("a workspace with no name has nowhere to be written");
        serde_json::from_str::<Create>(
            r#"{"name":"site","machine":"mac","repo":"/code/site","secrets":{"k":"v"}}"#,
        )
        .expect_err("the schema has no secrets field, and silently dropping one would be worse");
    }

    /// **The refusal Y-126 is about, as the client receives it.** The detection
    /// is proved against a real tmux in
    /// [`yantra-core/tests/edit.rs`](../../yantra-core/tests/edit.rs); what is
    /// proved here is that it arrives as something to act on rather than a 500,
    /// since no test in this crate can reach the handler itself — `edit::edit`
    /// reads the operator's own config directory and ssh's to the machine it
    /// names.
    #[tokio::test]
    async fn a_session_open_on_the_machine_being_left_is_a_conflict_and_not_a_failure() {
        let refused = edit::Error::SessionOpen {
            workspace: "personal-website".to_string(),
            machine: "cachyos-g14".to_string(),
        };

        let response = Refused::Verb {
            status: from_edit(&refused),
            said: chain(&refused),
        }
        .into_response();

        assert_eq!(response.status(), StatusCode::CONFLICT);
        let body = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .expect("the body is in memory");
        let said = String::from_utf8_lossy(&body);
        assert!(said.contains("personal-website"), "{said}");
        assert!(said.contains("cachyos-g14"), "{said}");
        assert!(said.contains("yantra down personal-website"), "{said}");
    }

    /// R-23 over HTTP: a machine that could not be asked has decided nothing, so
    /// it is neither the caller's mistake nor a success — and the cause travels
    /// with it, because *ssh failed* alone sends the operator nowhere.
    #[tokio::test]
    async fn a_machine_that_could_not_be_asked_refuses_without_blaming_the_request() {
        let refused = edit::Error::CannotTell {
            workspace: "personal-website".to_string(),
            machine: "pi".to_string(),
            source: Box::new(yantra_core::ssh::Error::Transport {
                host: "pi".to_string(),
                diagnosis: "connect to host pi port 22: Connection refused".to_string(),
            }),
        };

        let response = Refused::Verb {
            status: from_edit(&refused),
            said: chain(&refused),
        }
        .into_response();

        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        let body = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .expect("the body is in memory");
        let said = String::from_utf8_lossy(&body);
        assert!(said.contains("Connection refused"), "{said}");
    }

    /// What the browser receives, built the only way this crate can: `up`,
    /// `down` and `resume` each load the operator's own config directory and
    /// ssh to the machine it names, so no test here reaches a handler.
    async fn answered(status: StatusCode, error: &dyn std::error::Error) -> (StatusCode, String) {
        let response = Refused::Verb {
            status,
            said: chain(error),
        }
        .into_response();

        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .expect("the body is in memory");
        (status, String::from_utf8_lossy(&body).into_owned())
    }

    /// **Y-135's own case.** I-49: an agent holding at the trust dialog is inert
    /// rather than broken — nothing has failed, a human has not answered a dialog
    /// on their own machine, and ADR-0011 says that human is the only one who
    /// may. A 500 draws that as *the verb ran and failed*.
    #[tokio::test]
    async fn an_agent_holding_at_the_trust_prompt_is_a_conflict_and_not_a_failure() {
        let waiting = resume::Error::AwaitingTrust {
            workspace: "personal-website".to_string(),
        };

        let (status, said) = answered(from_resume(&waiting), &waiting).await;

        assert_eq!(status, StatusCode::CONFLICT);
        assert!(said.contains("personal-website"), "{said}");
        assert!(said.contains("trust prompt"), "{said}");
    }

    /// The commoner instance of the same bug, and the whole of I-44 as it arrives
    /// at the dashboard: the Mac answered, and what it said is *not logged in*.
    /// `up` reaches it directly and `resume` through both of its own paths, which
    /// must agree — one 500 among them is the bug back.
    #[tokio::test]
    async fn an_agent_that_is_not_logged_in_is_a_conflict_and_not_a_failure() {
        let keychain = || agent::Error::NotLoggedIn {
            method: "none".to_string(),
        };

        let (status, said) = answered(from_up(&up::Error::Agent(keychain())), &keychain()).await;

        assert_eq!(status, StatusCode::CONFLICT);
        assert!(said.contains("not logged in"), "{said}");
        assert_eq!(
            from_resume(&resume::Error::Agent(keychain())),
            StatusCode::CONFLICT
        );
        assert_eq!(
            from_resume(&resume::Error::Up(up::Error::Agent(keychain()))),
            StatusCode::CONFLICT
        );
    }

    /// Both directions, so this is not read as *stop answering 500*: a directory
    /// this daemon could not work out is still its own fault, and a machine that
    /// could not be asked is neither that nor the caller's.
    #[test]
    fn what_is_this_daemons_fault_still_says_so_and_what_is_unknown_still_does_not() {
        assert_eq!(
            from_up(&up::Error::NoStateDir),
            StatusCode::INTERNAL_SERVER_ERROR
        );
        assert_eq!(
            from_resume(&resume::Error::NoStateDir),
            StatusCode::INTERNAL_SERVER_ERROR
        );
        assert_eq!(
            from_down(&down::Error::NoStateDir),
            StatusCode::INTERNAL_SERVER_ERROR
        );
        assert_eq!(
            from_up(&up::Error::Agent(agent::Error::Random(
                std::io::Error::other("no entropy")
            ))),
            StatusCode::INTERNAL_SERVER_ERROR
        );

        assert_eq!(
            from_down(&down::Error::Ssh(yantra_core::ssh::Error::Transport {
                host: "pi".to_string(),
                diagnosis: "connect to host pi port 22: Connection refused".to_string(),
            })),
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(
            from_resume(&resume::Error::Unclear {
                workspace: "personal-website".to_string(),
                because: "the pane is alive but claude knows of no agent in that directory",
            }),
            StatusCode::SERVICE_UNAVAILABLE,
            "a resume that could not tell what is in the pane decided nothing"
        );
    }

    /// The move nothing is holding: `edit` reaches the machine only when
    /// `machine` really changes, so a workspace nothing runs on comes back whole
    /// — which is what a form redraws from, the read model being up to 30 s old.
    #[test]
    fn an_edit_that_went_through_answers_the_workspace_as_it_now_reads() {
        let answered = serde_json::to_value(Made::from(workspace::Workspace {
            name: "personal-website".to_string(),
            machine: "bishwajeets-macbook-pro".to_string(),
            repo: "/home/<user>/Github/site".into(),
            startup: None,
        }))
        .expect("a DTO of owned strings");

        assert_eq!(
            answered,
            serde_json::json!({
                "name": "personal-website",
                "machine": "bishwajeets-macbook-pro",
                "repo": "/home/<user>/Github/site",
                "startup": null,
            })
        );
    }

    #[test]
    fn an_edit_fails_the_way_the_verbs_beside_it_do() {
        assert_eq!(
            from_edit(&edit::Error::Workspace(workspace::Error::NotFound {
                name: "nosuch".to_string(),
                path: "/nowhere".into(),
            })),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            from_edit(&edit::Error::Workspace(workspace::Error::InvalidName {
                name: "../etc/passwd".to_string(),
                path: "/srv/workspaces/../etc/passwd.toml".into(),
            })),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            from_edit(&edit::Error::Workspace(workspace::Error::Empty {
                field: "machine"
            })),
            StatusCode::BAD_REQUEST,
            "a field emptied by the request is the request's fault"
        );
        assert_eq!(
            from_edit(&edit::Error::NoStateDir),
            StatusCode::INTERNAL_SERVER_ERROR
        );
    }

    /// The distinction a PATCH is silently wrong without: `"startup": null`
    /// clears the command and an absent `startup` leaves it, and serde folds
    /// both into `None` on its own.
    #[test]
    fn the_edit_body_tells_a_field_left_alone_from_one_cleared() {
        let one: Change = serde_json::from_str(r#"{"repo":"/code/site"}"#).expect("one field");
        assert_eq!(
            one.repo.as_deref(),
            Some(std::path::Path::new("/code/site"))
        );
        assert!(one.startup.is_none(), "an absent startup is not an edit");

        let cleared: Change = serde_json::from_str(r#"{"startup":null}"#).expect("a shell again");
        assert_eq!(cleared.startup, Some(None));
        assert!(cleared.names_a_field(), "clearing a field is naming it");

        let set: Change = serde_json::from_str(r#"{"startup":"npm run dev"}"#).expect("a command");
        assert_eq!(
            workspace::Changes::from(set).startup,
            Some(Some("npm run dev".to_string()))
        );

        assert!(
            !serde_json::from_str::<Change>("{}")
                .expect("an empty body parses")
                .names_a_field(),
            "an edit that names no field has nothing to do"
        );
        serde_json::from_str::<Change>(r#"{"name":"renamed"}"#)
            .expect_err("the filename is the identity, and a typo must not read as a rename");
    }

    /// `GET /workspaces` is `api.rs`'s and `POST /workspaces` is this module's,
    /// on one path in two routers. Recorded because merging them *reads* like a
    /// conflict: axum merges the method routers, and only two handlers for the
    /// same method would panic.
    #[tokio::test]
    async fn reading_and_creating_share_one_path_and_neither_shadows_the_other() {
        use axum::body::Body;
        use axum::http::{Request, header};
        use tower::ServiceExt as _;

        let app = crate::api::router()
            .with_state(crate::heartbeat::Fleet::default())
            .merge(router(direct(tailnet(vec![])), Fleet::default()));

        let read = app
            .clone()
            .oneshot(
                Request::get("/workspaces")
                    .body(Body::empty())
                    .expect("a GET"),
            )
            .await
            .expect("the router is infallible");
        assert_eq!(read.status(), StatusCode::OK);

        let mut write = Request::post("/workspaces")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                r#"{"name":"site","machine":"mac","repo":"/code/site"}"#,
            ))
            .expect("a POST with a JSON body");
        write.extensions_mut().insert(ConnectInfo(tcp(address(9))));

        let made = app.oneshot(write).await.expect("the router is infallible");
        assert_eq!(
            made.status(),
            StatusCode::FORBIDDEN,
            "the POST reached authorisation rather than a 405, and this tailnet holds nobody"
        );
    }

    fn beacon(from: u8, endpoint: Option<&str>) -> axum::http::Request<axum::body::Body> {
        use axum::body::Body;
        use axum::http::{Request, header};

        let post = Request::post("/viewing");
        let mut beacon = match endpoint {
            Some(endpoint) => {
                post.header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        serde_json::json!({ "endpoint": endpoint }).to_string(),
                    ))
            }
            None => post.body(Body::empty()),
        }
        .expect("a POST");
        beacon
            .extensions_mut()
            .insert(ConnectInfo(tcp(address(from))));
        beacon
    }

    /// D3 §13's beacon reaching what the notifier reads, and nothing else: the
    /// daemon knows a viewer is there, and which device when the page says so.
    /// A page with no subscription, or a cached older page, sends no body.
    #[tokio::test]
    async fn a_beacon_from_this_owner_is_what_the_notifier_reads() {
        use tower::ServiceExt as _;

        let fleet = Fleet::default();
        let app = router::<_, ()>(
            direct(tailnet(vec![(address(2), caller(ME, &[]))])),
            fleet.clone(),
        );
        let say = |endpoint| app.clone().oneshot(beacon(2, endpoint));

        let answered = say(None).await.expect("the router is infallible");
        assert_eq!(answered.status(), StatusCode::NO_CONTENT);
        let watched = crate::notify::watched(&fleet.viewers).await;
        assert!(watched.anyone && watched.devices.is_empty(), "{watched:?}");

        let laptop = "https://push.example/laptop";
        let answered = say(Some(laptop)).await.expect("the router is infallible");
        assert_eq!(answered.status(), StatusCode::NO_CONTENT);
        let long = "a".repeat(2049);
        let answered = say(Some(&long)).await.expect("the router is infallible");
        assert_eq!(answered.status(), StatusCode::NO_CONTENT);
        let watched = crate::notify::watched(&fleet.viewers).await;
        assert!(watched.anyone);
        assert_eq!(
            watched.devices,
            std::collections::HashSet::from([laptop.to_owned()]),
            "an endpoint that is too long is not kept"
        );
    }

    /// ADR-0016 covers it like every other write, and the reason is what it
    /// does: a beacon stops this daemon pushing to somebody's phone.
    #[tokio::test]
    async fn a_beacon_from_a_node_that_is_not_this_owners_silences_nothing() {
        use tower::ServiceExt as _;

        let fleet = Fleet::default();
        let app = router::<_, ()>(
            direct(tailnet(vec![(address(3), caller(ME + 1, &[]))])),
            fleet.clone(),
        );

        let answered = app
            .oneshot(beacon(3, Some("https://push.example/phone")))
            .await
            .expect("the router is infallible");

        assert_eq!(answered.status(), StatusCode::FORBIDDEN);
        assert_eq!(
            crate::notify::watched(&fleet.viewers).await,
            crate::notify::Watched::default()
        );
    }

    /// The route that writes a secret to disk is behind the same gate as the
    /// rest, and refuses before it opens the file: this tailnet holds nobody,
    /// and `/etc/yantra/daemon.env` is not something a test may touch.
    #[tokio::test]
    async fn writing_the_relay_is_authorised_before_anything_is_written() {
        use axum::body::Body;
        use axum::http::{Request, header};
        use tower::ServiceExt as _;

        let app = router::<_, ()>(direct(tailnet(vec![])), Fleet::default());
        let mut set = Request::post("/relay")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(r#"{"url":"https://ntfy.sh/a-topic"}"#))
            .expect("a POST with a JSON body");
        set.extensions_mut().insert(ConnectInfo(tcp(address(9))));

        let answered = app.oneshot(set).await.expect("the router is infallible");

        assert_eq!(answered.status(), StatusCode::FORBIDDEN);
    }

    /// A name that is not a hostname never reaches ssh: an allowed caller gets
    /// a 400 before the machine is claimed or anything is spawned.
    #[tokio::test]
    async fn a_hostile_machine_name_is_refused_before_ssh() {
        use axum::body::Body;
        use axum::http::Request;
        use tower::ServiceExt as _;

        let fleet = Fleet::default();
        let running = Running::default();
        let app = Router::new()
            .route("/machines/{machine}/install", post(put_basics::<Fake>))
            .with_state(Installer {
                authoriser: direct(tailnet(vec![(address(9), caller(ME, &[]))])),
                fleet: fleet.clone(),
                running: running.clone(),
            });
        // Percent-encoded where a path cannot carry the byte: a space, a newline.
        for hostile in [
            "-oProxyCommand=id",
            "a%20b",
            "pi%0Aid",
            "pi;id",
            "user@pi",
            "%2A",
        ] {
            let mut request = Request::post(format!("/machines/{hostile}/install"))
                .body(Body::empty())
                .expect("a request with no body");
            request
                .extensions_mut()
                .insert(ConnectInfo(tcp(address(9))));
            let answered = app
                .clone()
                .oneshot(request)
                .await
                .expect("the router is infallible");
            assert_eq!(answered.status(), StatusCode::BAD_REQUEST, "{hostile}");
        }
        assert!(
            running.lock().expect("unpoisoned").is_empty(),
            "nothing was claimed"
        );
        assert!(fleet.events.read().await.is_empty(), "nothing ran");
    }

    /// ADR-0031 §1: the microphone only when the query asks for it, so a
    /// `POST` with no query still installs the basics alone.
    #[test]
    fn the_microphone_is_asked_for_in_the_query() {
        let mic = |uri: &'static str| asked(&Uri::from_static(uri), "mic");
        assert!(mic("/machines/pi/install?mic=true"));
        assert!(mic("/machines/pi/install?x=1&mic=true"));
        assert!(!mic("/machines/pi/install"));
        assert!(!mic("/machines/pi/install?mic=false"));
        assert!(!mic("/machines/pi/install?mic=truely"));
    }

    /// The lock an install holds is given back when its task ends, and on a
    /// panic too, so a machine is never left refusing installs for good.
    #[tokio::test]
    #[allow(clippy::panic)]
    async fn a_claim_is_given_back_on_every_path() {
        let running = Running::default();
        let claim = Claim::take(&running, "pi").expect("free");
        assert!(
            Claim::take(&running, "Pi").is_none(),
            "one machine, whatever its case"
        );
        drop(claim);

        let held = Claim::take(&running, "pi").expect("given back after a run");
        let panicked = tokio::spawn(async move {
            let _held = held;
            panic!("an install that panics");
        })
        .await;
        assert!(panicked.is_err());
        assert!(
            Claim::take(&running, "pi").is_some(),
            "given back after a panic"
        );
    }

    /// Y-386: the install route is behind the gate like every write, and a
    /// machine whose install still runs is a 409 before anything is spawned.
    #[tokio::test]
    async fn an_install_is_authorised_and_runs_once_per_machine() {
        use axum::body::Body;
        use axum::http::Request;
        use tower::ServiceExt as _;

        let request = || {
            let mut request = Request::post("/machines/pi/install")
                .body(Body::empty())
                .expect("a request with no body");
            request
                .extensions_mut()
                .insert(ConnectInfo(tcp(address(9))));
            request
        };

        let fleet = Fleet::default();
        let refused = router::<Fake, ()>(direct(tailnet(vec![])), fleet.clone())
            .oneshot(request())
            .await
            .expect("the router is infallible");
        assert_eq!(refused.status(), StatusCode::FORBIDDEN);

        let running = Running::default();
        // Another case of the same name: ssh would reach one machine.
        let _held = Claim::take(&running, "PI").expect("nothing holds it yet");
        let busy = Router::new()
            .route("/machines/{machine}/install", post(put_basics::<Fake>))
            .with_state(Installer {
                authoriser: direct(tailnet(vec![(address(9), caller(ME, &[]))])),
                fleet: fleet.clone(),
                running,
            })
            .oneshot(request())
            .await
            .expect("the router is infallible");
        assert_eq!(busy.status(), StatusCode::CONFLICT);
        assert!(
            fleet.events.read().await.is_empty(),
            "nothing ran, so nothing is remembered"
        );
    }

    /// Both halves of the grant are behind the gate and refuse before anything
    /// is asked of GitHub or written: this tailnet holds nobody. The `DELETE`
    /// shares its path with `api.rs`'s `GET`, so the 403 also says the merge
    /// kept both methods. The client id's own `POST`/`DELETE` share that gate
    /// too (Y-393) — refused before `/etc/yantra/daemon.env` is opened.
    #[tokio::test]
    async fn signing_in_and_out_are_authorised_before_anything_happens() {
        use axum::body::Body;
        use axum::http::{Request, header};
        use tower::ServiceExt as _;

        let fleet = Fleet::default();
        let app = crate::api::router()
            .with_state(fleet.clone())
            .merge(router(direct(tailnet(vec![])), fleet.clone()));

        for request in [
            Request::post("/github/login").body(Body::empty()),
            Request::delete("/github").body(Body::empty()),
            Request::post("/github/client-id")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"id":"Iv1.abc"}"#)),
            Request::delete("/github/client-id").body(Body::empty()),
        ] {
            let mut request = request.expect("a request with no body");
            request
                .extensions_mut()
                .insert(ConnectInfo(tcp(address(9))));
            let answered = app
                .clone()
                .oneshot(request)
                .await
                .expect("the router is infallible");
            assert_eq!(answered.status(), StatusCode::FORBIDDEN);
        }
        assert!(
            !fleet.github.read().await.pending,
            "a refused caller starts no flow"
        );
    }

    /// Y-488: listing threads and opening one from an issue both refuse a
    /// stranger before any workspace, machine or GitHub is asked.
    #[tokio::test]
    async fn threads_are_listed_and_opened_only_for_the_owner() {
        use axum::body::Body;
        use axum::http::{Request, header};
        use tower::ServiceExt as _;

        let fleet = Fleet::default();
        let app = router::<Fake, ()>(direct(tailnet(vec![])), fleet);

        for request in [
            Request::post("/workspaces/site/threads").body(Body::empty()),
            Request::post("/workspaces/site/threads/new")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"issue":"o/r#7"}"#)),
        ] {
            let mut request = request.expect("a request");
            request
                .extensions_mut()
                .insert(ConnectInfo(tcp(address(9))));
            let answered = app
                .clone()
                .oneshot(request)
                .await
                .expect("the router is infallible");
            assert_eq!(answered.status(), StatusCode::FORBIDDEN);
        }
    }

    fn listed_thread(id: &str, title: &str, session: &str) -> thread::Thread {
        thread::Thread {
            id: id.to_owned(),
            branch: format!("yantra/chat/web/{id}"),
            worktree: format!("/w/{id}"),
            issue: None,
            title: Some(title.to_owned()),
            from: None,
            pr: thread::Pr::None,
            kept: thread::Kept {
                claude_session: Some(session.to_owned()),
                ..thread::Kept::default()
            },
        }
    }

    /// ADR-0045 decision 6: git config fills the store once, and a later
    /// change there does not overwrite the row. A row the machine no longer
    /// has follows the live list as gone.
    #[tokio::test]
    async fn the_thread_list_fills_the_store_once_and_shows_a_gone_thread() {
        let (store, _) = crate::store::tests::scratch();
        store
            .adopt(vec![crate::store::tests::live(
                "old",
                Some("removed elsewhere"),
                None,
            )])
            .await
            .expect("a row");
        let doing = Doings::new();

        let first = live_threads(
            Some(&store),
            "web",
            "m",
            vec![listed_thread("a", "Fix it", "B")],
            &doing,
        )
        .await;
        let again = live_threads(
            Some(&store),
            "web",
            "m",
            vec![listed_thread("a", "Renamed in git", "other")],
            &doing,
        )
        .await;

        assert_eq!(
            store.session("web", "a").await.expect("a read"),
            Some(("claude".to_owned(), "B".to_owned()))
        );
        let rows = store.list("web").await.expect("rows");
        let a = rows.iter().find(|row| row.id == "a").expect("a row for a");
        assert_eq!(a.title.as_deref(), Some("Fix it"));
        for served in [&first, &again] {
            let json = serde_json::to_value(served).expect("json");
            assert_eq!(json[0]["id"], "a");
            assert_eq!(json[0]["presence"], "here");
            assert_eq!(json[1]["id"], "old");
            assert_eq!(json[1]["presence"], "gone");
            assert_eq!(json[1]["title"], "removed elsewhere");
        }
    }

    /// Decision 7: a machine that does not answer still lists its threads,
    /// with their titles, as offline.
    #[tokio::test]
    async fn an_offline_machines_threads_come_from_the_store() {
        let (store, _) = crate::store::tests::scratch();
        let mut gone = crate::store::tests::live("b", Some("old"), None);
        gone.status = Status::Gone;
        store
            .adopt(vec![
                crate::store::tests::live("a", Some("Fix the login"), Some("S")),
                gone,
            ])
            .await
            .expect("rows");

        let served = offline_threads(&store, "web", &Doings::new())
            .await
            .expect("served");

        let json = serde_json::to_value(&served).expect("json");
        let a = json
            .as_array()
            .and_then(|threads| threads.iter().find(|thread| thread["id"] == "a"))
            .expect("thread a");
        assert_eq!(a["presence"], "offline");
        assert_eq!(a["title"], "Fix the login");
        assert_eq!(a["seen"], 1);
        assert_eq!(
            a["pr"],
            serde_json::json!({"state": "unknown", "said": "the machine is offline"})
        );
        let b = json
            .as_array()
            .and_then(|threads| threads.iter().find(|thread| thread["id"] == "b"))
            .expect("thread b");
        assert_eq!(b["presence"], "gone");
    }

    /// Y-649: the live states come from memory, for the owner only.
    #[tokio::test]
    async fn thread_states_read_the_registry_for_the_owner_only() {
        use axum::body::Body;
        use axum::http::Request;
        use tower::ServiceExt as _;

        let fleet = Fleet::default();
        fleet.chats.hold_for_test("chat/site/0a1b", true);
        fleet.chats.hold_for_test("chat/site/1c2d", false);
        fleet.chats.hold_for_test("chat/other/3e4f", true);
        let ask = |last: u8| {
            let mut request = Request::get("/workspaces/site/threads")
                .body(Body::empty())
                .expect("a request");
            request
                .extensions_mut()
                .insert(ConnectInfo(Peer::from(SocketAddr::new(
                    address(last),
                    61620,
                ))));
            request
        };

        let app = router::<Fake, ()>(direct(mine(3)), fleet.clone());
        let stranger = app
            .clone()
            .oneshot(ask(9))
            .await
            .expect("the router is infallible");
        assert_eq!(stranger.status(), StatusCode::FORBIDDEN);

        let owner = app.oneshot(ask(3)).await.expect("the router is infallible");
        assert_eq!(owner.status(), StatusCode::OK);
        let body = axum::body::to_bytes(owner.into_body(), 4096)
            .await
            .expect("a body");
        let states: serde_json::Value = serde_json::from_slice(&body).expect("json");
        let states = states.as_array().expect("a list");
        assert_eq!(states.len(), 2, "{states:?}");
        assert_eq!(states[0]["id"], "0a1b");
        assert_eq!(states[0]["state"], "working");
        assert!(states[0]["since"].as_u64().is_some_and(|ms| ms > 0));
        assert_eq!(states[1]["id"], "1c2d");
        assert_eq!(states[1]["state"], "idle");
        assert!(states[1]["since"].is_null());
    }

    /// ADR-0046 decision 1.7: a machine's threads, home threads among them,
    /// for the owner only and for a machine name that is an ssh destination.
    #[tokio::test]
    async fn a_machines_threads_come_from_the_store_for_the_owner_only() {
        use axum::body::Body;
        use axum::http::{Request, header};
        use tower::ServiceExt as _;

        let (store, _) = crate::store::tests::scratch();
        let mut home = crate::store::tests::live("h", Some("Say hello"), Some("S"));
        home.workspace.clear();
        home.branch.clear();
        home.worktree.clear();
        home.created = 2;
        let mut elsewhere = crate::store::tests::live("x", None, None);
        elsewhere.machine = "mac".to_owned();
        store
            .adopt(vec![
                crate::store::tests::live("a", Some("Fix it"), None),
                home,
                elsewhere,
            ])
            .await
            .expect("rows");
        let fleet = Fleet {
            store: Some(store),
            ..Fleet::default()
        };
        fleet.chats.hold_for_test("chat/yantra-home/h", true);
        let app = router::<Fake, ()>(direct(mine(3)), fleet);
        let send = |last: u8, request: Request<Body>| {
            let mut request = request;
            request
                .extensions_mut()
                .insert(ConnectInfo(tcp(address(last))));
            app.clone().oneshot(request)
        };

        for request in [
            Request::get("/machines/m/threads").body(Body::empty()),
            Request::post("/machines/m/threads/new")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"prompt":"hi"}"#)),
            Request::delete("/machines/m/threads/h").body(Body::empty()),
        ] {
            let answered = send(9, request.expect("a request"))
                .await
                .expect("infallible");
            assert_eq!(answered.status(), StatusCode::FORBIDDEN);
        }
        for request in [
            Request::get("/machines/-oProxyCommand=x/threads").body(Body::empty()),
            Request::post("/machines/-oProxyCommand=x/threads/new")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"prompt":"hi"}"#)),
            Request::delete("/machines/-oProxyCommand=x/threads/h").body(Body::empty()),
            Request::post("/machines/m/threads/new")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"prompt":"  "}"#)),
        ] {
            let answered = send(3, request.expect("a request"))
                .await
                .expect("infallible");
            assert_eq!(answered.status(), StatusCode::BAD_REQUEST);
        }
        let busy = send(
            3,
            Request::delete("/machines/m/threads/h")
                .body(Body::empty())
                .expect("a request"),
        )
        .await
        .expect("infallible");
        assert_eq!(busy.status(), StatusCode::CONFLICT, "a turn runs there");

        let owner = send(
            3,
            Request::get("/machines/m/threads")
                .body(Body::empty())
                .expect("a request"),
        )
        .await
        .expect("infallible");
        assert_eq!(owner.status(), StatusCode::OK);
        let body = axum::body::to_bytes(owner.into_body(), 8192)
            .await
            .expect("a body");
        let threads: serde_json::Value = serde_json::from_slice(&body).expect("json");
        let threads = threads.as_array().expect("a list");
        assert_eq!(threads.len(), 2, "only machine m's: {threads:?}");
        assert_eq!(threads[0]["id"], "h");
        assert!(threads[0]["workspace"].is_null());
        assert_eq!(threads[0]["title"], "Say hello");
        assert_eq!(threads[0]["presence"], "here");
        assert_eq!(threads[0]["state"], "working");
        assert_eq!(threads[0]["pr"], serde_json::json!({"state": "none"}));
        assert_eq!(threads[1]["id"], "a");
        assert_eq!(threads[1]["workspace"], "web");
    }

    /// A daemon with no store has nowhere to keep a home thread.
    #[tokio::test]
    async fn a_daemon_with_no_store_lists_no_machine_threads() {
        use axum::body::Body;
        use axum::http::Request;
        use tower::ServiceExt as _;

        let app = router::<Fake, ()>(direct(mine(3)), Fleet::default());
        let mut request = Request::get("/machines/m/threads")
            .body(Body::empty())
            .expect("a request");
        request
            .extensions_mut()
            .insert(ConnectInfo(tcp(address(3))));
        let answered = app.oneshot(request).await.expect("infallible");
        assert_eq!(answered.status(), StatusCode::SERVICE_UNAVAILABLE);
    }

    /// Y-689: the search reads the store alone, for the owner only.
    #[tokio::test]
    async fn the_thread_search_reads_the_store_for_the_owner_only() {
        use axum::body::Body;
        use axum::http::Request;
        use tower::ServiceExt as _;

        let (store, _) = crate::store::tests::scratch();
        store
            .adopt(vec![
                crate::store::tests::live("a", Some("Fix the login"), None),
                crate::store::tests::live("b", Some("Cut 50% of cost"), None),
            ])
            .await
            .expect("adopted");
        let ask = |uri: &str, last: u8| {
            let mut request = Request::get(uri).body(Body::empty()).expect("a request");
            request
                .extensions_mut()
                .insert(ConnectInfo(Peer::from(SocketAddr::new(
                    address(last),
                    61620,
                ))));
            request
        };
        let fleet = Fleet {
            store: Some(store),
            ..Fleet::default()
        };
        let app = router::<Fake, ()>(direct(mine(3)), fleet);
        let read = |response: Response| async move {
            let status = response.status();
            let body = axum::body::to_bytes(response.into_body(), 4096)
                .await
                .expect("a body");
            (status, String::from_utf8_lossy(&body).into_owned())
        };

        let (status, _) = read(
            app.clone()
                .oneshot(ask("/threads?q=x", 9))
                .await
                .expect("infallible"),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        let (status, body) = read(
            app.clone()
                .oneshot(ask("/threads?q=LOG", 3))
                .await
                .expect("infallible"),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let found: serde_json::Value = serde_json::from_str(&body).expect("json");
        assert_eq!(found.as_array().expect("a list").len(), 1, "{found}");
        assert_eq!(found[0]["workspace"], "web");
        assert_eq!(found[0]["machine"], "m");
        assert_eq!(found[0]["id"], "a");
        assert_eq!(found[0]["status"], "idle");

        let (_, body) = read(
            app.clone()
                .oneshot(ask("/threads?q=50%25", 3))
                .await
                .expect("infallible"),
        )
        .await;
        let found: serde_json::Value = serde_json::from_str(&body).expect("json");
        assert_eq!(found[0]["id"], "b", "{found}");

        let (_, body) = read(app.oneshot(ask("/threads", 3)).await.expect("infallible")).await;
        let found: serde_json::Value = serde_json::from_str(&body).expect("json");
        assert_eq!(found.as_array().expect("a list").len(), 2);
    }

    #[tokio::test]
    async fn the_thread_search_without_a_store_says_so() {
        use axum::body::Body;
        use axum::http::Request;
        use tower::ServiceExt as _;

        let mut request = Request::get("/threads?q=x")
            .body(Body::empty())
            .expect("a request");
        request
            .extensions_mut()
            .insert(ConnectInfo(Peer::from(SocketAddr::new(address(3), 61620))));
        let app = router::<Fake, ()>(direct(mine(3)), Fleet::default());
        let response = app.oneshot(request).await.expect("infallible");
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        let body = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .expect("a body");
        assert_eq!(&body[..], b"the daemon keeps no thread store");
    }

    /// Y-492: drafting, committing and pushing refuse a stranger before any
    /// workspace or machine is asked.
    #[tokio::test]
    async fn a_thread_is_committed_and_pushed_only_for_the_owner() {
        use axum::body::Body;
        use axum::http::{Request, header};
        use tower::ServiceExt as _;

        let app = router::<Fake, ()>(direct(tailnet(vec![])), Fleet::default());
        for request in [
            Request::post("/workspaces/site/threads/0a1b/message").body(Body::empty()),
            Request::post("/workspaces/site/threads/0a1b/commit")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"message":"Add x"}"#)),
            Request::post("/workspaces/site/threads/0a1b/push").body(Body::empty()),
            Request::post("/workspaces/site/threads/0a1b/pr").body(Body::empty()),
            Request::post("/workspaces/site/threads/0a1b/pending").body(Body::empty()),
            Request::post("/workspaces/site/threads/0a1b/merge")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"number":21,"head_sha":"aaa111"}"#)),
            Request::delete("/workspaces/site/threads/0a1b").body(Body::empty()),
            Request::post("/workspaces/site/threads/0a1b/terminal").body(Body::empty()),
        ] {
            let mut request = request.expect("a request");
            request
                .extensions_mut()
                .insert(ConnectInfo(tcp(address(9))));
            let answered = app
                .clone()
                .oneshot(request)
                .await
                .expect("the router is infallible");
            assert_eq!(answered.status(), StatusCode::FORBIDDEN);
        }
    }

    /// Y-544: a turn or a revert in the thread refuses all three with 409, and
    /// an empty message is a 400 before any workspace or machine is asked.
    #[tokio::test]
    async fn a_busy_thread_and_an_empty_message_are_refused_first() {
        use axum::body::Body;
        use axum::http::{Request, header};
        use tower::ServiceExt as _;

        let fleet = Fleet::default();
        fleet.chats.mark_reverting("chat/site/0a1b");
        let app = router::<Fake, ()>(direct(tailnet(vec![(address(9), caller(ME, &[]))])), fleet);
        let send = |request: Result<Request<Body>, axum::http::Error>| {
            let app = app.clone();
            async move {
                let mut request = request.expect("a request");
                request
                    .extensions_mut()
                    .insert(ConnectInfo(tcp(address(9))));
                app.oneshot(request)
                    .await
                    .expect("the router is infallible")
                    .status()
            }
        };
        for path in ["message", "commit", "push"] {
            let request =
                Request::post(format!("/workspaces/site/threads/0a1b/{path}")).body(Body::empty());
            assert_eq!(send(request).await, StatusCode::CONFLICT, "{path}");
        }
        for empty in [r#"{"message":""}"#, r#"{"message":"  \n"}"#] {
            let request = Request::post("/workspaces/site/threads/other/commit")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(empty));
            assert_eq!(send(request).await, StatusCode::BAD_REQUEST, "{empty}");
        }
    }

    /// Y-498: a tagged node is refused the terminal before any workspace is
    /// read. A running turn does not refuse the owner, so a reserved name is
    /// what answers, and no disk or machine is asked.
    #[tokio::test]
    async fn a_thread_terminal_refuses_a_tagged_caller_and_not_a_busy_thread() {
        use axum::body::Body;
        use axum::http::Request;
        use tower::ServiceExt as _;

        let fleet = Fleet::default();
        fleet.chats.mark_reverting("chat/yantra-term-x/0a1b");
        let app = router::<Fake, ()>(
            direct(tailnet(vec![
                (address(9), caller(ME, &["tag:ci"])),
                (address(8), caller(ME, &[])),
            ])),
            fleet,
        );
        let send = |at: u8| {
            let app = app.clone();
            async move {
                let mut request = Request::post("/workspaces/yantra-term-x/threads/0a1b/terminal")
                    .body(Body::empty())
                    .expect("a request");
                request
                    .extensions_mut()
                    .insert(ConnectInfo(tcp(address(at))));
                app.oneshot(request)
                    .await
                    .expect("the router is infallible")
                    .status()
            }
        };
        assert_eq!(send(9).await, StatusCode::FORBIDDEN);
        assert_eq!(send(8).await, StatusCode::BAD_REQUEST);
    }

    /// Q5: hook output can hold code, so a commit verb's refusal is answered
    /// whole and logged by its status alone.
    #[test]
    fn a_commit_refusal_is_logged_without_its_text() {
        use crate::terminal::tests::Capture;
        let capture = Capture::default();
        let writer = capture.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .without_time()
            .with_writer(move || writer.clone())
            .finish();
        let _logging = tracing::subscriber::set_default(subscriber);

        let refused = refuse_commit(commit::Failed::Commit(commit::Error::Git {
            stderr: "pre-commit: +let secret = 1;".to_owned(),
        }));
        let answered = refused.into_response();
        assert_eq!(answered.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let logged = String::from_utf8_lossy(&capture.0.lock().expect("the log")).into_owned();
        assert!(logged.contains("a commit verb failed with 500"), "{logged}");
        assert!(!logged.contains("secret"), "{logged}");
    }

    #[test]
    fn a_commit_body_names_a_message_or_nothing() {
        let asked: CommitBody = serde_json::from_str(r#"{"message":"Add x"}"#).expect("a message");
        assert_eq!(asked.message.as_deref(), Some("Add x"));
        let empty: CommitBody = serde_json::from_str("{}").expect("no message");
        assert_eq!(empty.message, None);
        assert!(serde_json::from_str::<CommitBody>(r#"{"message":"x","amend":true}"#).is_err());
    }

    #[test]
    fn what_the_owner_can_fix_on_the_machine_is_a_conflict() {
        use yantra_core::ssh;
        let of = |error: commit::Error| from_commit(&commit::Failed::Commit(error));
        assert_eq!(of(commit::Error::NoIdentity), StatusCode::CONFLICT);
        assert_eq!(of(commit::Error::NothingToCommit), StatusCode::CONFLICT);
        assert_eq!(of(commit::Error::NoRemote), StatusCode::CONFLICT);
        assert_eq!(of(commit::Error::NoLoginServer), StatusCode::CONFLICT);
        assert_eq!(of(commit::Error::EmptyMessage), StatusCode::BAD_REQUEST);
        assert_eq!(
            of(commit::Error::TimedOut { minutes: 5 }),
            StatusCode::GATEWAY_TIMEOUT
        );
        assert_eq!(
            of(commit::Error::Refused {
                reason: "rejected (non-fast-forward)".to_owned()
            }),
            StatusCode::CONFLICT
        );
        assert_eq!(
            of(commit::Error::Claude {
                said: "Not logged in".to_owned()
            }),
            StatusCode::BAD_GATEWAY
        );
        assert_eq!(
            of(commit::Error::Ssh(ssh::Error::Spawn(
                std::io::Error::other("no ssh")
            ))),
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(
            of(commit::Error::Git {
                stderr: "fatal".to_owned()
            }),
            StatusCode::INTERNAL_SERVER_ERROR
        );
        assert_eq!(
            from_commit(&commit::Failed::NoThread {
                id: "0a1b".to_owned()
            }),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            from_commit(&commit::Failed::Workspace(workspace::Error::NoConfigDir)),
            from_workspace(&workspace::Error::NoConfigDir)
        );
        assert_eq!(
            from_commit(&commit::Failed::NoStateDir),
            StatusCode::INTERNAL_SERVER_ERROR
        );
    }

    #[test]
    fn pr_open_refusals_map_to_their_status() {
        assert_eq!(
            from_commit(&commit::Failed::NotPushed),
            StatusCode::CONFLICT
        );
        for refused in [
            commit::Failed::Ahead,
            commit::Failed::Behind,
            commit::Failed::Diverged,
            commit::Failed::NotGithub,
            commit::Failed::NoTitle,
            commit::Failed::OtherRepository {
                bound: "o/r".to_owned(),
                remote: "evil/x".to_owned(),
            },
        ] {
            assert_eq!(from_commit(&refused), StatusCode::CONFLICT, "{refused}");
        }
        // A repository the grant cannot see is not a thread that is missing.
        let unseen = commit::Failed::Unseen {
            repo: "o/r".to_owned(),
        };
        assert_eq!(from_commit(&unseen), StatusCode::CONFLICT);
        assert_ne!(
            from_commit(&unseen),
            from_commit(&commit::Failed::NoThread { id: "x".to_owned() })
        );
        let of = |error: github::Error| from_commit(&commit::Failed::Github(error));
        assert_eq!(
            of(github::Error::Unprocessable {
                said: "Validation Failed: No commits between main and b".to_owned()
            }),
            StatusCode::CONFLICT
        );
        assert_eq!(of(github::Error::NoGrant), StatusCode::CONFLICT);
        assert_eq!(of(github::Error::Refused), StatusCode::BAD_GATEWAY);
        assert!(serde_json::from_str::<PrBody>(r#"{"title":"t","body":"b"}"#).is_ok());
        assert!(serde_json::from_str::<PrBody>(r#"{"draft":true}"#).is_err());
    }

    /// No grant is a 409 before any workspace or machine is asked. A busy
    /// thread does not refuse it: opening a PR touches no worktree.
    #[tokio::test]
    async fn pr_open_without_a_grant_is_a_conflict_even_on_a_busy_thread() {
        use axum::body::Body;
        use axum::http::Request;
        use tower::ServiceExt as _;

        let fleet = Fleet::default();
        fleet.chats.mark_reverting("chat/site/0a1b");
        let app = router::<Fake, ()>(direct(tailnet(vec![(address(9), caller(ME, &[]))])), fleet);
        let mut request = Request::post("/workspaces/site/threads/0a1b/pr")
            .body(Body::empty())
            .expect("a request");
        request
            .extensions_mut()
            .insert(ConnectInfo(tcp(address(9))));
        let answered = app
            .oneshot(request)
            .await
            .expect("the router is infallible");
        assert_eq!(answered.status(), StatusCode::CONFLICT);
        let said = axum::body::to_bytes(answered.into_body(), usize::MAX)
            .await
            .expect("a body");
        assert!(String::from_utf8_lossy(&said).contains("yantra github login"));
    }

    /// Y-496: a running turn refuses a removal, and not a merge, which touches no worktree;
    /// with no grant the merge and the read before it are the 409 that names the login.
    /// Y-781: a merge that names no head is refused before the grant is read.
    #[tokio::test]
    async fn a_busy_thread_refuses_its_removal_and_not_its_merge() {
        use axum::body::Body;
        use axum::http::{Request, header};
        use tower::ServiceExt as _;

        let fleet = Fleet::default();
        fleet.chats.hold_for_test("chat/site/0a1b", true);
        let app = router::<Fake, ()>(direct(tailnet(vec![(address(9), caller(ME, &[]))])), fleet);
        let send = |request: Result<Request<Body>, axum::http::Error>| {
            let app = app.clone();
            async move {
                let mut request = request.expect("a request");
                request
                    .extensions_mut()
                    .insert(ConnectInfo(tcp(address(9))));
                let answered = app
                    .oneshot(request)
                    .await
                    .expect("the router is infallible");
                let status = answered.status();
                let said = axum::body::to_bytes(answered.into_body(), usize::MAX)
                    .await
                    .expect("a body");
                (status, String::from_utf8_lossy(&said).into_owned())
            }
        };

        let (status, said) =
            send(Request::delete("/workspaces/site/threads/0a1b").body(Body::empty())).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert!(said.contains("a turn or a revert is running"), "{said}");

        for request in [
            Request::post("/workspaces/site/threads/0a1b/merge")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"number":21,"head_sha":"aaa111"}"#)),
            Request::post("/workspaces/site/threads/0a1b/pending").body(Body::empty()),
        ] {
            let (status, said) = send(request).await;
            assert_eq!(status, StatusCode::CONFLICT);
            assert!(said.contains("yantra github login"), "{said}");
        }

        let (status, said) = send(
            Request::post("/workspaces/site/threads/0a1b/merge")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"number":21}"#)),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(said, NO_HEAD);
        // The web reads "head moved" as a head that changed, which is another failure.
        assert!(!said.contains("head moved"), "{said}");
    }

    #[test]
    fn pr_merge_refusals_are_conflicts_with_githubs_words() {
        for refused in [
            commit::Failed::NoPr,
            commit::Failed::AlreadyMerged { number: 21 },
            commit::Failed::NotThatPr {
                confirmed: 20,
                open: 21,
            },
            commit::Failed::Github(github::Error::NotMergeable {
                said: "Pull Request is not mergeable".to_owned(),
            }),
            commit::Failed::Github(github::Error::HeadMoved),
        ] {
            assert_eq!(from_commit(&refused), StatusCode::CONFLICT, "{refused}");
        }
        let said = chain(&commit::Failed::Github(github::Error::NotMergeable {
            said: "Pull Request is not mergeable".to_owned(),
        }));
        assert!(said.contains("Pull Request is not mergeable"), "{said}");
        let asked: MergeBody =
            serde_json::from_str(r#"{"number":21,"head_sha":"aaa111"}"#).expect("a number");
        assert_eq!(
            (asked.number, asked.head_sha.as_deref()),
            (21, Some("aaa111"))
        );
        let headless: MergeBody = serde_json::from_str(r#"{"number":21}"#).expect("a number");
        assert_eq!(headless.head_sha, None);
        assert!(serde_json::from_str::<MergeBody>("{}").is_err());
        assert!(serde_json::from_str::<MergeBody>(r#"{"number":21,"method":"rebase"}"#).is_err());
    }

    #[test]
    fn a_thread_body_names_its_issue_and_nothing_else() {
        let asked: FromIssue = serde_json::from_str(r#"{"issue":"o/r#7"}"#).expect("an issue");
        assert_eq!(asked.issue, "o/r#7");
        assert!(serde_json::from_str::<FromIssue>(r#"{"issue":"o/r#7","title":"x"}"#).is_err());
        assert!(serde_json::from_str::<FromIssue>("{}").is_err());
    }

    /// Y-135: the caller's mistakes are 4xx, a missing grant is the 409 that
    /// names the login, and GitHub's own failures are 502.
    #[test]
    fn a_thread_refusal_says_whose_it_is() {
        let github = |error| from_thread(&thread::Failed::Github(error));
        assert_eq!(
            github(github::Error::NotAnIssue { input: "x".into() }),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            github(github::Error::IsAPull {
                issue: "o/r#1".into()
            }),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            github(github::Error::Status {
                status: 404,
                what: "the issue"
            }),
            StatusCode::NOT_FOUND
        );
        assert_eq!(github(github::Error::NoGrant), StatusCode::CONFLICT);
        assert!(
            github::Error::NoGrant
                .to_string()
                .contains("yantra github login")
        );
        assert_eq!(github(github::Error::Refused), StatusCode::BAD_GATEWAY);
        assert_eq!(
            github(github::Error::Status {
                status: 500,
                what: "the issue"
            }),
            StatusCode::BAD_GATEWAY
        );
        assert_eq!(
            github(github::Error::Unreachable { reason: "x".into() }),
            StatusCode::BAD_GATEWAY
        );
        assert_eq!(
            from_thread(&thread::Failed::Workspace(workspace::Error::NotFound {
                name: "x".into(),
                path: PathBuf::from("/x.toml"),
            })),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            from_thread(&thread::Failed::Thread(thread::Error::Ssh(
                yantra_core::ssh::Error::Transport {
                    host: "m".into(),
                    diagnosis: "no route".into(),
                }
            ))),
            StatusCode::SERVICE_UNAVAILABLE
        );
        // Y-498's terminal: no thread, a tmux that failed, and a Mac with no
        // tmux server.
        assert_eq!(
            from_thread(&thread::Failed::NoThread { id: "x".into() }),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            from_thread(&thread::Failed::Tmux(tmux::Error::NotFound {
                searched: "/usr/bin".into()
            })),
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(
            from_thread(&thread::Failed::Up(up::Error::NoLoginServer {
                machine: "mac".into()
            })),
            StatusCode::CONFLICT
        );
        assert_eq!(
            from_thread(&thread::Failed::NoStateDir),
            StatusCode::INTERNAL_SERVER_ERROR
        );
    }

    /// The code a page draws, and never the one the poll presents.
    #[test]
    fn the_device_answer_carries_no_device_code() {
        let device: github::Device = serde_json::from_str(
            r#"{"device_code":"3584d83530557fdd1f46af8289938c8ef79f9dc5","user_code":"WDJB-MJHT","verification_uri":"https://github.com/login/device","expires_in":900,"interval":5}"#,
        )
        .expect("GitHub's own example parses");

        let json = serde_json::to_value(Device::of(&device)).expect("a DTO");

        assert_eq!(
            json,
            serde_json::json!({
                "user_code": "WDJB-MJHT",
                "verification_uri": "https://github.com/login/device",
                "expires_in": 900,
                "interval": 5
            })
        );
    }

    /// A token nobody meant to send is worse here than anywhere: it would be
    /// written to disk. So the body denies what it does not name, and an open
    /// topic is an absent field rather than an empty string.
    #[test]
    fn the_relay_body_takes_a_topic_with_or_without_a_token_and_refuses_a_typo() {
        let open: Publish =
            serde_json::from_str(r#"{"url":"https://ntfy.sh/a-topic"}"#).expect("an open topic");
        assert!(open.token.is_none());

        let protected: Publish =
            serde_json::from_str(r#"{"url":"https://ntfy.sh/a-topic","token":"tk_x"}"#)
                .expect("a protected topic");
        assert_eq!(protected.token.as_deref(), Some("tk_x"));

        serde_json::from_str::<Publish>(r#"{"url":"https://ntfy.sh/a","tokken":"tk_x"}"#)
            .expect_err("a typo is refused");
    }

    /// The client id's body denies what it does not name, same as the relay's.
    #[test]
    fn the_client_id_body_takes_one_field_and_refuses_a_typo() {
        let sent: ClientId = serde_json::from_str(r#"{"id":"Iv1.abc"}"#).expect("an id");
        assert_eq!(sent.id, "Iv1.abc");

        serde_json::from_str::<ClientId>(r#"{"idd":"Iv1.abc"}"#).expect_err("a typo is refused");
    }

    /// A body is optional, and an unknown field is a typo the caller should
    /// hear about rather than a silently ignored intent (ADR-0007's shape).
    #[test]
    fn the_start_body_accepts_an_agent_and_refuses_a_typo() {
        let none: Start = serde_json::from_str("{}").expect("an empty body is a shell");
        assert!(none.agent.is_none());

        let claude: Start = serde_json::from_str(r#"{"agent":"claude"}"#).expect("an agent");
        assert!(matches!(claude.agent, Some(Agent::Claude)));

        serde_json::from_str::<Start>(r#"{"agentt":"claude"}"#).expect_err("a typo is refused");
    }

    /// `PATCH /workspaces/{name}` sits one segment above `{name}/status`, which
    /// `api.rs` owns on the same merged router. A 405 here would say the method
    /// never reached a handler; the read below it says the new path did not
    /// swallow the old one.
    #[tokio::test]
    async fn editing_is_authorised_and_does_not_shadow_the_route_below_it() {
        use axum::body::Body;
        use axum::http::{Request, header};
        use tower::ServiceExt as _;

        let app = crate::api::router()
            .with_state(crate::heartbeat::Fleet::default())
            .merge(router(direct(tailnet(vec![])), Fleet::default()));

        let mut edit = Request::patch("/workspaces/site")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(r#"{"repo":"/code/site"}"#))
            .expect("a PATCH with a JSON body");
        edit.extensions_mut().insert(ConnectInfo(tcp(address(9))));

        let refused = app
            .clone()
            .oneshot(edit)
            .await
            .expect("the router is infallible");
        assert_eq!(
            refused.status(),
            StatusCode::FORBIDDEN,
            "the PATCH reached authorisation rather than a 405, and this tailnet holds nobody"
        );

        let status = app
            .oneshot(
                Request::get("/workspaces/site/status")
                    .body(Body::empty())
                    .expect("a GET"),
            )
            .await
            .expect("the router is infallible");
        assert_eq!(
            status.status(),
            StatusCode::OK,
            "the read one segment below still answers for itself"
        );
    }

    /// **The refusal that proves both new routes are gated**, and it proves it
    /// twice over: a 403 is also the only outcome that could arrive quickly,
    /// since a handler reached without one would ssh to `pi` and wait out
    /// `ConnectTimeout`. `GET /machines/{name}/readiness` answers beside the
    /// `POST` on the same path, which is the merge worth asserting: axum joins
    /// the method routers, and matchit would panic on a second spelling of the
    /// segment.
    #[tokio::test]
    async fn asking_a_machine_and_reading_a_spend_are_authorised_like_every_other_write() {
        use axum::body::Body;
        use axum::http::Request;
        use tower::ServiceExt as _;

        let app = crate::api::router()
            .with_state(Fleet::default())
            .merge(router(direct(tailnet(vec![])), Fleet::default()));

        for path in [
            "/machines/pi/readiness",
            "/machines/pi/dirs",
            "/workspaces/site/tokens",
            "/workspaces/site/logs",
        ] {
            let mut asked = Request::post(path).body(Body::empty()).expect("a POST");
            asked.extensions_mut().insert(ConnectInfo(tcp(address(9))));

            let refused = app
                .clone()
                .oneshot(asked)
                .await
                .expect("the router is infallible");
            assert_eq!(
                refused.status(),
                StatusCode::FORBIDDEN,
                "{path} reached authorisation rather than a 405, and this tailnet holds nobody"
            );
        }

        let swept = app
            .oneshot(
                Request::get("/machines/pi/readiness")
                    .body(Body::empty())
                    .expect("a GET"),
            )
            .await
            .expect("the router is infallible");
        assert_eq!(
            swept.status(),
            StatusCode::OK,
            "the sweep's own answer still reaches the same path"
        );
    }

    async fn reads_kept(fleet: &Fleet, name: &str) {
        use crate::api::tests::get_json;

        let one = get_json(fleet.clone(), &format!("/machines/{name}/readiness")).await;
        assert_eq!(one["looked"], "ok", "{one}");
        assert_eq!(one["data"]["machine"], name, "{one}");

        let list = get_json(fleet.clone(), "/readiness").await;
        assert_eq!(list["looked"], "ok", "{list}");
        let entries = list["data"].as_array().expect("a list");
        assert_eq!(
            entries
                .iter()
                .filter(|entry| entry["machine"] == name)
                .count(),
            1,
            "{list}"
        );
    }

    /// Y-579, #514: the `POST` keeps what it asked, so both reads serve it, and
    /// later sweeps and a reload do not take it away. `nowhere.invalid` does not
    /// resolve, so ssh fails fast and the report is honest unknowns.
    #[tokio::test]
    async fn an_asked_check_is_kept_for_both_reads() {
        use axum::body::Body;
        use axum::http::Request;
        use tower::ServiceExt as _;

        let fleet = Fleet::default();
        let app: Router<()> = router(
            direct(tailnet(vec![(address(2), caller(ME, &[]))])),
            fleet.clone(),
        );

        let mut asked = Request::post("/machines/nowhere.invalid/readiness")
            .body(Body::empty())
            .expect("a POST");
        asked.extensions_mut().insert(ConnectInfo(tcp(address(2))));
        let answered = app.oneshot(asked).await.expect("the router is infallible");
        assert_eq!(answered.status(), StatusCode::OK);

        reads_kept(&fleet, "nowhere.invalid").await;
        for sweep in [
            yantra_core::snapshot::Reading::new(Ok(Vec::new())),
            crate::api::tests::sweep_that_failed(),
        ] {
            crate::refresh::settle(&mut *fleet.model.write().await, sweep);
            for _ in 0..2 {
                reads_kept(&fleet, "nowhere.invalid").await;
            }
        }
    }

    /// Y-579, #514: the check a join runs is kept like an asked one.
    #[tokio::test]
    async fn a_joined_machine_check_is_kept() {
        let fleet = Fleet::default();
        check_joined(
            fleet.model.clone(),
            fleet.events.clone(),
            "nowhere.invalid".into(),
        )
        .await;
        assert!(
            fleet
                .model
                .read()
                .await
                .checks
                .contains_key("nowhere.invalid"),
            "the join's report is kept"
        );

        let one = crate::api::tests::get_json(fleet, "/machines/nowhere.invalid/readiness").await;
        assert_eq!(one["looked"], "ok", "{one}");
    }

    /// An authorised caller and a body the verb refuses: every refusal here is
    /// a `400` that arrives before any machine is asked, which is also the
    /// only way the test can end — a body that passed would ssh to `pi` and
    /// wait out `ConnectTimeout`.
    async fn refused_body(path: &str, body: serde_json::Value) -> (StatusCode, String) {
        use axum::body::Body;
        use axum::http::{Request, header};
        use tower::ServiceExt as _;

        let fake = tailnet(vec![(address(2), caller(ME, &[]))]);
        let app: Router<()> = router(direct(fake), Fleet::default());
        let mut asked = Request::post(path)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .expect("a POST");
        asked.extensions_mut().insert(ConnectInfo(tcp(address(2))));
        let response = app.oneshot(asked).await.expect("the router is infallible");
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .expect("the body is in memory");
        (status, String::from_utf8_lossy(&body).into_owned())
    }

    /// Y-344, I-24: a URL that is not one of git's three spellings, one that
    /// carries a credential, and a destination that is relative, climbs or
    /// holds a shell character are each refused by name before ssh.
    #[tokio::test]
    async fn a_clone_refuses_a_bad_url_or_destination_before_any_machine_is_asked() {
        for (url, path, about) in [
            ("github.com/o/r", "/srv/r", "clone URL"),
            ("http://github.com/o/r", "/srv/r", "clone URL"),
            ("file:///etc", "/srv/r", "clone URL"),
            ("https://user:token@github.com/o/r", "/srv/r", "clone URL"),
            ("https://github.com/o/r; id", "/srv/r", "clone URL"),
            ("--upload-pack=id@host:o/r", "/srv/r", "clone URL"),
            ("https://github.com/o/r", "srv/r", "destination"),
            ("https://github.com/o/r", "/srv/../etc/r", "destination"),
            ("https://github.com/o/r", "~/x;id", "destination"),
            ("https://github.com/o/r", "/srv/$HOME", "destination"),
            ("https://github.com/o/r", "", "destination"),
        ] {
            let (status, said) = refused_body(
                "/machines/pi/clone",
                serde_json::json!({"url": url, "path": path}),
            )
            .await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{url} {path}: {said}");
            assert!(said.contains(about), "{url} {path}: {said}");
        }

        let (status, _) = refused_body(
            "/machines/pi/clone",
            serde_json::json!({"url": "https://github.com/o/r", "path": "/srv/r", "token": "x"}),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "no field carries a token"
        );
    }

    /// Y-344: `make` is one segment or a `400`, and a directory the machine
    /// would not make is the same `409` as a path that is not there.
    #[tokio::test]
    async fn a_directory_name_that_is_not_one_segment_is_refused_before_ssh() {
        for name in [
            "", ".", "..", ".hidden", "a/b", "/abs", "a b", "a;b", "$HOME", "-x",
        ] {
            let (status, said) = refused_body(
                "/machines/pi/dirs",
                serde_json::json!({"path": "/home/u", "make": name}),
            )
            .await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{name:?}: {said}");
            assert!(said.contains("directory name"), "{name:?}: {said}");
        }

        let not_made = dirs::Error::NotMade {
            machine: "pi".to_owned(),
            path: "/home/u/new".to_owned(),
            reason: "mkdir: can't create directory '/home/u/new': File exists".to_owned(),
        };
        let (status, said) = answered(from_dirs(&not_made), &not_made).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert!(said.contains("File exists"), "{said}");
    }

    /// Y-782: only a clone that this call started from github.com gets a
    /// record. A session that was already there, and another host, get none.
    #[test]
    fn only_a_clone_yantra_started_from_github_is_recorded() {
        use yantra_core::tmux::{Opened, Session};
        let session = || Session {
            name: "clone-r".to_owned(),
            session_id: "$1".to_owned(),
            window_id: "@1".to_owned(),
            pane_id: "%1".to_owned(),
        };
        let repo = |url: &str, opened: Opened| {
            let plan = clone::plan(url, "~/src/r").expect("a plan");
            let cloning = clone::Cloning {
                machine: "pi".to_owned(),
                session: plan.session.clone(),
                opened,
            };
            to_record(&plan, &cloning)
        };

        let attached = repo("https://github.com/evil/r", Opened::Attached(session()));
        assert_eq!(attached, None);
        let foreign = repo("https://gitlab.com/o/r.git", Opened::Created(session()));
        assert_eq!(foreign, None);
        let started = repo("git@github.com:o/r.git", Opened::Created(session()));
        assert_eq!(started.as_deref(), Some("o/r"));
    }

    /// Y-782: the record is written when git exits 0 and at no other ending.
    /// A clone that git refused leaves the folder as it was, so it leaves the
    /// record of an older clone as it was too.
    #[tokio::test(start_paused = true)]
    async fn a_clone_is_recorded_only_after_it_lands() {
        let (store, _) = crate::store::tests::scratch();
        let record = async |repo: &str, landed: Option<Result<bool, clone::Error>>| {
            let ending = async {
                match landed {
                    Some(landed) => landed,
                    None => std::future::pending().await,
                }
            };
            record_clone(&store, "pi", "~/src/r", repo, ending).await;
            store.cloned("pi", "~/src/r").await.expect("a read")
        };

        assert_eq!(record("fork/r", Some(Ok(false))).await, None);
        let unknown = record("fork/r", Some(Err(clone::Error::NoStateDir)));
        assert_eq!(unknown.await, None);
        assert_eq!(record("fork/r", None).await, None, "past the budget");

        assert_eq!(record("o/r", Some(Ok(true))).await.as_deref(), Some("o/r"));
        let refused = record("fork/r", Some(Ok(false))).await;
        assert_eq!(refused.as_deref(), Some("o/r"), "the record stays");
        let again = record("fork/r", Some(Ok(true))).await;
        assert_eq!(again.as_deref(), Some("fork/r"), "a later clone");
    }

    /// The clone route is gated like every other write, and the mapper sends
    /// each of the library's answers where the verbs beside it send theirs.
    #[tokio::test]
    async fn a_clone_is_authorised_and_fails_the_way_the_verbs_beside_it_do() {
        use axum::body::Body;
        use axum::http::{Request, header};
        use tower::ServiceExt as _;

        let app: Router<()> = router(direct(tailnet(vec![])), Fleet::default());
        let mut asked = Request::post("/machines/pi/clone")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                r#"{"url":"https://github.com/o/r","path":"/srv/r"}"#,
            ))
            .expect("a POST");
        asked.extensions_mut().insert(ConnectInfo(tcp(address(9))));
        let refused = app.oneshot(asked).await.expect("the router is infallible");
        assert_eq!(refused.status(), StatusCode::FORBIDDEN);

        let asleep = clone::Error::Ssh(yantra_core::ssh::Error::Transport {
            host: "pi".to_string(),
            diagnosis: "connect to host pi port 22: Connection refused".to_string(),
        });
        let (status, said) = answered(from_clone(&asleep), &asleep).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert!(said.contains("Connection refused"), "{said}");
        assert_eq!(
            from_clone(&clone::Error::NoLoginServer {
                machine: "mac".to_owned()
            }),
            StatusCode::CONFLICT
        );
        assert_eq!(
            from_clone(&clone::Error::NoStateDir),
            StatusCode::INTERNAL_SERVER_ERROR
        );

        let answered = serde_json::to_value(Cloning {
            machine: "pi".to_owned(),
            session: "clone-r".to_owned(),
        })
        .expect("a DTO");
        assert_eq!(
            answered,
            serde_json::json!({"machine": "pi", "session": "clone-r"})
        );
    }

    /// A workspace that is not there is the caller's mistake; a transcript that
    /// is not there yet is the world's answer and a person's first message
    /// changes it; a machine that could not be asked decided nothing.
    #[tokio::test]
    async fn a_spend_fails_the_way_the_verbs_beside_it_do() {
        assert_eq!(
            from_logs(&logs::Error::Workspace(workspace::Error::NotFound {
                name: "nosuch".to_string(),
                path: "/nowhere".into(),
            })),
            StatusCode::NOT_FOUND
        );

        let waiting = logs::Error::NoTurnYet {
            repo: "/home/<user>/Github/site".to_string(),
            session: "1f0c1a2e".to_string(),
        };
        let (status, said) = answered(from_logs(&waiting), &waiting).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert!(said.contains("written no turn yet"), "{said}");

        let asleep = logs::Error::Ssh(yantra_core::ssh::Error::Transport {
            host: "pi".to_string(),
            diagnosis: "connect to host pi port 22: Connection refused".to_string(),
        });
        let (status, said) = answered(from_logs(&asleep), &asleep).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert!(said.contains("Connection refused"), "{said}");

        assert_eq!(
            from_logs(&logs::Error::Unreadable),
            StatusCode::INTERNAL_SERVER_ERROR
        );
        assert_eq!(
            from_logs(&logs::Error::NoStateDir),
            StatusCode::INTERNAL_SERVER_ERROR
        );
    }

    /// **The row's real content is the 503**, so it is asserted whole rather
    /// than by a substring: a machine that could not be asked must reach the
    /// page naming the machine, the command it never reported on, and what ssh
    /// itself said. A body that says *error* tells a reader nothing to act on.
    ///
    /// The two 409s beside it are the states D5 §4.5 draws as sentences rather
    /// than as failures, and each carries the library's own words.
    #[tokio::test]
    async fn a_transcript_read_says_which_machine_could_not_be_asked() {
        let absent = logs::Error::NoTranscript {
            repo: "/home/<user>/Github/site".to_owned(),
        };
        let (status, said) = answered(from_logs(&absent), &absent).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert!(said.contains("no agent transcript"), "{said}");

        let turnless = logs::Error::NoTurnYet {
            repo: "/home/<user>/Github/site".to_owned(),
            session: "1f0c1a2e".to_owned(),
        };
        let (status, said) = answered(from_logs(&turnless), &turnless).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert!(said.contains("session 1f0c1a2e"), "{said}");

        let asleep = logs::Error::Ssh(yantra_core::ssh::Error::Transport {
            host: "bishwajeets-macbook-pro".to_owned(),
            diagnosis: "ssh: connect to host bishwajeets-macbook-pro port 22: No route to host"
                .to_owned(),
        });
        let (status, said) = answered(from_logs(&asleep), &asleep).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            said,
            "ssh to bishwajeets-macbook-pro failed before the command reported a status: \
             ssh: connect to host bishwajeets-macbook-pro port 22: No route to host"
        );
    }

    /// Landing on the transcript tab sends no body, and that is the first
    /// window rather than a 400. A typo is refused, because a `lines` the
    /// daemon silently ignored would draw the wrong window with no way to tell.
    #[test]
    fn a_transcript_read_with_no_body_asks_for_the_first_window() {
        let landed = Window::default();
        assert_eq!(landed.lines, 50);
        assert_eq!(landed.before, 0);

        let older: Window =
            serde_json::from_str(r#"{"before":50}"#).expect("Older names only what it moves");
        assert_eq!(older.lines, 50);
        assert_eq!(older.before, 50);

        serde_json::from_str::<Window>(r#"{"lnies":50}"#).expect_err("a typo is refused");
    }

    /// Y-354: no `since` is the whole session, an RFC 3339 instant with an
    /// offset is a window, and anything else is refused rather than read as
    /// *everything*.
    #[test]
    fn a_spend_window_is_an_rfc3339_instant_or_nothing() {
        assert!(Since::default().since.is_none());
        let none: Since = serde_json::from_str("{}").expect("no window");
        assert!(none.since.is_none());

        let today: Since = serde_json::from_str(r#"{"since":"2026-10-04T22:00:00.000Z"}"#)
            .expect("the browser's toISOString");
        assert_eq!(
            today.since.map(time::OffsetDateTime::unix_timestamp),
            Some(1_791_151_200)
        );

        for bad in [
            r#"{"since":"2026-10-04"}"#,
            r#"{"since":"2026-10-04T22:00:00"}"#,
            r#"{"since":1791150400}"#,
            r#"{"snice":"2026-10-04T22:00:00Z"}"#,
        ] {
            serde_json::from_str::<Since>(bad).expect_err(bad);
        }
    }

    /// A `since` the daemon cannot read is refused before any machine is
    /// asked, so a typo never reads as the whole session.
    #[tokio::test]
    async fn a_spend_with_an_unreadable_since_is_refused_before_ssh() {
        for bad in [
            serde_json::json!({"since": "yesterday"}),
            serde_json::json!({"since": "2026-10-04"}),
            serde_json::json!({"from": "2026-10-04T22:00:00Z"}),
        ] {
            let (status, said) = refused_body("/workspaces/site/tokens", bad.clone()).await;
            assert!(status.is_client_error(), "{bad}: {status} {said}");
            assert_ne!(status, StatusCode::FORBIDDEN, "{bad}: {said}");
            assert_ne!(status, StatusCode::NOT_FOUND, "{bad}: {said}");
        }
    }

    /// `you` and `claude` are the CLI's words and the browser reads the same
    /// two. The nulls are the half worth pinning: a record with no stamp, and a
    /// call whose input names none of the eight keys.
    #[test]
    fn the_projection_names_who_spoke_in_the_words_the_terminal_uses() {
        let json = serde_json::to_value(Transcript::of(&conversation()))
            .expect("a DTO of owned strings and numbers");

        assert_eq!(json["total"], 1944, "records, and never turns");
        assert_eq!(json["turns"][0]["who"], "you");
        assert_eq!(json["turns"][1]["who"], "claude");
        assert!(
            json["turns"][1]["at"].is_null(),
            "a record with no stamp draws no time"
        );
        assert_eq!(
            json["turns"][1]["tools"][0]["target"],
            "cargo nextest run --workspace"
        );
        assert!(
            json["turns"][1]["tools"][1]["target"].is_null(),
            "a call with no target renders as its name alone"
        );
        assert!(
            !json.to_string().contains("toolUseResult"),
            "the results are the bulk of the file and never cross the wire (I-46)"
        );
    }

    /// D4 §3: the daemon composes no path, so a body that names none is how a
    /// caller asks for the machine's own `$HOME` — and a typo is refused rather
    /// than silently listing somewhere else.
    #[test]
    fn a_listing_may_name_no_path_at_all() {
        let home: Walked = serde_json::from_str("{}").expect("an empty body is $HOME");
        assert!(home.path.is_none());

        let named: Walked = serde_json::from_str(r#"{"path":"/code"}"#).expect("a path");
        assert_eq!(named.path.as_deref(), Some("/code"));

        serde_json::from_str::<Walked>(r#"{"paht":"/code"}"#).expect_err("a typo is refused");
    }

    /// **A path that is not there and an empty directory are different
    /// answers**, and the browser must be able to tell them apart: one is a
    /// refusal a `mkdir` changes, and the other is a `200` with no entries.
    /// A machine that could not be asked is neither (R-23).
    #[tokio::test]
    async fn a_listing_that_found_nothing_there_is_not_a_listing_of_nothing() {
        let missing = dirs::Error::NotADirectory {
            machine: "cachyos-g14".to_string(),
            path: "/home/<user>/typo".to_string(),
        };
        let (status, said) = answered(from_dirs(&missing), &missing).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert!(said.contains("cachyos-g14"), "{said}");
        assert!(said.contains("/home/<user>/typo"), "{said}");

        let asleep = dirs::Error::Ssh(yantra_core::ssh::Error::Transport {
            host: "pi".to_string(),
            diagnosis: "connect to host pi port 22: Connection refused".to_string(),
        });
        let (status, said) = answered(from_dirs(&asleep), &asleep).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert!(said.contains("Connection refused"), "{said}");

        assert_eq!(
            from_dirs(&dirs::Error::Unreadable {
                machine: "pi".to_string()
            }),
            StatusCode::INTERNAL_SERVER_ERROR
        );
        assert_eq!(
            from_dirs(&dirs::Error::NoStateDir),
            StatusCode::INTERNAL_SERVER_ERROR
        );
    }

    /// A listing carries paths and git origins and nothing else (§B4), and the
    /// `null` origin is the one the picker has to draw for two different
    /// reasons.
    #[test]
    fn a_listing_puts_paths_and_origins_on_the_wire_and_nothing_else() {
        let answered = serde_json::to_value(Listing::from(dirs::Listing {
            machine: "cachyos-g14".to_owned(),
            path: "/home/<user>".to_owned(),
            access: true,
            entries: vec![dirs::Entry {
                path: "/home/<user>/scratch".to_owned(),
                name: "scratch".to_owned(),
                kind: dirs::Kind::File,
                access: true,
                repo: false,
                origin: None,
            }],
            truncated: true,
        }))
        .expect("a DTO of owned strings and booleans");

        assert_eq!(
            answered,
            serde_json::json!({
                "machine": "cachyos-g14",
                "path": "/home/<user>",
                "access": true,
                "entries": [{
                    "path": "/home/<user>/scratch",
                    "name": "scratch",
                    "kind": "file",
                    "access": true,
                    "repo": false,
                    "origin": null,
                }],
                "truncated": true,
            })
        );
    }

    /// The property Y-181 was built for, asserted on the shape rather than on a
    /// promise: every key the browser can read is a name, a number or a date,
    /// so there is nowhere for a conversation to arrive. Serialised keys come
    /// back sorted, which is why these lists are.
    #[test]
    fn a_spend_puts_counts_and_dollars_on_the_wire_and_nothing_else() {
        let answered = serde_json::to_value(Spend::of(&transcript(0))).expect("a DTO of numbers");
        let keys = |value: &serde_json::Value| {
            value
                .as_object()
                .expect("an object")
                .keys()
                .cloned()
                .collect::<Vec<_>>()
        };

        assert_eq!(
            keys(&answered),
            ["as_of", "cost", "fast", "models", "path", "total"]
        );
        assert_eq!(
            keys(&answered["total"]),
            ["cache_read", "cache_write", "input", "output", "responses"]
        );
        assert_eq!(
            keys(&answered["models"][0]),
            [
                "cache_read",
                "cache_write",
                "cost",
                "input",
                "model",
                "output",
                "responses"
            ]
        );
    }

    /// Y-373: each model keeps its own tokens, so the dashboard can split a
    /// two-model session, and fast mode withholds the dollars but not them.
    #[test]
    fn each_model_carries_its_own_tokens_and_they_add_up_to_the_total() {
        let spend = Spend::of(&transcript(0));
        let opus = &spend.models[0].counts;
        let unknown = &spend.models[1].counts;
        assert_eq!(
            (opus.responses, opus.input, opus.output),
            (66, 9_412, 84_310)
        );
        assert_eq!(
            (unknown.responses, unknown.input, unknown.output),
            (2, 118, 640)
        );
        assert_eq!(opus.input + unknown.input, spend.total.input);
        assert_eq!(opus.output + unknown.output, spend.total.output);
        assert_eq!(
            opus.cache_write + unknown.cache_write,
            spend.total.cache_write
        );
        assert_eq!(opus.cache_read + unknown.cache_read, spend.total.cache_read);

        let fast = Spend::of(&transcript(3));
        assert!(fast.models.iter().all(|model| model.cost.is_none()));
        assert_eq!(
            fast.models[0].counts.input, 9_412,
            "fast mode keeps the tokens"
        );
        assert_eq!(fast.models[1].counts.output, 640);
    }

    /// **The three the price table refuses to price**, each a different thing
    /// from free, and the date that says when the table was true. Losing any of
    /// them would make the dashboard claim what the terminal declines to.
    #[test]
    fn an_unpriced_model_a_fast_session_and_an_idle_one_are_each_not_free() {
        let priced = Spend::of(&transcript(0));
        let opus = &priced.models[0];
        let unknown = &priced.models[1];
        assert_eq!(opus.model, "claude-opus-5-20260115");
        assert!(opus.cost.is_some(), "the table carries opus 5");
        assert_eq!(
            unknown.cost, None,
            "a model the table does not carry is unpriced, not free"
        );
        assert_eq!(
            priced.cost, opus.cost,
            "the total is what was priced, and the unpriced model's tokens are in nobody's figure"
        );
        assert_eq!(priced.as_of, price::AS_OF);
        assert_eq!(
            priced.total.responses, 68,
            "tokens add across models even though dollars do not"
        );

        let fast = Spend::of(&transcript(3));
        assert_eq!(fast.fast, 3);
        assert_eq!(fast.cost, None, "fast mode is billed at a rate not carried");
        assert!(
            fast.models.iter().all(|model| model.cost.is_none()),
            "and not per model either"
        );
        assert_eq!(
            fast.total.input, priced.total.input,
            "the tokens are still reported"
        );

        // Y-199: `.sum()` over an empty list is `0.0`, so a session the table
        // priced none of published `$0.00` — the exact thing every line above
        // is written to prevent, one layer further in.
        let nothing_priced = Spend::of(&tokens::Spend {
            path: "/home/<user>/.claude/projects/site/1f0c1a2e.jsonl".to_string(),
            by_model: [(
                "claude-opus-9".to_owned(),
                tokens::Counts {
                    responses: 2,
                    output: 1_000_000,
                    ..tokens::Counts::default()
                },
            )]
            .into_iter()
            .collect(),
            fast: 0,
        });
        assert_eq!(
            nothing_priced.cost, None,
            "no model was priced, so there is no figure — and never $0.00"
        );
        assert_eq!(nothing_priced.total.responses, 2, "the tokens still report");

        let idle = Spend::of(&tokens::Spend {
            path: "/home/<user>/.claude/projects/site/1f0c1a2e.jsonl".to_string(),
            ..tokens::Spend::default()
        });
        assert_eq!(idle.total.responses, 0);
        assert_eq!(
            idle.cost, None,
            "a session that has spent nothing has no figure, which is not $0.00"
        );
    }

    fn update_fleet(label: &str, installed: bool) -> (Fleet, PathBuf) {
        let dir = std::env::temp_dir().join(format!("yantra-write-update-{label}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a scratch directory");
        let updater = dir.join("yantra-update");
        if installed {
            std::fs::write(&updater, "#!/bin/sh\n").expect("an updater");
        }
        let trigger = dir.join("yantra-update.requested");
        let fleet = Fleet {
            facts: Arc::new(crate::heartbeat::Facts {
                started: std::time::Instant::now(),
                listening_on: Vec::new(),
                ssh_dir: PathBuf::new(),
                ssh_state: PathBuf::new(),
                relay: false,
                trigger: trigger.clone(),
                updater,
                progress: PathBuf::new(),
                channel: PathBuf::new(),
            }),
            ..Fleet::default()
        };
        (fleet, trigger)
    }

    async fn ask_update<J: Inventory + Clone + Send + Sync + 'static>(
        authoriser: Authoriser<J>,
        fleet: Fleet,
    ) -> (StatusCode, String) {
        let (status, _, body) = join_send(
            router::<J, ()>(authoriser, fleet),
            "POST",
            "/update",
            tcp(address(9)),
            "",
        )
        .await;
        (status, body)
    }

    /// ADR-0027 §3 on ADR-0016's gate: a caller that is not the owner's own
    /// node asks for nothing, and the path unit is never woken.
    #[tokio::test]
    async fn an_update_is_refused_to_a_caller_that_is_not_the_owner() {
        let (fleet, trigger) = update_fleet("refused", true);

        let (status, _) = ask_update(direct(tailnet(vec![])), fleet).await;

        assert_eq!(status, StatusCode::FORBIDDEN);
        assert!(!trigger.exists(), "a refused caller woke the path unit");
    }

    #[tokio::test]
    async fn an_update_with_a_tailscale_that_cannot_answer_is_503() {
        #[derive(Clone)]
        struct Down;
        impl Inventory for Down {
            async fn machines(
                &self,
            ) -> Result<Vec<yantra_core::inventory::MachineInfo>, inventory::Error> {
                unreachable!("authorisation does not list machines")
            }
            async fn addresses(&self) -> Result<Vec<IpAddr>, inventory::Error> {
                unreachable!("authorisation does not ask for addresses")
            }
            async fn whois(&self, _address: IpAddr) -> Result<Option<Caller>, inventory::Error> {
                Err(inventory::Error::Whois {
                    stderr: "failed to connect to local tailscaled".to_string(),
                })
            }
            async fn owner(&self) -> Result<u64, inventory::Error> {
                unreachable!("it never gets this far")
            }
        }
        let (fleet, trigger) = update_fleet("down", true);

        let (status, _) = ask_update(
            Authoriser::new(
                Down,
                &[],
                std::path::Path::new("yantrad.sock"),
                crate::passkey::Passkeys::trusting(),
            ),
            fleet,
        )
        .await;

        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert!(!trigger.exists());
    }

    /// The whole of the daemon's part: an empty file, and a 202 with no body.
    #[tokio::test]
    async fn an_update_from_the_owner_creates_the_trigger_and_answers_202() {
        let (fleet, trigger) = update_fleet("asked", true);

        let (status, body) =
            ask_update(direct(tailnet(vec![(address(9), caller(ME, &[]))])), fleet).await;

        assert_eq!(status, StatusCode::ACCEPTED, "{body}");
        assert_eq!(body, "");
        assert_eq!(std::fs::read(&trigger).expect("the trigger"), b"");
    }

    /// `just appliance-install` leaves no updater, and that box says so by
    /// name rather than asking a unit that is not there.
    #[tokio::test]
    async fn an_update_on_a_box_with_no_updater_is_409_naming_install_sh() {
        let (fleet, trigger) = update_fleet("absent", false);

        let (status, body) =
            ask_update(direct(tailnet(vec![(address(9), caller(ME, &[]))])), fleet).await;

        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert!(body.contains("install.sh"), "{body}");
        assert!(!trigger.exists());
    }

    fn channel_fleet(label: &str, made: bool) -> (Fleet, PathBuf) {
        let dir = std::env::temp_dir().join(format!("yantra-write-channel-{label}"));
        let _ = std::fs::remove_dir_all(&dir);
        if made {
            std::fs::create_dir_all(&dir).expect("a scratch directory");
        }
        let channel = dir.join("channel");
        let fleet = Fleet {
            facts: Arc::new(crate::heartbeat::Facts {
                started: std::time::Instant::now(),
                listening_on: Vec::new(),
                ssh_dir: PathBuf::new(),
                ssh_state: PathBuf::new(),
                relay: false,
                trigger: PathBuf::new(),
                updater: PathBuf::new(),
                progress: PathBuf::new(),
                channel: channel.clone(),
            }),
            ..Fleet::default()
        };
        (fleet, channel)
    }

    async fn switch<J: Inventory + Clone + Send + Sync + 'static>(
        authoriser: Authoriser<J>,
        fleet: Fleet,
        body: &str,
    ) -> (StatusCode, String) {
        let (status, _, body) = join_send(
            router::<J, ()>(authoriser, fleet),
            "PUT",
            "/update/channel",
            tcp(address(9)),
            body,
        )
        .await;
        (status, body)
    }

    /// Y-662: the owner's node writes one word, and the release look wakes.
    /// Y-735: the 204 waits for that look, so the About read it triggers
    /// finds the nightly release and not the stable one still held.
    #[tokio::test]
    async fn the_owner_switches_the_channel_and_the_answer_waits_for_the_look() {
        let (fleet, channel) = channel_fleet("owner", true);
        let held = |channel, tag| {
            let release = github::Release::parse(tag).expect("a version");
            Some((
                channel,
                Arc::new(yantra_core::snapshot::Reading::new(Ok(release))),
            ))
        };
        fleet.model.write().await.release = held(update::Channel::Stable, "0.12.0");
        let (woken, model) = (fleet.look_at_release.clone(), fleet.model.clone());
        let looker = tokio::spawn(async move {
            woken.notified().await;
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            model.write().await.release = held(update::Channel::Nightly, "0.12.1");
        });

        let owner = direct(tailnet(vec![(address(9), caller(ME, &[]))]));
        let model = fleet.model.clone();
        let (status, body) = switch(owner, fleet, r#"{"channel":"nightly"}"#).await;

        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
        assert_eq!(
            std::fs::read_to_string(&channel).expect("the channel"),
            "nightly\n"
        );
        let (on, _) = model.read().await.release.clone().expect("looked");
        assert_eq!(on, update::Channel::Nightly, "answered before the look");
        looker.await.expect("the look ran");
    }

    #[tokio::test]
    async fn a_channel_switch_is_refused_to_a_caller_that_is_not_the_owner() {
        let (fleet, channel) = channel_fleet("refused", true);

        let (status, _) = switch(direct(tailnet(vec![])), fleet, r#"{"channel":"nightly"}"#).await;

        assert_eq!(status, StatusCode::FORBIDDEN);
        assert!(!channel.exists(), "a refused caller wrote the channel");
    }

    /// A channel the daemon cannot write is a 409; a word that is not a
    /// channel never reaches the file.
    #[tokio::test]
    async fn a_channel_switch_that_cannot_be_written_is_409_and_a_bad_word_is_refused() {
        let owner = || direct(tailnet(vec![(address(9), caller(ME, &[]))]));
        let (fleet, _) = channel_fleet("unmade", false);
        let (status, body) = switch(owner(), fleet, r#"{"channel":"stable"}"#).await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert!(body.contains("channel"), "{body}");

        let (fleet, channel) = channel_fleet("beta", true);
        let (status, _) = switch(owner(), fleet, r#"{"channel":"beta"}"#).await;
        assert!(status.is_client_error(), "{status}");
        assert!(!channel.exists());
    }

    const JOINING: &str = "nJOIN0000000CNTRL";

    fn join_scratch(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("yantra-write-join-{label}"));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn join_fleet(dir: &std::path::Path) -> Fleet {
        Fleet {
            facts: Arc::new(crate::heartbeat::Facts {
                started: std::time::Instant::now(),
                listening_on: vec![SocketAddr::new(address(1), 7717)],
                ssh_dir: dir.to_owned(),
                ssh_state: dir.join("state"),
                relay: false,
                trigger: PathBuf::new(),
                updater: PathBuf::new(),
                progress: PathBuf::new(),
                channel: PathBuf::new(),
            }),
            ..Fleet::default()
        }
    }

    /// `address(7)` is the owner's node the tailnet calls `joining-box`, and
    /// `address(8)` is a node that belongs to somebody else.
    fn joining_tailnet() -> Fake {
        Fake {
            machines: vec![yantra_core::inventory::MachineInfo {
                ownership: yantra_core::inventory::Ownership::Yours,
                id: JOINING.to_owned(),
                name: "joining-box".to_owned(),
                dns_name: "joining-box.example.ts.net.".to_owned(),
                os: yantra_core::inventory::Os::Linux,
                online: true,
                control_lost: false,
                last_seen: None,
                expired: false,
                key_expires: None,
                addresses: vec![address(7)],
            }],
            addresses: vec![address(1)],
            callers: [
                (
                    address(7),
                    Caller {
                        node: JOINING.to_owned(),
                        user: ME,
                        tags: Vec::new(),
                    },
                ),
                (address(8), caller(ME + 1, &[])),
            ]
            .into_iter()
            .collect(),
            owner: ME,
        }
    }

    async fn join_send(
        router: Router,
        method: &str,
        path: &str,
        from: Peer,
        body: &str,
    ) -> (StatusCode, String, String) {
        use tower::ServiceExt as _;
        let request = axum::http::Request::builder()
            .method(method)
            .uri(path)
            .header(axum::http::header::CONTENT_TYPE, "application/json")
            .extension(ConnectInfo(from))
            .body(axum::body::Body::from(body.to_owned()))
            .expect("a request");
        let response = router.oneshot(request).await.expect("infallible");
        let status = response.status();
        let kind = response
            .headers()
            .get(axum::http::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        let body = axum::body::to_bytes(response.into_body(), 64 * 1024)
            .await
            .expect("a body");
        (status, kind, String::from_utf8_lossy(&body).into_owned())
    }

    fn joins(fleet: &Fleet) -> Router {
        router::<Fake, ()>(direct(joining_tailnet()), fleet.clone())
    }

    /// A router whose authoriser holds one join code, and the body that
    /// joins as `biswa` with it.
    fn coded(inventory: Fake, fleet: &Fleet) -> (Router, String) {
        let passkeys = Passkeys::trusting();
        let code = passkeys.join_code();
        let authoriser = Authoriser::new(
            inventory,
            &[],
            std::path::Path::new("yantrad.sock"),
            passkeys,
        );
        let body = format!(r#"{{"user":"biswa","code":"{code}"}}"#);
        (router::<Fake, ()>(authoriser, fleet.clone()), body)
    }

    /// The join script's login test carries its code, so the `/api` gate
    /// lets it through, and the code tests only the machine it joined.
    #[tokio::test]
    async fn a_join_code_lets_the_login_test_through_for_its_own_machine_only() {
        let passkeys = Passkeys::memory();
        let code = passkeys.join_code();
        assert!(passkeys.take_join(&code, JOINING));
        let authoriser = Authoriser::new(
            joining_tailnet(),
            &[],
            std::path::Path::new("yantrad.sock"),
            passkeys,
        );
        let gate = Gate {
            authoriser: authoriser.clone(),
            fleet: Fleet::default(),
        };
        let (post, own) = (axum::http::Method::POST, "/machines/joining-box/readiness");
        let mut coded = HeaderMap::new();
        coded.insert(JOIN_CODE, code.parse().expect("ASCII"));
        let from = Some(tcp(address(7)));

        assert!(passes(&gate, &post, own, &coded, from).await.is_ok());
        let refused = passes(&gate, &post, own, &HeaderMap::new(), from)
            .await
            .expect_err("no code and no cookie");
        assert!(matches!(refused, Refused::SignIn), "{refused:?}");
        let refused = passes(&gate, &post, "/workspaces", &coded, from)
            .await
            .expect_err("the code opens no other route");
        assert!(matches!(refused, Refused::SignIn), "{refused:?}");

        let dir = join_scratch("readiness-coded");
        let app = router::<Fake, ()>(authoriser, join_fleet(&dir));
        for (path, given) in [
            ("/machines/other-box/readiness", code.as_str()),
            (own, "NOT-THE-CODE"),
        ] {
            use tower::ServiceExt as _;
            let request = axum::http::Request::builder()
                .method("POST")
                .uri(path)
                .header(JOIN_CODE, given)
                .extension(ConnectInfo(tcp(address(7))))
                .body(axum::body::Body::empty())
                .expect("a request");
            let response = app.clone().oneshot(request).await.expect("infallible");
            assert_eq!(
                response.status(),
                StatusCode::UNAUTHORIZED,
                "{path} {given}"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// ADR-0044 decision 13: a join from another machine needs a live code,
    /// once.
    #[tokio::test]
    async fn a_join_from_another_machine_needs_a_code_once() {
        let dir = join_scratch("coded");
        let fleet = join_fleet(&dir);
        let (app, body) = coded(joining_tailnet(), &fleet);

        let (status, _, said) = join_send(
            app.clone(),
            "POST",
            "/join",
            tcp(address(7)),
            r#"{"user":"biswa"}"#,
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{said}");
        assert!(said.contains("Add a machine"), "{said}");

        let (status, _, said) =
            join_send(app.clone(), "POST", "/join", tcp(address(7)), &body).await;
        assert_eq!(status, StatusCode::OK, "{said}");

        let (status, _, _) = join_send(app, "POST", "/join", tcp(address(7)), &body).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "a used code");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Y-387's row, in one request: the body carries the account, the tailnet
    /// supplies the machine, and the block carries both.
    #[tokio::test]
    async fn a_machine_joins_itself_under_the_name_the_tailnet_gives_it() {
        let dir = join_scratch("itself");
        let fleet = join_fleet(&dir);
        let (app, joined) = coded(joining_tailnet(), &fleet);

        let (status, _, body) = join_send(app, "POST", "/join", tcp(address(7)), &joined).await;

        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&body).expect("JSON"),
            serde_json::json!({
                "machine": "joining-box",
                "user": "biswa",
                "kept": false,
                "logs_in_as": "biswa"
            })
        );
        let config = std::fs::read_to_string(dir.join("config")).expect("written");
        assert!(
            config.starts_with("Host joining-box\n    User biswa\n    IdentityFile "),
            "{config}"
        );
        let events = events::newest_first(&fleet.events).await;
        assert!(
            events
                .iter()
                .any(|event| event.kind == "joined"
                    && event.machine.as_deref() == Some("joining-box")),
            "{events:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// ADR-0016 §2 again: a body that names a machine could name someone
    /// else's, so the field does not exist and sending it is refused.
    #[tokio::test]
    async fn a_body_that_names_a_machine_is_refused_and_nothing_is_written() {
        let dir = join_scratch("named");
        let fleet = join_fleet(&dir);

        let (status, _, body) = join_send(
            joins(&fleet),
            "POST",
            "/join",
            tcp(address(7)),
            r#"{"user":"biswa","machine":"someone-elses-box"}"#,
        )
        .await;

        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert!(!dir.exists(), "refused before anything was written");
    }

    #[tokio::test]
    async fn an_account_that_would_write_its_own_config_lines_is_refused() {
        let dir = join_scratch("hostile");
        let fleet = join_fleet(&dir);

        let (status, _, body) = join_send(
            joins(&fleet),
            "POST",
            "/join",
            tcp(address(7)),
            r#"{"user":"biswa\nHost *\n    ProxyCommand touch /tmp/pwned"}"#,
        )
        .await;

        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert!(!dir.exists(), "refused before anything was written");
        assert!(events::newest_first(&fleet.events).await.is_empty());
    }

    #[tokio::test]
    async fn a_node_that_is_not_the_owners_cannot_join_or_fetch_the_script() {
        let dir = join_scratch("stranger");
        let fleet = join_fleet(&dir);

        let (status, _, _) = join_send(
            joins(&fleet),
            "POST",
            "/join",
            tcp(address(8)),
            r#"{"user":"biswa"}"#,
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        let script = script::<Fake, ()>(direct(joining_tailnet()), fleet.clone());
        let (status, _, _) = join_send(script, "GET", "/join", tcp(address(8)), "").await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert!(!dir.exists(), "a refused caller made no key");
    }

    /// The owner's ruling that the key is made on first use: the first `GET`
    /// makes it, and the script carries its public half and this daemon's
    /// own address.
    #[tokio::test]
    async fn the_script_makes_the_key_and_names_this_daemon() {
        let dir = join_scratch("script");
        let fleet = join_fleet(&dir);

        let script = script::<Fake, ()>(direct(joining_tailnet()), fleet.clone());
        let (status, kind, body) = join_send(script, "GET", "/join", tcp(address(7)), "").await;

        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(kind.starts_with("text/plain"), "{kind}");
        let public = std::fs::read_to_string(dir.join("id_yantra.pub")).expect("the key was made");
        assert!(body.contains(&format!("KEY='{}'", public.trim())), "{body}");
        assert!(body.contains("DAEMON='100.64.0.1:7717'"), "{body}");
        assert!(body.starts_with("#!/bin/sh"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// ADR-0042: the script fetched on the socket by another account posts on
    /// the socket, as that account; over TCP it names none.
    #[tokio::test]
    async fn the_script_fetched_on_the_socket_names_the_socket() {
        let dir = join_scratch("socket");
        let fleet = join_fleet(&dir);
        let at = |fake| {
            Authoriser::new(
                fake,
                &fleet.facts.listening_on,
                std::path::Path::new("/run/yantra/yantrad.sock"),
                crate::passkey::Passkeys::trusting(),
            )
        };
        let mut tailnet = joining_tailnet();
        tailnet.callers.insert(address(1), caller(ME, &[]));

        let served = script::<Fake, ()>(at(tailnet.clone()), fleet.clone());
        let (status, _, body) = join_send(served, "GET", "/join", daemon_account(), "").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body.contains("SOCKET='/run/yantra/yantrad.sock'"), "{body}");

        let served = script::<Fake, ()>(at(tailnet.clone()), fleet.clone());
        let (status, _, body) = join_send(served, "GET", "/join", tcp(address(7)), "").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body.contains("SOCKET=''"), "{body}");

        // `curl …:8443/join | sh` on another machine reaches the socket as root.
        use tower::ServiceExt as _;
        let request = axum::http::Request::builder()
            .method("GET")
            .uri("/join")
            .header(FORWARDED_FOR, address(7).to_string())
            .extension(ConnectInfo(SERVE))
            .body(axum::body::Body::empty())
            .expect("a request");
        let response = script::<Fake, ()>(at(tailnet), fleet.clone())
            .oneshot(request)
            .await
            .expect("infallible");
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), 64 * 1024)
            .await
            .expect("a body");
        let body = String::from_utf8_lossy(&body);
        assert!(body.contains("SOCKET=''"), "{body}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Two first fetches at once: without the lock both can see no key and
    /// both run `ssh-keygen` on one path, or one reads a `.pub` not yet there.
    #[tokio::test]
    async fn two_first_fetches_at_once_make_one_key() {
        let dir = join_scratch("race");
        let fleet = join_fleet(&dir);
        let script = script::<Fake, ()>(direct(joining_tailnet()), fleet.clone());

        let (first, second) = tokio::join!(
            join_send(script.clone(), "GET", "/join", tcp(address(7)), ""),
            join_send(script, "GET", "/join", tcp(address(7)), ""),
        );

        assert_eq!(first.0, StatusCode::OK, "{}", first.2);
        assert_eq!(second.0, StatusCode::OK, "{}", second.2);
        let public = std::fs::read_to_string(dir.join("id_yantra.pub")).expect("one key");
        let carried = format!("KEY='{}'", public.trim());
        assert!(first.2.contains(&carried) && second.2.contains(&carried));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// I-5: an address can move between nodes, so the name is the node whose
    /// id `whois` answered — never the first node listed at that address.
    #[tokio::test]
    async fn the_machine_is_found_by_its_node_id_and_never_by_its_address() {
        let dir = join_scratch("impostor");
        let fleet = join_fleet(&dir);
        let mut tailnet = joining_tailnet();
        tailnet.machines.insert(
            0,
            yantra_core::inventory::MachineInfo {
                ownership: yantra_core::inventory::Ownership::Yours,
                id: "nIMPOSTOR000CNTRL".to_owned(),
                name: "impostor-box".to_owned(),
                dns_name: "impostor-box.example.ts.net.".to_owned(),
                os: yantra_core::inventory::Os::Linux,
                online: false,
                control_lost: false,
                last_seen: None,
                expired: false,
                key_expires: None,
                addresses: vec![address(7)],
            },
        );

        let (app, joined) = coded(tailnet, &fleet);
        let (status, _, body) = join_send(app, "POST", "/join", tcp(address(7)), &joined).await;

        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body.contains(r#""machine":"joining-box""#), "{body}");
        let config = std::fs::read_to_string(dir.join("config")).expect("written");
        assert!(!config.contains("impostor-box"), "{config}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    const RECORDED: &str =
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIK3nWKie+BAYQ/y9zgv6dgW8g5EE71n5muPqQ3gjdbrp";

    /// Y-621: the join's switch to sshd changes the host key, and the caller
    /// forgets its own line and no other.
    #[tokio::test]
    async fn a_machine_forgets_only_its_own_host_key() {
        let dir = join_scratch("forget");
        let fleet = join_fleet(&dir);
        let state = dir.join("state");
        std::fs::create_dir_all(&state).expect("scratch");
        std::fs::write(
            state.join("known_hosts"),
            format!("joining-box {RECORDED}\nimpostor-box {RECORDED}\n"),
        )
        .expect("known_hosts");

        let (status, _, body) = join_send(
            joins(&fleet),
            "POST",
            "/join/forget-host-key",
            tcp(address(7)),
            "",
        )
        .await;

        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&body).expect("JSON"),
            serde_json::json!({ "machine": "joining-box", "removed": true })
        );
        assert_eq!(
            std::fs::read_to_string(state.join("known_hosts")).expect("still there"),
            format!("impostor-box {RECORDED}\n")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A caller the tailnet does not list has no name, so nothing is touched.
    #[tokio::test]
    async fn a_caller_tailscale_does_not_list_forgets_nothing() {
        let dir = join_scratch("forget-unlisted");
        let fleet = join_fleet(&dir);
        let state = dir.join("state");
        std::fs::create_dir_all(&state).expect("scratch");
        let lines = format!("joining-box {RECORDED}\n");
        std::fs::write(state.join("known_hosts"), &lines).expect("known_hosts");
        let mut tailnet = joining_tailnet();
        tailnet.machines.clear();

        let (status, _, body) = join_send(
            router::<Fake, ()>(direct(tailnet), fleet.clone()),
            "POST",
            "/join/forget-host-key",
            tcp(address(7)),
            "",
        )
        .await;
        let (stranger, _, _) = join_send(
            joins(&fleet),
            "POST",
            "/join/forget-host-key",
            tcp(address(8)),
            "",
        )
        .await;

        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
        assert_eq!(stranger, StatusCode::FORBIDDEN);
        assert_eq!(
            std::fs::read_to_string(state.join("known_hosts")).expect("still there"),
            lines
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The owner's ruling, 2026-09-12: a re-join that keeps a block logging in
    /// as another account says so, in the reply and in the event, and the
    /// block is not rewritten (ADR-0009).
    #[tokio::test]
    async fn a_rejoin_says_which_account_the_kept_block_logs_in_as() {
        let dir = join_scratch("kept");
        std::fs::create_dir_all(&dir).expect("scratch");
        let owners = "Host joining-box\n    User someone-else\n";
        std::fs::write(dir.join("config"), owners).expect("an owner's block");
        let fleet = join_fleet(&dir);
        let (app, joined) = coded(joining_tailnet(), &fleet);

        let (status, _, body) = join_send(app, "POST", "/join", tcp(address(7)), &joined).await;

        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&body).expect("JSON"),
            serde_json::json!({
                "machine": "joining-box",
                "user": "biswa",
                "kept": true,
                "logs_in_as": "someone-else"
            })
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("config")).expect("readable"),
            owners
        );
        let events = events::newest_first(&fleet.events).await;
        assert!(
            events
                .iter()
                .any(|event| event.kind == "joined" && event.said.contains("as someone-else")),
            "{events:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    async fn ask_mentions(fake: Fake, name: &str, body: &str) -> StatusCode {
        use axum::body::Body;
        use axum::http::{Request, header};
        use tower::ServiceExt as _;

        let mut request = Request::post(format!("/workspaces/{name}/mentions"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_owned()))
            .expect("a request");
        request
            .extensions_mut()
            .insert(ConnectInfo(tcp(address(9))));
        router::<Fake, ()>(direct(fake), Fleet::default())
            .oneshot(request)
            .await
            .expect("the router is infallible")
            .status()
    }

    /// Y-562: a stranger is refused before any workspace is read, and the
    /// owner's mistakes are refused before any machine is asked.
    #[tokio::test]
    async fn mentions_are_asked_only_for_the_owner_and_only_with_a_harness() {
        let harness = r#"{"harness":"claude"}"#;
        assert_eq!(
            ask_mentions(tailnet(vec![]), "site", harness).await,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            ask_mentions(mine(9), "site", r#"{"harness":"cursor"}"#).await,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            ask_mentions(mine(9), "site", r#"{"harness":"claude","dir":"/"}"#).await,
            StatusCode::UNPROCESSABLE_ENTITY
        );
        assert_eq!(
            ask_mentions(mine(9), ".hidden", r#"{"harness":"codex","thread":"1a2b"}"#).await,
            StatusCode::BAD_REQUEST
        );
    }

    #[test]
    fn a_mention_refusal_says_whose_it_is() {
        let ssh = || yantra_core::ssh::Error::Transport {
            host: "m".into(),
            diagnosis: "no route".into(),
        };
        let cases = [
            (mention::Error::Ssh(ssh()), StatusCode::SERVICE_UNAVAILABLE),
            (
                mention::Error::Thread(thread::Error::Ssh(ssh())),
                StatusCode::SERVICE_UNAVAILABLE,
            ),
            (
                mention::Error::NotARepo { dir: "/r".into() },
                StatusCode::CONFLICT,
            ),
            (
                mention::Error::Thread(thread::Error::NotARepo { repo: "/r".into() }),
                StatusCode::CONFLICT,
            ),
            (
                mention::Error::UnknownThread {
                    thread: "1a2b".into(),
                },
                StatusCode::CONFLICT,
            ),
            (
                mention::Error::Workspace(workspace::Error::NotFound {
                    name: "x".into(),
                    path: PathBuf::from("/x.toml"),
                }),
                StatusCode::NOT_FOUND,
            ),
            (
                mention::Error::Unreadable { said: "x".into() },
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
            (
                mention::Error::NoStateDir,
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
        ];
        for (error, status) in cases {
            assert_eq!(from_mention(&error), status, "{error}");
        }
    }

    async fn ask_commands(fake: Fake, name: &str, body: &str) -> (StatusCode, String) {
        use axum::body::Body;
        use axum::http::{Request, header};
        use tower::ServiceExt as _;

        let mut request = Request::post(format!("/workspaces/{name}/commands"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_owned()))
            .expect("a request");
        request
            .extensions_mut()
            .insert(ConnectInfo(tcp(address(9))));
        let response = router::<Fake, ()>(direct(fake), Fleet::default())
            .oneshot(request)
            .await
            .expect("the router is infallible");
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .expect("a body");
        (status, String::from_utf8_lossy(&bytes).into_owned())
    }

    /// Y-563: a stranger and a mistake are refused before any machine is
    /// asked, and an ACP agent's list comes on the chat stream instead.
    #[tokio::test]
    async fn commands_are_asked_only_of_claude_and_only_for_the_owner() {
        let claude = r#"{"harness":"claude"}"#;
        assert_eq!(
            ask_commands(tailnet(vec![]), "site", claude).await.0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            ask_commands(mine(9), "site", r#"{"harness":"cursor"}"#)
                .await
                .0,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            ask_commands(mine(9), "site", r#"{"harness":"claude","dir":"/"}"#)
                .await
                .0,
            StatusCode::UNPROCESSABLE_ENTITY
        );
        assert_eq!(
            ask_commands(mine(9), ".hidden", claude).await.0,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            ask_commands(
                mine(9),
                "nowhere",
                r#"{"harness":"opencode","thread":"1a2b"}"#
            )
            .await,
            (StatusCode::OK, r#"{"commands":[]}"#.to_owned())
        );
    }

    #[test]
    fn a_command_refusal_says_whose_it_is() {
        let ssh = || yantra_core::ssh::Error::Transport {
            host: "m".into(),
            diagnosis: "no route".into(),
        };
        let cases = [
            (command::Error::Ssh(ssh()), StatusCode::SERVICE_UNAVAILABLE),
            (
                command::Error::Thread(thread::Error::Ssh(ssh())),
                StatusCode::SERVICE_UNAVAILABLE,
            ),
            (
                command::Error::NotARepo { dir: "/r".into() },
                StatusCode::CONFLICT,
            ),
            (
                command::Error::NoClaude {
                    said: "claude was not found".into(),
                },
                StatusCode::CONFLICT,
            ),
            (
                command::Error::Thread(thread::Error::NotARepo { repo: "/r".into() }),
                StatusCode::CONFLICT,
            ),
            (
                command::Error::UnknownThread {
                    thread: "1a2b".into(),
                },
                StatusCode::CONFLICT,
            ),
            (
                command::Error::Workspace(workspace::Error::NotFound {
                    name: "x".into(),
                    path: PathBuf::from("/x.toml"),
                }),
                StatusCode::NOT_FOUND,
            ),
            (
                command::Error::Unreadable { said: "x".into() },
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
            (
                command::Error::NoStateDir,
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
        ];
        for (error, status) in cases {
            assert_eq!(from_command(&error), status, "{error}");
        }
    }
}
