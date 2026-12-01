//! `yantrad` — the Yantra control-plane daemon.
//!
//! An HTTP surface over [`yantra_core`], which holds the orchestration. The CLI
//! calls the same functions in-process and keeps working without this process
//! running at all ([ADR-0012]).
//!
//! It listens **only** on the addresses Tailscale says this machine holds, and
//! refuses to start when it cannot learn them. There is deliberately no flag
//! for it. Beside them it listens on a Unix socket, where `tailscale serve`
//! proxies to (ADR-0042). Every `/api` route but a few needs the owner: the
//! socket's own account, or a passkey session on the network (ADR-0044).
//!
//! [ADR-0012]: ../../../docs/adr/0012-the-cli-and-the-daemon-are-two-callers-of-one-library.md

use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use axum::Router;
use axum::extract::State;
use axum::http::{HeaderName, HeaderValue, header};
use axum::routing::get;
use tracing_subscriber::filter::{FilterFn, filter_fn};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use yantra_core::github::TOKEN as GITHUB_TOKEN;
use yantra_core::inventory::{Inventory, Tailscale};
use yantra_core::notify::RELAY_URL;

mod api;
mod bind;
mod carry;
mod chat;
// Y-124: it only compares the routes against the dashboard's committed fixture.
#[cfg(test)]
#[allow(clippy::expect_used)]
mod contract;
mod dictate;
mod events;
mod github;
mod guest;
mod heartbeat;
mod layout;
mod mcp;
mod mic;
mod notify;
mod passkey;
mod placement;
mod push;
mod refresh;
mod room;
mod store;
mod tasks;
mod terminal;
mod watch;
mod web;
mod write;

const PORT: u16 = yantra_core::join::DAEMON_PORT;

/// systemd sets `RUNTIME_DIRECTORY` from the unit's `RuntimeDirectory=yantra`.
const RUNTIME: &str = "/run/yantra";
const SOCKET: &str = "yantrad.sock";
/// systemd loads it from `/etc/yantra/daemon.env`, which `write_relay` leaves alone.
const PROXY_ACCOUNT: &str = "YANTRA_PROXY_ACCOUNT";
/// The dashboard's own origin, from the same file (the 2026-11-12 amendment to ADR-0044).
const ORIGIN: &str = "YANTRA_ORIGIN";

#[derive(Debug, thiserror::Error)]
enum Error {
    #[error("could not ask Tailscale which addresses this machine holds")]
    Tailnet(#[source] yantra_core::inventory::Error),

    #[error("this machine holds no Tailscale address, so there is nowhere safe to listen")]
    NoAddress,

    #[error("could not listen on {address}")]
    Bind {
        address: SocketAddr,
        #[source]
        source: std::io::Error,
    },

    #[error("could not listen on {}", path.display())]
    Socket {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("the server stopped unexpectedly")]
    Serve(#[source] std::io::Error),

    #[error("{ORIGIN} must be one https origin, such as https://yantra.cloudx.run")]
    Origin,

    #[error("could not serve the dashboard")]
    Dashboard(#[source] web::NoIndex),

    #[error("this account has no state directory for the thread store")]
    NoStateDir,

    #[error("could not open the thread store {}", path.display())]
    Store {
        path: PathBuf,
        #[source]
        source: store::Error,
    },
}

/// These crates write every byte they send and receive at TRACE, and ureq a
/// request's URL and length at DEBUG: a terminal's keystrokes, and a dictation's
/// audio, hotwords and text (ADR-0043 §7). So no `RUST_LOG` turns them on.
const UNLOGGED: &[&str] = &["ureq", "tungstenite", "tokio_tungstenite"];

fn unlogged() -> FilterFn<fn(&tracing::Metadata<'_>) -> bool> {
    fn kept(event: &tracing::Metadata<'_>) -> bool {
        !UNLOGGED.iter().any(|name| event.target().starts_with(name))
    }
    filter_fn(kept)
}

#[tokio::main]
async fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "yantrad=info".into()),
        )
        .finish()
        .with(unlogged())
        .init();

    match serve(&Tailscale).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            report(&error);
            ExitCode::FAILURE
        }
    }
}

/// Walks the `source()` chain — the useful detail is usually a level down, and
/// a daemon that loses it leaves someone reading logs for the difference
/// between "Tailscale is not running" and "the port is taken".
fn report(error: &Error) {
    tracing::error!("{error}");
    let mut source = std::error::Error::source(error);
    while let Some(cause) = source {
        tracing::error!("  caused by: {cause}");
        source = cause.source();
    }
    if matches!(error, Error::Tailnet(_) | Error::NoAddress) {
        tracing::error!("  try: tailscale status");
    }
}

/// **A directory that was named wins, and a named directory that is wrong is
/// still a refusal** — never a quiet fall back to the copy inside the binary
/// (Y-140). The decision is about which of the two is allowed to be silently
/// wrong, and only one of them can be: the embedded dashboard is fixed at build
/// time and has nothing to mistype, while `YANTRA_WEB` is typed by a person at
/// deploy time. So the fallible one keeps the refusal Y-073 gave it, and the
/// embedded copy answers only where nothing was named. Reversed, someone
/// editing the directory they pointed at would watch a stale dashboard ignore
/// them — R-23's confident lie, which is exactly what the refusal exists to
/// prevent.
///
/// The directory is taken as an argument rather than read here, so the
/// precedence is testable without an environment variable.
fn dashboard(configured: Option<PathBuf>) -> Result<Router, Error> {
    if let Some(dir) = configured {
        let router = web::router(&dir).map_err(Error::Dashboard)?;
        tracing::info!("serving the dashboard from {}", dir.display());
        return Ok(router);
    }
    match web::embedded() {
        Some(router) => {
            tracing::info!("serving the dashboard embedded in this binary");
            Ok(router)
        }
        None => {
            tracing::info!("no dashboard — {}", web::advice());
            Ok(web::placeholder())
        }
    }
}

/// Y-785: the security headers on every answer, and `no-store` under `/api`.
/// `same-origin`, because `no-referrer` can put `Origin: null` on a same-origin
/// write, which the gate refuses.
async fn secured(
    State(fleet): State<heartbeat::Fleet>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let path = request.uri().path();
    let api = path == "/api" || path.starts_with("/api/");
    let mut response = next.run(request).await;
    let origin = api::https(&*fleet.model.read().await, &fleet.facts.listening_on);
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        web::policy(origin.as_deref()),
    );
    for (name, value) in [
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::X_FRAME_OPTIONS, "DENY"),
        (header::REFERRER_POLICY, "same-origin"),
        (
            HeaderName::from_static("cross-origin-opener-policy"),
            "same-origin",
        ),
    ] {
        headers.insert(name, HeaderValue::from_static(value));
    }
    if api {
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    response
}

/// Apart from `serve` so a test can drive the whole tree without binding a
/// port. What only the whole tree shows is the dashboard's reach: it is the
/// fallback, so a path no route above it claims is answered by the app —
/// which is what a miss under `/api` used to get (Y-169).
fn app<I: Inventory + Clone + Send + Sync + 'static>(
    fleet: heartbeat::Fleet,
    authoriser: write::Authoriser<I>,
    dashboard: Router,
) -> Router {
    let secured = axum::middleware::from_fn_with_state(fleet.clone(), secured);
    Router::new()
        .route("/healthz", get(|| async { "ok" }))
        // Y-387: `curl …/join | sh` is the command a person types, so it sits
        // beside `/healthz` rather than under `/api`.
        .merge(write::script(authoriser.clone(), fleet.clone()))
        .nest(
            "/api",
            api::router()
                .with_state(fleet.clone())
                .merge(passkey::router(authoriser.clone(), fleet.clone()))
                .merge(write::router(authoriser.clone(), fleet.clone()))
                .merge(chat::router(authoriser.clone(), fleet.chats.clone()))
                .merge(mcp::router(
                    authoriser.clone(),
                    fleet.rooms.clone(),
                    fleet.closing.clone(),
                ))
                .merge(terminal::router(authoriser.clone(), fleet.left.clone()))
                .merge(layout::router(authoriser.clone()))
                .merge(carry::router(authoriser.clone(), fleet.carry.clone()))
                .merge(guest::router(authoriser.clone(), fleet.clone()))
                .merge(mic::router(authoriser.clone()))
                .merge(dictate::router(authoriser.clone()))
                .layer(axum::middleware::from_fn_with_state(
                    write::Gate {
                        authoriser,
                        fleet: fleet.clone(),
                    },
                    write::gate::<I>,
                )),
        )
        .merge(heartbeat::router())
        .with_state(fleet)
        .fallback_service(dashboard)
        // Last, so it covers the routes, the gate's refusals and the dashboard.
        .layer(secured)
}

async fn serve<I: Inventory + Clone + Send + Sync + 'static>(inventory: &I) -> Result<(), Error> {
    let origin = match std::env::var(ORIGIN) {
        Ok(value) if !value.is_empty() => {
            Some(passkey::configured_origin(&value).ok_or(Error::Origin)?)
        }
        _ => None,
    };
    let addresses = listen_on(inventory).await?;
    let socket =
        Path::new(&std::env::var_os("RUNTIME_DIRECTORY").unwrap_or_else(|| RUNTIME.into()))
            .join(SOCKET);
    // ADR-0042: the set bound here is exactly the set that is this machine, so
    // the authoriser is built from it rather than from anything that could drift.
    let passkeys = match passkey::path() {
        Some(file) => {
            tracing::info!("keeping passkeys in {}", file.display());
            passkey::Passkeys::open(file)
        }
        None => {
            tracing::warn!(
                "this account has no config directory, so a restart signs out every device"
            );
            passkey::Passkeys::memory()
        }
    };
    let proxy = write::proxy_account(std::env::var(PROXY_ACCOUNT).ok().as_deref());
    let authoriser = write::Authoriser::new(inventory.clone(), &addresses, &socket, passkeys)
        .proxied_by(proxy)
        .served_at(origin.clone());
    let ssh_dir = yantra_core::identity::dir().unwrap_or_else(|error| {
        tracing::warn!("no ssh identity can be served: {error}");
        PathBuf::new()
    });
    let ssh_state = yantra_core::ssh::state_dir().unwrap_or_else(|| {
        tracing::warn!("no directory for ssh state, so no host key can be forgotten");
        PathBuf::new()
    });
    let relay = yantra_core::notify::from_env();
    let threads = store::path().ok_or(Error::NoStateDir)?;
    let store = store::open(&threads).map_err(|source| Error::Store {
        path: threads.clone(),
        source,
    })?;
    tracing::info!("keeping threads in {}", threads.display());
    let ips: Vec<IpAddr> = addresses.iter().map(SocketAddr::ip).collect();
    let base = match &origin {
        Some(origin) => Some(origin.clone()),
        None => match inventory.machines().await {
            Ok(machines) => api::https_of(&machines, &addresses),
            Err(error) => {
                tracing::warn!("a chat push carries no link: {error}");
                None
            }
        },
    };
    let env = std::sync::Arc::<tokio::sync::Mutex<()>>::default();
    let push = push::Push::new(
        store.clone(),
        env.clone(),
        Path::new(yantra_core::notify::RELAY_FILE),
        std::env::var(yantra_core::notify::VAPID_KEY)
            .ok()
            .as_deref(),
    );
    let guests = guest::Leases::default();
    let chats = chats(
        yantra_core::join::daemon_address(&ips).ok(),
        &store,
        base,
        authoriser.passkeys().clone(),
        push.clone(),
    )
    .seating(guests.clone());
    let fleet = heartbeat::Fleet {
        facts: std::sync::Arc::new(heartbeat::Facts {
            started: std::time::Instant::now(),
            listening_on: addresses.clone(),
            ssh_dir,
            ssh_state,
            relay: relay.is_some(),
            trigger: PathBuf::from(yantra_core::update::TRIGGER),
            updater: PathBuf::from(yantra_core::update::UPDATER),
            progress: PathBuf::from(yantra_core::update::PROGRESS),
            channel: PathBuf::from(yantra_core::update::CHANNEL),
        }),
        github: github::Grant::from_env(),
        store: Some(store),
        rooms: rooms(chats.clone(), inventory.clone(), push.clone()),
        chats,
        guests,
        env,
        push: Some(push),
        ..heartbeat::Fleet::default()
    };

    // The unit's environment is not the shell's, so a headless box needs the
    // journal to say which of the two it got.
    match &relay {
        Some(_) => tracing::info!("notifying the relay {} names", RELAY_URL),
        None => tracing::info!("no {}, so nothing is notified", RELAY_URL),
    }
    match fleet.github.token().await {
        Some(_) => tracing::info!("reading GitHub with the grant {} names", GITHUB_TOKEN),
        None => tracing::info!(
            "no {}, so GitHub is not read until someone signs in",
            GITHUB_TOKEN
        ),
    }
    // Read again for the PR watch, because a `Relay` is not `Clone`.
    let pulls_relay = yantra_core::notify::from_env();
    refresh::spawn(
        &fleet,
        inventory.clone(),
        fleet.github.clone(),
        relay,
        pulls_relay,
        proxy.is_some(),
    );
    let closing = fleet.closing.clone();
    tokio::spawn(async move {
        shutdown().await;
        closing.send_replace(true);
    });
    let closing = fleet.closing.subscribe();
    let app = app(fleet, authoriser, dashboard(web::from_env())?);

    let mut servers = tokio::task::JoinSet::new();
    // Before TCP, so a daemon that answers on its port also answers here.
    match listen_at(&socket)? {
        Some(listener) => {
            tracing::info!("listening on {}", socket.display());
            let app = app
                .clone()
                .into_make_service_with_connect_info::<write::Peer>();
            let mut closing = closing.clone();
            servers.spawn(async move {
                axum::serve(listener, app)
                    .with_graceful_shutdown(async move {
                        let _ = closing.wait_for(|closing| *closing).await;
                    })
                    .await
            });
        }
        // A missing socket removes a door and opens none, so this is no refusal.
        None => tracing::warn!(
            "{} is not there, so nothing listens on {}: tailscale serve and this machine's own requests are refused",
            socket.parent().unwrap_or(&socket).display(),
            socket.display()
        ),
    }
    for address in addresses {
        let listener = tokio::net::TcpListener::bind(address)
            .await
            .map_err(|source| Error::Bind { address, source })?;
        tracing::info!("listening on http://{address}");
        // Per listener, because v4 and v6 bind separately and ADR-0013 §5 has
        // nothing but the source address to attribute a heartbeat with.
        let app = app
            .clone()
            .into_make_service_with_connect_info::<write::Peer>();
        let mut closing = closing.clone();
        servers.spawn(async move {
            axum::serve(listener, app)
                .with_graceful_shutdown(async move {
                    let _ = closing.wait_for(|closing| *closing).await;
                })
                .await
        });
    }

    while let Some(finished) = servers.join_next().await {
        match finished {
            Ok(Ok(())) => {}
            Ok(Err(source)) => return Err(Error::Serve(source)),
            // A panicking listener must not leave the others serving silently.
            Err(_) => return Err(Error::NoAddress),
        }
    }
    Ok(())
}

/// `None` when the directory is missing. 0666, because the peer's uid is the
/// gate and ADR-0042 rejects file modes as one.
fn listen_at(socket: &Path) -> Result<Option<tokio::net::UnixListener>, Error> {
    use std::os::unix::fs::PermissionsExt;

    if !socket.parent().is_some_and(Path::is_dir) {
        return Ok(None);
    }
    let failed = |source| Error::Socket {
        path: socket.to_owned(),
        source,
    };
    // A socket a stopped daemon left refuses the bind.
    match std::fs::remove_file(socket) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(failed(error)),
        _ => {}
    }
    let listener = tokio::net::UnixListener::bind(socket).map_err(failed)?;
    std::fs::set_permissions(socket, std::fs::Permissions::from_mode(0o666)).map_err(failed)?;
    Ok(Some(listener))
}

/// Fails closed. Every branch that cannot prove an address belongs to this
/// machine returns an error rather than a default, because the only default
/// available is one that listens to the whole world.
async fn listen_on<I: Inventory>(inventory: &I) -> Result<Vec<SocketAddr>, Error> {
    let addresses: Vec<IpAddr> = inventory.addresses().await.map_err(Error::Tailnet)?;
    if addresses.is_empty() {
        return Err(Error::NoAddress);
    }
    Ok(addresses
        .into_iter()
        .map(|address| SocketAddr::new(address, PORT))
        .collect())
}

/// The chat registry, whose waits go to the installed dashboards and to the
/// relay when there is one, each linked to its thread under `base`, and whose
/// Claude turns reach the room tools at `daemon` with a token from `passkeys`.
/// The relay is read again because a `Relay` is not `Clone`, by design.
fn chats(
    daemon: Option<SocketAddr>,
    store: &store::Store,
    base: Option<String>,
    passkeys: passkey::Passkeys,
    push: push::Push,
) -> chat::Registry {
    let relay = yantra_core::notify::from_env();
    let (waits, heard) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(chat::tell(Some(push), relay, store.clone(), base, heard));
    let registry = chat::Registry::telling(waits).storing(store.clone());
    match daemon {
        Some(daemon) => registry.reaching(daemon, passkeys),
        None => registry,
    }
}

/// The rooms, whose pauses go to the installed dashboards and to the relay
/// when there is one, and whose guests `inventory` names.
fn rooms<I: Inventory + Clone + Send + Sync + 'static>(
    chats: chat::Registry,
    inventory: I,
    push: push::Push,
) -> room::Rooms {
    let dir = yantra_multiplayer::room_file::rooms_dir()
        .inspect_err(|error| tracing::warn!("no room can be defined: {error}"))
        .ok();
    let relay = yantra_core::notify::from_env();
    let (pauses, heard) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(room::tell(Some(push), relay, heard));
    room::Rooms::new(chats, inventory, Some(pauses), dir)
}

/// M7 runs this under a supervisor, and I-27 is a standing reminder about
/// processes nobody reaps.
async fn shutdown() {
    let interrupt = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(error) => tracing::error!("could not listen for SIGTERM: {error}"),
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = interrupt => tracing::info!("interrupted, shutting down"),
        () = terminate => tracing::info!("terminated, shutting down"),
    }
}

#[cfg(test)]
// `expect` in a test is a deliberate abort with a message; the workspace lint
// targets the daemon, where the same call would take it down.
#[allow(clippy::expect_used)]
mod tests {
    use super::*;
    use yantra_core::inventory::Fake;

    #[tokio::test]
    async fn it_listens_on_every_address_this_machine_holds() {
        let inventory = Fake {
            addresses: vec![
                "100.64.0.1".parse().expect("v4"),
                "fd7a:115c:a1e0::1".parse().expect("v6"),
            ],
            ..Fake::default()
        };
        let bound = listen_on(&inventory).await.expect("addresses are usable");
        assert_eq!(
            bound.iter().map(SocketAddr::to_string).collect::<Vec<_>>(),
            ["100.64.0.1:7717", "[fd7a:115c:a1e0::1]:7717"]
        );
    }

    /// R-22's retire condition, and the reason it is phrased as a refusal: a
    /// test that asserts the daemon *binds* passes just as well when the
    /// fallback is `0.0.0.0`.
    #[tokio::test]
    async fn it_refuses_to_start_when_this_machine_holds_no_address() {
        let refusal = listen_on(&Fake::default()).await;
        assert!(matches!(refusal, Err(Error::NoAddress)));
    }

    #[tokio::test]
    async fn a_tailnet_that_cannot_be_asked_is_a_refusal_and_not_a_default() {
        struct Down;
        impl Inventory for Down {
            async fn machines(
                &self,
            ) -> Result<Vec<yantra_core::inventory::MachineInfo>, yantra_core::inventory::Error>
            {
                unreachable!("the daemon only asks for addresses")
            }
            async fn addresses(&self) -> Result<Vec<IpAddr>, yantra_core::inventory::Error> {
                Err(yantra_core::inventory::Error::Command {
                    stderr: "failed to connect to local tailscaled".into(),
                })
            }
            async fn whois(
                &self,
                _address: IpAddr,
            ) -> Result<Option<yantra_core::inventory::Caller>, yantra_core::inventory::Error>
            {
                unreachable!("no write is authorised here")
            }
            async fn owner(&self) -> Result<u64, yantra_core::inventory::Error> {
                unreachable!("no write is authorised here")
            }
        }
        assert!(matches!(listen_on(&Down).await, Err(Error::Tailnet(_))));
    }

    /// Nothing listens on a well-known port by accident, and nothing routes
    /// off-tailnet: 7717 is fixed here and settable nowhere.
    #[test]
    fn the_port_is_a_constant_not_configuration() {
        assert_eq!(PORT, 7717);
    }

    /// Y-169: the dashboard is the whole tree's fallback, so before this an
    /// `/api` path no route claimed was answered by `index.html` with a 200 —
    /// a client could not tell an absent route from a served page. Both halves
    /// are asserted together because the fix has to keep the deep link working.
    #[tokio::test]
    async fn an_unknown_api_path_is_a_json_404_and_a_deep_link_is_still_the_app() {
        use axum::body::Body;
        use axum::http::Request;
        use tower::ServiceExt;

        let dir = std::env::temp_dir().join("yantra-web-y169");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a temp dir");
        std::fs::write(dir.join("index.html"), "<title>Yantra</title>").expect("index");
        let app = app(
            heartbeat::Fleet::default(),
            write::Authoriser::new(
                owner_at(PHONE),
                &[],
                Path::new(SOCKET),
                passkey::Passkeys::trusting(),
            ),
            dashboard(Some(dir)).expect("a directory with an index"),
        );

        let answer = |path: &'static str| {
            let app = app.clone();
            async move {
                let mut request = Request::get(path)
                    .body(Body::empty())
                    .expect("a GET with no body is a valid request");
                request
                    .extensions_mut()
                    .insert(axum::extract::ConnectInfo(write::Peer::from(PHONE)));
                let response = app
                    .oneshot(request)
                    .await
                    .expect("the router is infallible");
                let status = response.status();
                let kind = response
                    .headers()
                    .get(axum::http::header::CONTENT_TYPE)
                    .and_then(|value| value.to_str().ok())
                    .unwrap_or_default()
                    .to_string();
                let body = axum::body::to_bytes(response.into_body(), 64 * 1024)
                    .await
                    .expect("the body is in memory");
                (status, kind, String::from_utf8_lossy(&body).into_owned())
            }
        };

        for path in ["/api/readiness/nosuch", "/api/nosuch", "/api"] {
            let (status, kind, body) = answer(path).await;
            assert_eq!(status, axum::http::StatusCode::NOT_FOUND, "{path}: {body}");
            assert!(kind.starts_with("application/json"), "{path}: {kind}");
            assert!(body.contains("\"error\""), "{path}: {body}");
        }

        for path in ["/", "/m/cachyos-g14", "/w/yantra"] {
            let (status, _, body) = answer(path).await;
            assert_eq!(status, axum::http::StatusCode::OK, "{path}: {body}");
            assert!(body.contains("Yantra"), "{path}: {body}");
        }
    }

    const PHONE: SocketAddr = at(9);
    const HUB: &str = "hub.example.ts.net";

    /// The owner's untagged node at `at`, and this hub named [`HUB`].
    fn owner_at(at: SocketAddr) -> Fake {
        Fake {
            callers: [(
                at.ip(),
                yantra_core::inventory::Caller {
                    node: "nPHONE".to_owned(),
                    user: 1,
                    tags: Vec::new(),
                },
            )]
            .into(),
            owner: 1,
            ..Fake::default()
        }
    }

    /// A fleet whose last tailnet look names this hub [`HUB`] at 100.64.0.1.
    fn named_hub() -> heartbeat::Fleet {
        let hub = "100.64.0.1".parse().expect("v4");
        let fleet = heartbeat::Fleet {
            facts: std::sync::Arc::new(heartbeat::Facts {
                started: std::time::Instant::now(),
                listening_on: vec![SocketAddr::new(hub, PORT)],
                ssh_dir: PathBuf::new(),
                ssh_state: PathBuf::new(),
                relay: false,
                trigger: PathBuf::new(),
                updater: PathBuf::new(),
                progress: PathBuf::new(),
                channel: PathBuf::new(),
            }),
            ..heartbeat::Fleet::default()
        };
        let machine = yantra_core::inventory::MachineInfo {
            id: "nHUB".to_owned(),
            name: "hub".to_owned(),
            dns_name: format!("{HUB}."),
            os: yantra_core::inventory::Os::Linux,
            online: true,
            control_lost: false,
            last_seen: None,
            expired: false,
            key_expires: None,
            addresses: vec![hub],
            ownership: yantra_core::inventory::Ownership::Yours,
        };
        fleet.model.try_write().expect("nothing holds it").machines = Some(std::sync::Arc::new(
            yantra_core::snapshot::Reading::new(Ok(vec![machine])),
        ));
        fleet
    }

    async fn send(
        app: &Router,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
    ) -> (axum::http::StatusCode, String) {
        send_from(app, PHONE, method, path, headers, None).await
    }

    /// [`send`] from the peer at `from`, with a JSON `body` when there is one.
    async fn send_from(
        app: &Router,
        from: SocketAddr,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: Option<serde_json::Value>,
    ) -> (axum::http::StatusCode, String) {
        let (status, _, body) = answered(app, from, method, path, headers, body).await;
        (status, body)
    }

    /// [`send_from`] with the answer's headers.
    async fn answered(
        app: &Router,
        from: SocketAddr,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: Option<serde_json::Value>,
    ) -> (axum::http::StatusCode, axum::http::HeaderMap, String) {
        use axum::body::Body;
        use tower::ServiceExt;

        let mut request = axum::http::Request::builder().method(method).uri(path);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let body = match body {
            Some(body) => {
                request = request.header("content-type", "application/json");
                Body::from(body.to_string())
            }
            None => Body::empty(),
        };
        let mut request = request.body(body).expect("a request");
        request
            .extensions_mut()
            .insert(axum::extract::ConnectInfo(write::Peer::from(from)));
        let response = app.clone().oneshot(request).await.expect("infallible");
        let (status, headers) = (response.status(), response.headers().clone());
        let body = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .expect("in memory");
        (status, headers, String::from_utf8_lossy(&body).into_owned())
    }

    /// The owner's second device.
    const MAC: SocketAddr = at(8);
    /// Another user's node, a tagged node, and an address no node holds.
    const THEIRS: SocketAddr = at(3);
    const TAGGED: SocketAddr = at(4);
    const NOBODY: SocketAddr = at(7);

    const fn at(last: u8) -> SocketAddr {
        SocketAddr::new(IpAddr::V4(std::net::Ipv4Addr::new(100, 64, 0, last)), 51000)
    }

    /// [`owner_at`] the phone, with [`MAC`], [`THEIRS`] and [`TAGGED`] beside it.
    fn tailnet() -> Fake {
        let mut fake = owner_at(PHONE);
        for (at, node, user, tags) in [
            (MAC, "nMAC", 1, vec![]),
            (THEIRS, "nTHEIRS", 2, vec![]),
            (TAGGED, "nTAGGED", 1, vec!["tag:ci".to_owned()]),
        ] {
            fake.callers.insert(
                at.ip(),
                yantra_core::inventory::Caller {
                    node: node.to_owned(),
                    user,
                    tags,
                },
            );
        }
        fake
    }

    fn gated(passkeys: passkey::Passkeys) -> Router {
        app(
            named_hub(),
            write::Authoriser::new(tailnet(), &[], Path::new(SOCKET), passkeys),
            web::placeholder(),
        )
    }

    /// ADR-0044's first done case: the owner's own node with no cookie gets
    /// 401 on a read and on a write, and the open routes still answer.
    #[tokio::test]
    async fn no_cookie_is_401_on_a_read_and_a_write_and_the_open_routes_answer() {
        let app = gated(passkey::Passkeys::memory());

        for (method, path) in [
            ("GET", "/api/workspaces"),
            ("GET", "/api/repos"),
            ("GET", "/api/passkey"),
            ("PUT", "/api/layout"),
            ("POST", "/api/passkey/code"),
        ] {
            let (status, body) = send(&app, method, path, &[]).await;
            assert_eq!(
                status,
                axum::http::StatusCode::UNAUTHORIZED,
                "{method} {path}: {body}"
            );
            assert!(
                body.contains("sign in from the dashboard, or run this on the hub"),
                "{body}"
            );
        }
        for path in ["/healthz", "/api/about"] {
            let (status, body) = send(&app, "GET", path, &[]).await;
            assert_eq!(status, axum::http::StatusCode::OK, "{path}: {body}");
        }
    }

    /// Y-785, F-09: the headers are on the page, on an open API answer, and on
    /// the answers that never reach a handler: the gate's 401 and the JSON 404.
    #[tokio::test]
    async fn every_answer_carries_the_security_headers_and_api_answers_are_not_stored() {
        let dir = std::env::temp_dir().join("yantra-web-y785");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a temp dir");
        std::fs::write(dir.join("index.html"), "<title>Yantra</title>").expect("index");
        let (passkeys, cookie) = signed_in();
        let app = app(
            named_hub(),
            write::Authoriser::new(owner_at(PHONE), &[], Path::new(SOCKET), passkeys)
                .served_at(Some("https://yantra.example".to_owned())),
            dashboard(Some(dir)).expect("a directory with an index"),
        );
        let ok = axum::http::StatusCode::OK;
        let cookie = [("cookie", cookie.as_str())];

        for (path, with, status, stored) in [
            ("/", &[][..], ok, true),
            ("/w/yantra", &[], ok, true),
            ("/healthz", &[], ok, true),
            ("/api/about", &[], ok, false),
            (
                "/api/workspaces",
                &[],
                axum::http::StatusCode::UNAUTHORIZED,
                false,
            ),
            (
                "/api/nosuch",
                &cookie,
                axum::http::StatusCode::NOT_FOUND,
                false,
            ),
        ] {
            let (answered, headers, body) = answered(&app, PHONE, "GET", path, with, None).await;
            assert_eq!(answered, status, "{path}: {body}");
            let header = |name: &str| {
                headers
                    .get(name)
                    .and_then(|value| value.to_str().ok())
                    .unwrap_or_default()
            };

            let policy = header("content-security-policy");
            for part in [
                "default-src 'self'",
                "style-src 'self' 'unsafe-inline'",
                "img-src 'self' data: blob: https://avatars.githubusercontent.com",
                "object-src 'none'",
                "base-uri 'none'",
                "frame-ancestors 'none'",
                "form-action 'self'",
                "script-src 'self'",
                // About's `https`, which the plain page asks before it moves,
                // and not the configured origin.
                "connect-src 'self' https://hub.example.ts.net:8443",
            ] {
                assert!(
                    policy.split("; ").any(|directive| directive == part),
                    "{path}: no `{part}` in `{policy}`"
                );
            }
            assert!(!policy.contains("unsafe-eval"), "{path}: {policy}");
            assert_eq!(header("x-content-type-options"), "nosniff", "{path}");
            assert_eq!(header("x-frame-options"), "DENY", "{path}");
            assert_eq!(header("referrer-policy"), "same-origin", "{path}");
            assert_eq!(
                header("cross-origin-opener-policy"),
                "same-origin",
                "{path}"
            );
            assert_eq!(
                header("cache-control") != "no-store",
                stored,
                "{path}: `{}`",
                header("cache-control")
            );
        }

        let (_, about) = send(&app, "GET", "/api/about", &[]).await;
        assert!(
            about.contains("\"https\":\"https://hub.example.ts.net:8443\""),
            "the policy must name the origin About serves: {about}"
        );
    }

    /// Before the first tailnet look there is no origin to name.
    #[tokio::test]
    async fn a_daemon_that_knows_no_https_origin_names_only_itself() {
        let app = app(
            heartbeat::Fleet::default(),
            write::Authoriser::new(
                owner_at(PHONE),
                &[],
                Path::new(SOCKET),
                passkey::Passkeys::memory(),
            ),
            web::placeholder(),
        );

        let (_, headers, _) = answered(&app, PHONE, "GET", "/", &[], None).await;

        let policy = headers["content-security-policy"].to_str().expect("ascii");
        assert!(
            policy.ends_with("; script-src 'self'; connect-src 'self'"),
            "{policy}"
        );
    }

    fn signed_in() -> (passkey::Passkeys, String) {
        let passkeys = passkey::Passkeys::memory();
        let (_, token, _) = passkey::tests::enrolled(&passkeys, "iPhone");
        (passkeys, format!("{}={token}", passkey::COOKIE))
    }

    #[tokio::test]
    async fn a_live_cookie_reads_and_a_forged_one_or_the_hash_does_not() {
        let (passkeys, cookie) = signed_in();
        let app = gated(passkeys);

        let (status, body) = send(&app, "GET", "/api/passkey", &[("cookie", &cookie)]).await;
        assert_eq!(status, axum::http::StatusCode::OK, "{body}");
        assert!(
            body.contains(HUB) && body.contains("\"this_device\":true"),
            "{body}"
        );

        let forged = format!(
            "{}=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            passkey::COOKIE
        );
        let (status, _) = send(&app, "GET", "/api/workspaces", &[("cookie", &forged)]).await;
        assert_eq!(status, axum::http::StatusCode::UNAUTHORIZED);
    }

    /// Decision 5: a write with a good cookie from another page's origin.
    #[tokio::test]
    async fn a_good_cookie_with_a_foreign_origin_cannot_write() {
        let (passkeys, cookie) = signed_in();
        let app = gated(passkeys);

        let (status, body) = send(
            &app,
            "POST",
            "/api/sessions/revoke-others",
            &[("cookie", &cookie), ("origin", "https://evil.example")],
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::FORBIDDEN, "{body}");

        let ours = format!("https://{HUB}:8443");
        let (status, body) = send(
            &app,
            "POST",
            "/api/sessions/revoke-others",
            &[("cookie", &cookie), ("origin", &ours)],
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::OK, "{body}");
    }

    /// Decision 12: an agent token reaches its tools and no owner route.
    #[tokio::test]
    async fn an_agent_token_gets_403_on_every_owner_route() {
        let passkeys = passkey::Passkeys::memory();
        let minted = passkeys.mint_agent("web");
        let app = gated(passkeys);
        let bearer = format!("Bearer {}", minted.token);

        for (method, path) in [
            ("GET", "/api/workspaces"),
            ("GET", "/api/repos"),
            ("GET", "/api/passkey"),
            ("POST", "/api/passkey/code"),
            ("POST", "/api/workspaces/web/up"),
            ("GET", "/api/rooms"),
        ] {
            let (status, body) = send(&app, method, path, &[("authorization", &bearer)]).await;
            assert_eq!(
                status,
                axum::http::StatusCode::FORBIDDEN,
                "{method} {path}: {body}"
            );
        }
        let (status, body) = send(&app, "GET", "/api/tasks", &[("authorization", &bearer)]).await;
        assert_eq!(status, axum::http::StatusCode::OK, "{body}");

        drop(minted);
        let (status, _) = send(&app, "GET", "/api/tasks", &[("authorization", &bearer)]).await;
        assert_eq!(
            status,
            axum::http::StatusCode::UNAUTHORIZED,
            "an ended token"
        );
    }

    /// [`signed_in`], and the cookie and id of a read-only session that the
    /// phone's session made through the route.
    async fn with_a_read_only_session() -> (Router, String, String, String) {
        let (passkeys, full) = signed_in();
        let app = gated(passkeys);
        let (status, headers, body) = answered(
            &app,
            PHONE,
            "POST",
            "/api/sessions/read/walk",
            &[("cookie", &full)],
            None,
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::OK, "{body}");
        assert!(
            !headers.contains_key("set-cookie"),
            "a cookie would replace the owner's own session"
        );
        let made: serde_json::Value = serde_json::from_str(&body).expect("JSON");
        assert_eq!(made["session"]["read_only"], true, "{body}");
        assert_eq!(made["session"]["device"], "walk", "{body}");
        let token = made["token"].as_str().expect("a token");
        let id = made["session"]["id"].as_str().expect("an id").to_owned();
        (app, full, format!("{}={token}", passkey::COOKIE), id)
    }

    const READ_ONLY: &str = "this session is read-only";

    /// The 2026-11-24 note on ADR-0044: a read-only session reads what a full
    /// one reads, from the owner's own node, until it is revoked.
    #[tokio::test]
    async fn a_read_only_session_reads_from_the_owners_node_until_it_is_revoked() {
        let (app, full, reader, id) = with_a_read_only_session().await;
        let ok = axum::http::StatusCode::OK;

        for path in [
            "/api/workspaces",
            "/api/sessions",
            "/api/machines",
            "/api/layout",
            "/api/here",
            "/api/rooms",
            "/api/tasks",
        ] {
            let (status, body) = send(&app, "GET", path, &[("cookie", &reader)]).await;
            let owner = send(&app, "GET", path, &[("cookie", &full)]).await;
            assert_eq!((status, &body), (owner.0, &owner.1), "{path}");
            assert_eq!(status, ok, "{path}: {body}");
        }
        let (status, body) = send(&app, "GET", "/api/passkey", &[("cookie", &full)]).await;
        assert_eq!(status, ok, "{body}");
        assert!(body.contains("\"read_only\":true"), "it is listed: {body}");

        let (status, body) = send_from(
            &app,
            THEIRS,
            "GET",
            "/api/workspaces",
            &[("cookie", &reader)],
            None,
        )
        .await;
        assert_eq!(
            status,
            axum::http::StatusCode::FORBIDDEN,
            "another user's node: {body}"
        );

        let path = format!("/api/sessions/{id}");
        let (status, body) = send(&app, "DELETE", &path, &[("cookie", &full)]).await;
        assert_eq!(status, axum::http::StatusCode::NO_CONTENT, "{body}");
        let (status, _) = send(&app, "GET", "/api/workspaces", &[("cookie", &reader)]).await;
        assert_eq!(status, axum::http::StatusCode::UNAUTHORIZED, "revoked");
    }

    /// Every write, MCP call, passkey route and session route, the `GET` that
    /// makes the Web Push key, and the routes that leave the gate before
    /// `identify`: the four ceremony halves and the two join routes.
    #[tokio::test]
    async fn a_read_only_session_gets_403_on_everything_but_a_read() {
        let (app, _, reader, id) = with_a_read_only_session().await;
        let session = format!("/api/sessions/{id}");

        for (method, path) in [
            ("POST", "/api/workspaces/web/up"),
            ("PUT", "/api/layout"),
            ("POST", "/api/viewing"),
            ("POST", "/api/mcp"),
            ("GET", "/api/mcp"),
            ("GET", "/api/passkey"),
            ("POST", "/api/passkey/code"),
            ("DELETE", "/api/passkey/iPhone"),
            ("DELETE", session.as_str()),
            ("POST", "/api/sessions/revoke-others"),
            ("POST", "/api/sessions/read/x"),
            ("GET", "/api/push/key"),
            ("GET", "/api/workspaces/web/repair"),
            ("POST", "/api/passkey/register/start"),
            ("POST", "/api/passkey/register/finish"),
            ("POST", "/api/passkey/login/start"),
            ("POST", "/api/passkey/login/finish"),
            ("POST", "/api/join"),
            ("POST", "/api/join/forget-host-key"),
            ("POST", "/api/machines/mac/readiness"),
            ("POST", "/api/nosuch"),
        ] {
            let (status, body) = send(&app, method, path, &[("cookie", &reader)]).await;
            assert_eq!(
                status,
                axum::http::StatusCode::FORBIDDEN,
                "{method} {path}: {body}"
            );
            assert!(body.starts_with(READ_ONLY), "{method} {path}: {body}");
        }
        for path in ["/api/workspaces", "/api/about"] {
            let (status, body) = send(&app, "GET", path, &[("cookie", &reader)]).await;
            assert_eq!(status, axum::http::StatusCode::OK, "{path}: {body}");
        }
    }

    #[tokio::test]
    async fn a_read_only_session_gets_403_on_every_socket_upgrade() {
        let (app, _, reader, _) = with_a_read_only_session().await;

        for path in [
            "/api/workspaces/web/terminal",
            "/api/machines/mac/sessions/main/terminal",
            "/api/machines/mac/install/0/terminal",
            "/api/machines/mac/owner/terminal?as=admin",
            "/api/workspaces/web/chat",
            "/api/machines/mac/chat",
            "/api/machines/mac/mic",
            "/api/dictate",
        ] {
            let upgrade = [
                ("cookie", reader.as_str()),
                ("connection", "upgrade"),
                ("upgrade", "websocket"),
                ("sec-websocket-version", "13"),
                ("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ=="),
            ];
            let (status, body) = send(&app, "GET", path, &upgrade).await;
            assert_eq!(status, axum::http::StatusCode::FORBIDDEN, "{path}: {body}");
            assert!(body.starts_with(READ_ONLY), "{path}: {body}");
        }
    }

    /// The join script's code skips `identify`, and the gate still refuses a
    /// read-only cookie beside it.
    #[tokio::test]
    async fn a_read_only_session_with_a_join_code_header_gets_403() {
        let (app, _, reader, _) = with_a_read_only_session().await;

        let (status, body) = send(
            &app,
            "POST",
            "/api/machines/mac/readiness",
            &[("cookie", &reader), ("x-yantra-join-code", "WRONGONE")],
        )
        .await;

        assert_eq!(status, axum::http::StatusCode::FORBIDDEN, "{body}");
        assert!(body.starts_with(READ_ONLY), "{body}");
    }

    #[tokio::test]
    async fn only_the_owner_makes_a_read_only_session() {
        let (passkeys, _) = signed_in();
        let minted = passkeys.mint_agent("web");
        let bearer = format!("Bearer {}", minted.token);
        let app = gated(passkeys);
        let path = "/api/sessions/read/walk";

        let (status, body) = send(&app, "POST", path, &[("authorization", &bearer)]).await;
        assert_eq!(status, axum::http::StatusCode::FORBIDDEN, "{body}");
        let (status, body) = send(&app, "POST", path, &[]).await;
        assert_eq!(status, axum::http::StatusCode::UNAUTHORIZED, "{body}");
    }

    /// ADR-0044 decision 8, amended 2026-11-12 (Y-789): a caller that is not
    /// the owner's own node gets 403 on all four ceremony routes, before its
    /// body is read, and the owner's node needs no cookie.
    #[tokio::test]
    async fn only_the_owners_node_reaches_a_ceremony() {
        let (passkeys, _) = signed_in();
        let app = gated(passkeys);

        for (from, why) in [
            (NOBODY, "no peer"),
            (THEIRS, "another user's node"),
            (TAGGED, "a tagged node"),
        ] {
            for half in [
                "register/start",
                "register/finish",
                "login/start",
                "login/finish",
            ] {
                let path = format!("/api/passkey/{half}");
                let (status, body) = send_from(&app, from, "POST", &path, &[], None).await;
                assert_eq!(
                    status,
                    axum::http::StatusCode::FORBIDDEN,
                    "{why} on {path}: {body}"
                );
            }
        }

        let (status, body) =
            send_from(&app, PHONE, "POST", "/api/passkey/login/start", &[], None).await;
        assert_eq!(status, axum::http::StatusCode::OK, "{body}");
    }

    /// One node's wrong codes void no other node's open code.
    #[tokio::test]
    async fn five_wrong_codes_from_one_node_leave_the_code_open_for_another() {
        let passkeys = passkey::Passkeys::memory();
        let code = passkeys.enrol_code();
        let app = gated(passkeys);
        let enrol = |from, code: &str| {
            let asked = serde_json::json!({ "code": code, "device": "Mac" });
            let path = "/api/passkey/register/start";
            send_from(&app, from, "POST", path, &[], Some(asked))
        };

        for _ in 0..5 {
            let (status, body) = enrol(MAC, "WRONGONE").await;
            assert_eq!(status, axum::http::StatusCode::UNAUTHORIZED, "{body}");
        }

        let (status, body) = enrol(PHONE, &code).await;
        assert_eq!(status, axum::http::StatusCode::OK, "the phone: {body}");
        let (status, body) = enrol(MAC, &code).await;
        assert_eq!(
            status,
            axum::http::StatusCode::UNAUTHORIZED,
            "the node that guessed: {body}"
        );
    }

    /// A node past the cap is refused, and it stops no other node.
    #[tokio::test]
    async fn the_seventeenth_open_ceremony_from_one_node_is_429() {
        let (passkeys, _) = signed_in();
        let app = gated(passkeys);
        let start = |from| send_from(&app, from, "POST", "/api/passkey/login/start", &[], None);

        for nth in 1..=16 {
            let (status, body) = start(MAC).await;
            assert_eq!(status, axum::http::StatusCode::OK, "{nth}: {body}");
        }
        let (status, body) = start(MAC).await;
        assert_eq!(status, axum::http::StatusCode::TOO_MANY_REQUESTS, "{body}");
        assert!(body.contains("wait 5 minutes"), "{body}");

        let (status, body) = start(PHONE).await;
        assert_eq!(status, axum::http::StatusCode::OK, "the phone: {body}");
    }

    /// [`named_hub`] with thread `a` of `web` in its store, whose guests are
    /// asked of `inventory`.
    async fn hosting<I: Inventory + Clone + Send + Sync + 'static>(
        inventory: I,
    ) -> heartbeat::Fleet {
        let (store, _) = store::tests::scratch();
        store
            .adopt(vec![store::tests::live("a", Some(TITLE), None)])
            .await
            .expect("a row");
        heartbeat::Fleet {
            store: Some(store),
            rooms: room::Rooms::new(chat::Registry::default(), inventory, None, None),
            ..named_hub()
        }
    }

    /// [`gated`] over [`hosting`], which a new call restarts.
    async fn hosted(passkeys: &passkey::Passkeys) -> Router {
        app(
            hosting(tailnet()).await,
            write::Authoriser::new(tailnet(), &[], Path::new(SOCKET), passkeys.clone()),
            web::placeholder(),
        )
    }

    const INVITE: &str = "/api/workspaces/web/threads/a/invite";
    const GUESTS: &str = "/api/workspaces/web/threads/a/guests";
    const DRIVER: &str = "/api/workspaces/web/threads/a/driver";
    const JOIN: &str = "/api/guest/join";
    const BEAT: &str = "/api/guest/heartbeat";
    const VISIT: &str = "/api/guest/visit";
    const WATCH: &str = "/api/guest/chat";
    const TITLE: &str = "Fix the flaky test";
    const MINUTE: std::time::Duration = std::time::Duration::from_secs(60);
    const NO_LINK: &str = "this guest link is not open";
    const NO_LEASE: &str = "no guest visit is live";
    const FULL: &str = "five guests already watch this session";

    fn hex(text: &str) -> bool {
        text.len() == 32 && text.bytes().all(|b| b.is_ascii_hexdigit())
    }

    /// A link the owner makes with `cookie`, as its lease id and its code.
    async fn invited(app: &Router, cookie: &str, hours: u64) -> (String, String) {
        let asked = serde_json::json!({ "hours": hours });
        let (status, body) = send_from(
            app,
            PHONE,
            "POST",
            INVITE,
            &[("cookie", cookie)],
            Some(asked),
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::CREATED, "{body}");
        let made: serde_json::Value = serde_json::from_str(&body).expect("JSON");
        let id = made["id"].as_str().expect("an id").to_owned();
        let code = made["url"]
            .as_str()
            .and_then(|url| url.strip_prefix(&format!("https://{HUB}:8443/join/")))
            .expect("a link on the dashboard's origin")
            .to_owned();
        assert!(hex(&id) && hex(&code), "{body}");
        (id, code)
    }

    async fn join(
        app: &Router,
        from: SocketAddr,
        code: &str,
    ) -> (axum::http::StatusCode, axum::http::HeaderMap, String) {
        let asked = serde_json::json!({ "code": code });
        answered(app, from, "POST", JOIN, &[], Some(asked)).await
    }

    /// The `Cookie` header of a lease that [`THEIRS`] opens with `code`.
    async fn joined(app: &Router, code: &str) -> String {
        let (status, headers, body) = join(app, THEIRS, code).await;
        assert_eq!(status, axum::http::StatusCode::NO_CONTENT, "{body}");
        let set = headers["set-cookie"].to_str().expect("ascii");
        set.split(';').next().expect("a pair").to_owned()
    }

    async fn beat(
        app: &Router,
        from: SocketAddr,
        cookie: &str,
    ) -> (axum::http::StatusCode, String) {
        send_from(app, from, "POST", BEAT, &[("cookie", cookie)], None).await
    }

    /// The owner's page, the hub and a guest who holds a 1 hour lease, as
    /// (app, the owner's cookie, the lease id, the guest's cookie).
    async fn visited() -> (Router, String, String, String) {
        let (passkeys, owner) = signed_in();
        let app = hosted(&passkeys).await;
        let (id, code) = invited(&app, &owner, 1).await;
        let guest = joined(&app, &code).await;
        (app, owner, id, guest)
    }

    #[tokio::test(start_paused = true)]
    async fn only_the_owner_makes_a_guest_link() {
        let (passkeys, owner) = signed_in();
        let minted = passkeys.mint_agent("web");
        let bearer = format!("Bearer {}", minted.token);
        let app = hosted(&passkeys).await;
        let hour = || Some(serde_json::json!({ "hours": 1 }));

        for hours in [1, 4, 8] {
            invited(&app, &owner, hours).await;
        }

        let (status, body) = send_from(&app, PHONE, "POST", INVITE, &[], hour()).await;
        assert_eq!(status, axum::http::StatusCode::UNAUTHORIZED, "{body}");
        let agent = [("authorization", bearer.as_str())];
        let (status, body) = send_from(&app, PHONE, "POST", INVITE, &agent, hour()).await;
        assert_eq!(status, axum::http::StatusCode::FORBIDDEN, "{body}");

        let owner = [("cookie", owner.as_str())];
        let two = Some(serde_json::json!({ "hours": 2 }));
        let (status, body) = send_from(&app, PHONE, "POST", INVITE, &owner, two).await;
        assert_eq!(status, axum::http::StatusCode::BAD_REQUEST, "{body}");
        let gone = "/api/workspaces/web/threads/nosuch/invite";
        let (status, body) = send_from(&app, PHONE, "POST", gone, &owner, hour()).await;
        assert_eq!(status, axum::http::StatusCode::NOT_FOUND, "{body}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_guest_opens_a_link_once_and_holds_a_lease() {
        let (passkeys, owner) = signed_in();
        let app = hosted(&passkeys).await;
        let (_, code) = invited(&app, &owner, 4).await;

        let (status, headers, body) = join(&app, THEIRS, &code).await;
        assert_eq!(status, axum::http::StatusCode::NO_CONTENT, "{body}");
        let set = headers["set-cookie"].to_str().expect("ascii");
        let mut parts = set.split("; ");
        let guest = parts.next().expect("a pair");
        let token = guest
            .strip_prefix("__Host-yantra_guest=")
            .expect("its name");
        assert!(hex(token) && token != code, "{set}");
        assert_eq!(
            parts.collect::<Vec<_>>(),
            [
                "Secure",
                "HttpOnly",
                "SameSite=Strict",
                "Path=/",
                "Max-Age=14400"
            ]
        );

        let (status, body) = beat(&app, THEIRS, guest).await;
        assert_eq!(status, axum::http::StatusCode::NO_CONTENT, "{body}");

        for (from, why) in [(THEIRS, "the same node"), (MAC, "another node")] {
            let (status, _, body) = join(&app, from, &code).await;
            assert_eq!(status, axum::http::StatusCode::FORBIDDEN, "{why}: {body}");
            assert!(body.starts_with(NO_LINK), "{why}: {body}");
        }
        let (status, _, body) = join(&app, THEIRS, "0123456789abcdef0123456789abcdef").await;
        assert_eq!(status, axum::http::StatusCode::FORBIDDEN, "{body}");
        assert!(body.starts_with(NO_LINK), "a code nobody made: {body}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_guest_link_opens_within_30_minutes_and_not_after() {
        let (passkeys, owner) = signed_in();
        let app = hosted(&passkeys).await;
        let (_, early) = invited(&app, &owner, 1).await;
        let (_, late) = invited(&app, &owner, 1).await;

        tokio::time::advance(30 * MINUTE - std::time::Duration::from_secs(1)).await;
        joined(&app, &early).await;

        tokio::time::advance(std::time::Duration::from_secs(1)).await;
        let (status, _, body) = join(&app, THEIRS, &late).await;
        assert_eq!(status, axum::http::StatusCode::FORBIDDEN, "{body}");
        assert!(body.starts_with(NO_LINK), "{body}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_guest_lease_ends_after_5_minutes_of_silence_and_a_beat_keeps_it() {
        let (app, _, _, guest) = visited().await;

        for _ in 0..3 {
            tokio::time::advance(4 * MINUTE).await;
            let (status, body) = beat(&app, THEIRS, &guest).await;
            assert_eq!(status, axum::http::StatusCode::NO_CONTENT, "{body}");
        }

        tokio::time::advance(5 * MINUTE).await;
        let (status, body) = beat(&app, THEIRS, &guest).await;
        assert_eq!(status, axum::http::StatusCode::FORBIDDEN, "{body}");
        assert!(body.starts_with(NO_LEASE), "{body}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_guest_lease_ends_at_its_cap_whatever_the_heartbeat() {
        let (app, _, _, guest) = visited().await;

        for minute in (4..60).step_by(4) {
            tokio::time::advance(4 * MINUTE).await;
            let (status, body) = beat(&app, THEIRS, &guest).await;
            assert_eq!(
                status,
                axum::http::StatusCode::NO_CONTENT,
                "{minute}: {body}"
            );
        }

        tokio::time::advance(4 * MINUTE).await;
        let (status, body) = beat(&app, THEIRS, &guest).await;
        assert_eq!(
            status,
            axum::http::StatusCode::FORBIDDEN,
            "at 1 hour: {body}"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_guest_lease_ends_when_the_owner_ends_it() {
        let (app, owner, id, guest) = visited().await;
        let path = format!("/api/guests/{id}");

        for (from, cookie, why) in [(THEIRS, &guest, "the guest"), (PHONE, &guest, "no session")] {
            let (status, body) =
                send_from(&app, from, "DELETE", &path, &[("cookie", cookie)], None).await;
            assert_eq!(
                status,
                axum::http::StatusCode::UNAUTHORIZED,
                "{why}: {body}"
            );
        }
        let (status, body) = beat(&app, THEIRS, &guest).await;
        assert_eq!(status, axum::http::StatusCode::NO_CONTENT, "{body}");

        let (status, body) = send(&app, "DELETE", &path, &[("cookie", &owner)]).await;
        assert_eq!(status, axum::http::StatusCode::NO_CONTENT, "{body}");
        let (status, body) = beat(&app, THEIRS, &guest).await;
        assert_eq!(status, axum::http::StatusCode::FORBIDDEN, "{body}");
        let (status, body) = send(&app, "DELETE", &path, &[("cookie", &owner)]).await;
        assert_eq!(status, axum::http::StatusCode::NOT_FOUND, "{body}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_restart_ends_every_guest_lease() {
        let (passkeys, owner) = signed_in();
        let app = hosted(&passkeys).await;
        let (_, code) = invited(&app, &owner, 8).await;
        let (_, unopened) = invited(&app, &owner, 8).await;
        let guest = joined(&app, &code).await;

        let restarted = hosted(&passkeys).await;

        let (status, body) = beat(&restarted, THEIRS, &guest).await;
        assert_eq!(status, axum::http::StatusCode::FORBIDDEN, "{body}");
        let (status, _, body) = join(&restarted, THEIRS, &unopened).await;
        assert_eq!(status, axum::http::StatusCode::FORBIDDEN, "{body}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_guest_cookie_from_another_node_or_another_user_is_refused() {
        let (app, _, _, guest) = visited().await;

        for (from, why) in [(MAC, "another node"), (PHONE, "the owner's phone")] {
            let (status, body) = beat(&app, from, &guest).await;
            assert_eq!(status, axum::http::StatusCode::FORBIDDEN, "{why}: {body}");
            assert!(body.starts_with(NO_LEASE), "{why}: {body}");
        }
        let (status, body) = beat(&app, THEIRS, "").await;
        assert_eq!(
            status,
            axum::http::StatusCode::FORBIDDEN,
            "no cookie: {body}"
        );

        let (status, body) = beat(&app, THEIRS, &guest).await;
        assert_eq!(
            status,
            axum::http::StatusCode::NO_CONTENT,
            "the guest: {body}"
        );
    }

    /// ADR-0048 decision 5: the cookie is not a passkey session.
    #[tokio::test(start_paused = true)]
    async fn a_guest_cookie_passes_no_owner_route() {
        let (app, _, id, guest) = visited().await;
        let end = format!("/api/guests/{id}");

        for from in [THEIRS, PHONE] {
            for (method, path) in [
                ("GET", "/api/workspaces"),
                ("GET", "/api/rooms"),
                ("POST", INVITE),
                ("GET", GUESTS),
                ("PUT", DRIVER),
                ("DELETE", end.as_str()),
                ("POST", "/api/guest"),
            ] {
                let asked = match path {
                    INVITE => Some(serde_json::json!({ "hours": 1 })),
                    DRIVER => Some(serde_json::json!({ "guest": id })),
                    _ => None,
                };
                let cookie = [("cookie", guest.as_str())];
                let (status, body) = send_from(&app, from, method, path, &cookie, asked).await;
                assert_eq!(
                    status,
                    axum::http::StatusCode::UNAUTHORIZED,
                    "{method} {path} from {from}: {body}"
                );
            }
        }
    }

    /// The list the owner's page reads at `path`, as JSON and as its text.
    async fn guests(app: &Router, cookie: &str, path: &str) -> (Vec<serde_json::Value>, String) {
        let (status, body) = send(app, "GET", path, &[("cookie", cookie)]).await;
        assert_eq!(status, axum::http::StatusCode::OK, "{body}");
        (serde_json::from_str(&body).expect("a JSON list"), body)
    }

    #[tokio::test(start_paused = true)]
    async fn the_guest_list_holds_each_link_and_visit_of_one_thread() {
        let (passkeys, owner) = signed_in();
        let app = hosted(&passkeys).await;
        let other = "/api/workspaces/web/threads/b/guests";
        assert!(guests(&app, &owner, GUESTS).await.0.is_empty());

        let (id, code) = invited(&app, &owner, 4).await;
        tokio::time::advance(MINUTE).await;
        let (seen, body) = guests(&app, &owner, GUESTS).await;
        assert_eq!(
            seen,
            [
                serde_json::json!({ "id": id, "opened": false, "label": null, "driving": false,
                                 "since": 60, "left": 1740 })
            ],
            "a link nobody opened"
        );
        assert!(!body.contains(&code), "{body}");

        let guest = joined(&app, &code).await;
        let token = guest.split('=').nth(1).expect("a token");
        tokio::time::advance(2 * MINUTE).await;
        let (seen, body) = guests(&app, &owner, GUESTS).await;
        assert_eq!(
            seen,
            [
                serde_json::json!({ "id": id, "opened": true, "label": "Guest 1", "driving": false,
                                 "since": 120, "left": 4 * 3600 - 120 })
            ],
            "a visit, counted from the join"
        );
        assert!(!body.contains(&code) && !body.contains(token), "{body}");

        assert!(
            guests(&app, &owner, other).await.0.is_empty(),
            "another thread"
        );
        let nobody = "/api/workspaces/web/threads/nosuch/guests";
        assert!(
            guests(&app, &owner, nobody).await.0.is_empty(),
            "a thread the store has not seen"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_guest_leaves_the_list_at_end_at_the_cap_and_after_silence() {
        let (app, owner, id, _) = visited().await;
        let (link, _) = invited(&app, &owner, 1).await;
        let ids = |seen: Vec<serde_json::Value>| -> Vec<String> {
            let id = |entry: &serde_json::Value| entry["id"].as_str().map(str::to_owned);
            seen.iter().filter_map(id).collect()
        };
        let listed = ids(guests(&app, &owner, GUESTS).await.0);
        assert_eq!(listed.len(), 2, "the visit and the link: {listed:?}");

        let end = format!("/api/guests/{link}");
        let (status, body) = send(&app, "DELETE", &end, &[("cookie", &owner)]).await;
        assert_eq!(status, axum::http::StatusCode::NO_CONTENT, "{body}");
        assert_eq!(ids(guests(&app, &owner, GUESTS).await.0), [id]);

        tokio::time::advance(5 * MINUTE).await;
        assert!(
            guests(&app, &owner, GUESTS).await.0.is_empty(),
            "5 minutes with no heartbeat"
        );

        let (capped, code) = invited(&app, &owner, 1).await;
        let guest = joined(&app, &code).await;
        for _ in 0..14 {
            tokio::time::advance(4 * MINUTE).await;
            beat(&app, THEIRS, &guest).await;
        }
        assert_eq!(ids(guests(&app, &owner, GUESTS).await.0), [capped]);
        tokio::time::advance(4 * MINUTE).await;
        assert!(
            guests(&app, &owner, GUESTS).await.0.is_empty(),
            "the cap, whatever the heartbeat"
        );
    }

    /// The `Cookie` header of a read-only session that `owner` makes.
    async fn read_only(app: &Router, owner: &str) -> String {
        let walk = "/api/sessions/read/walk";
        let (_, body) = send(app, "POST", walk, &[("cookie", owner)]).await;
        let made: serde_json::Value = serde_json::from_str(&body).expect("JSON");
        let token = made["token"].as_str().expect("a token");
        format!("{}={token}", passkey::COOKIE)
    }

    /// `PUT` the driver of thread `a` with `cookie`: lease `guest`, or the
    /// take back.
    async fn drive(
        app: &Router,
        cookie: &str,
        path: &str,
        guest: Option<&str>,
    ) -> (axum::http::StatusCode, String) {
        let asked = Some(serde_json::json!({ "guest": guest }));
        send_from(app, PHONE, "PUT", path, &[("cookie", cookie)], asked).await
    }

    /// Who the list says drives thread `a`, by lease id.
    async fn driving(app: &Router, owner: &str) -> Vec<String> {
        let (seen, _) = guests(app, owner, GUESTS).await;
        let driving = seen.iter().filter(|guest| guest["driving"] == true);
        driving
            .filter_map(|guest| guest["id"].as_str().map(str::to_owned))
            .collect()
    }

    /// ADR-0048 decision 6: the owner passes the controls to a visit and
    /// takes them back.
    #[tokio::test(start_paused = true)]
    async fn the_owner_passes_the_controls_to_a_visit_and_takes_them_back() {
        let (app, owner, id, _) = visited().await;
        let (link, _) = invited(&app, &owner, 1).await;
        assert!(driving(&app, &owner).await.is_empty(), "the owner starts");

        let (status, body) = drive(&app, &owner, DRIVER, Some(&id)).await;
        assert_eq!(status, axum::http::StatusCode::NO_CONTENT, "{body}");
        assert_eq!(driving(&app, &owner).await, [id.as_str()]);

        let other = "/api/workspaces/web/threads/b/driver";
        for (path, guest, why) in [
            (DRIVER, link.as_str(), "a link nobody opened"),
            (DRIVER, "0123456789abcdef0123456789abcdef", "no such id"),
            (other, id.as_str(), "a visit to another thread"),
        ] {
            let (status, body) = drive(&app, &owner, path, Some(guest)).await;
            assert_eq!(status, axum::http::StatusCode::NOT_FOUND, "{why}: {body}");
        }
        assert_eq!(driving(&app, &owner).await, [id.as_str()], "it stays");

        let (status, body) = drive(&app, &owner, DRIVER, None).await;
        assert_eq!(status, axum::http::StatusCode::NO_CONTENT, "{body}");
        assert!(driving(&app, &owner).await.is_empty(), "the take back");
        let (status, body) = drive(&app, &owner, DRIVER, None).await;
        assert_eq!(status, axum::http::StatusCode::NO_CONTENT, "again: {body}");

        // *End* returns the controls too.
        drive(&app, &owner, DRIVER, Some(&id)).await;
        let end = format!("/api/guests/{id}");
        let (status, body) = send(&app, "DELETE", &end, &[("cookie", &owner)]).await;
        assert_eq!(status, axum::http::StatusCode::NO_CONTENT, "{body}");
        assert!(driving(&app, &owner).await.is_empty());
    }

    /// Only the owner's full session moves the controls.
    #[tokio::test(start_paused = true)]
    async fn only_the_owner_passes_the_controls() {
        let (app, owner, id, guest) = visited().await;
        let reader = read_only(&app, &owner).await;
        let asked = || Some(serde_json::json!({ "guest": id }));

        let (status, body) = send_from(&app, PHONE, "PUT", DRIVER, &[], asked()).await;
        assert_eq!(status, axum::http::StatusCode::UNAUTHORIZED, "{body}");
        for from in [THEIRS, PHONE] {
            let cookie = [("cookie", guest.as_str())];
            let (status, body) = send_from(&app, from, "PUT", DRIVER, &cookie, asked()).await;
            assert_eq!(
                status,
                axum::http::StatusCode::UNAUTHORIZED,
                "a guest's cookie from {from}: {body}"
            );
        }
        let reader = [("cookie", reader.as_str())];
        let (status, body) = send_from(&app, PHONE, "PUT", DRIVER, &reader, asked()).await;
        assert_eq!(status, axum::http::StatusCode::FORBIDDEN, "{body}");
        assert!(body.starts_with("this session is read-only"), "{body}");
        let evil = [
            ("cookie", owner.as_str()),
            ("origin", "https://evil.example"),
        ];
        let (status, body) = send_from(&app, PHONE, "PUT", DRIVER, &evil, asked()).await;
        assert_eq!(status, axum::http::StatusCode::FORBIDDEN, "{body}");

        assert!(driving(&app, &owner).await.is_empty(), "nobody moved them");
    }

    /// The list is the owner's: a read-only session reads it, and nobody else.
    #[tokio::test(start_paused = true)]
    async fn only_the_owner_reads_the_guests_of_a_thread() {
        let (passkeys, owner) = signed_in();
        let minted = passkeys.mint_agent("web");
        let bearer = format!("Bearer {}", minted.token);
        let app = hosted(&passkeys).await;
        let reader = read_only(&app, &owner).await;
        invited(&app, &owner, 1).await;

        let (status, body) = send_from(&app, PHONE, "GET", GUESTS, &[], None).await;
        assert_eq!(status, axum::http::StatusCode::UNAUTHORIZED, "{body}");
        let agent = [("authorization", bearer.as_str())];
        let (status, body) = send_from(&app, PHONE, "GET", GUESTS, &agent, None).await;
        assert_eq!(status, axum::http::StatusCode::FORBIDDEN, "{body}");

        assert_eq!(guests(&app, &reader, GUESTS).await.0.len(), 1);
    }

    /// A link preview is a `GET` from the sender's phone, so it must spend nothing.
    #[tokio::test(start_paused = true)]
    async fn a_get_of_a_guest_link_is_the_dashboard_and_the_code_still_opens() {
        let dir = std::env::temp_dir().join("yantra-web-y841");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a temp dir");
        std::fs::write(dir.join("index.html"), "<title>Yantra</title>").expect("index");
        let (passkeys, owner) = signed_in();
        let app = app(
            hosting(tailnet()).await,
            write::Authoriser::new(tailnet(), &[], Path::new(SOCKET), passkeys),
            dashboard(Some(dir)).expect("a directory with an index"),
        );
        let (_, code) = invited(&app, &owner, 1).await;

        for from in [PHONE, THEIRS] {
            let path = format!("/join/{code}");
            let (status, body) = send_from(&app, from, "GET", &path, &[], None).await;
            assert_eq!(status, axum::http::StatusCode::OK, "{body}");
            assert!(body.contains("Yantra"), "{body}");
        }

        joined(&app, &code).await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_node_with_no_person_opens_no_guest_link() {
        let (passkeys, owner) = signed_in();
        let app = hosted(&passkeys).await;
        let (_, code) = invited(&app, &owner, 1).await;

        for (from, why) in [(TAGGED, "a tagged node"), (NOBODY, "no peer")] {
            let (status, headers, body) = join(&app, from, &code).await;
            assert_eq!(status, axum::http::StatusCode::FORBIDDEN, "{why}: {body}");
            assert!(!headers.contains_key("set-cookie"), "{why}");
        }

        joined(&app, &code).await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_foreign_origin_or_a_read_only_session_opens_no_guest_link() {
        let (passkeys, owner) = signed_in();
        let app = hosted(&passkeys).await;
        let walk = "/api/sessions/read/walk";
        let (_, body) = send(&app, "POST", walk, &[("cookie", &owner)]).await;
        let made: serde_json::Value = serde_json::from_str(&body).expect("JSON");
        let reader = format!(
            "{}={}",
            passkey::COOKIE,
            made["token"].as_str().expect("a token")
        );
        let (_, code) = invited(&app, &owner, 1).await;
        let asked = || Some(serde_json::json!({ "code": code }));

        let evil = [("origin", "https://evil.example")];
        let (status, body) = send_from(&app, THEIRS, "POST", JOIN, &evil, asked()).await;
        assert_eq!(status, axum::http::StatusCode::FORBIDDEN, "{body}");
        assert!(
            body.contains("only the dashboard's own page may write"),
            "{body}"
        );

        let reader = [("cookie", reader.as_str())];
        let (status, body) = send_from(&app, PHONE, "POST", JOIN, &reader, asked()).await;
        assert_eq!(status, axum::http::StatusCode::FORBIDDEN, "{body}");
        assert!(body.starts_with(READ_ONLY), "{body}");

        let ours = format!("https://{HUB}:8443");
        let ours = [("origin", ours.as_str())];
        let (status, body) = send_from(&app, THEIRS, "POST", JOIN, &ours, asked()).await;
        assert_eq!(status, axum::http::StatusCode::NO_CONTENT, "{body}");
    }

    /// Nothing was decided about the caller, so it is no refusal of them.
    #[tokio::test(start_paused = true)]
    async fn a_tailnet_that_cannot_answer_is_503_for_a_guest_and_spends_no_code() {
        #[derive(Clone)]
        struct Down(std::sync::Arc<std::sync::atomic::AtomicBool>, Fake);
        impl Inventory for Down {
            async fn machines(
                &self,
            ) -> Result<Vec<yantra_core::inventory::MachineInfo>, yantra_core::inventory::Error>
            {
                self.1.machines().await
            }
            async fn addresses(&self) -> Result<Vec<IpAddr>, yantra_core::inventory::Error> {
                self.1.addresses().await
            }
            async fn whois(
                &self,
                address: IpAddr,
            ) -> Result<Option<yantra_core::inventory::Caller>, yantra_core::inventory::Error>
            {
                if self.0.load(std::sync::atomic::Ordering::Relaxed) {
                    return Err(yantra_core::inventory::Error::Command {
                        stderr: "failed to connect to local tailscaled".into(),
                    });
                }
                self.1.whois(address).await
            }
            async fn owner(&self) -> Result<u64, yantra_core::inventory::Error> {
                self.1.owner().await
            }
        }
        let down = std::sync::Arc::<std::sync::atomic::AtomicBool>::default();
        let (passkeys, owner) = signed_in();
        let app = app(
            hosting(Down(down.clone(), tailnet())).await,
            write::Authoriser::new(tailnet(), &[], Path::new(SOCKET), passkeys),
            web::placeholder(),
        );
        let (_, code) = invited(&app, &owner, 1).await;
        let (_, other) = invited(&app, &owner, 1).await;
        let guest = joined(&app, &other).await;

        down.store(true, std::sync::atomic::Ordering::Relaxed);
        let (status, _, body) = join(&app, THEIRS, &code).await;
        assert_eq!(
            status,
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            "{body}"
        );
        let (status, body) = beat(&app, THEIRS, &guest).await;
        assert_eq!(
            status,
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            "{body}"
        );

        down.store(false, std::sync::atomic::Ordering::Relaxed);
        joined(&app, &code).await;
        let (status, body) = beat(&app, THEIRS, &guest).await;
        assert_eq!(status, axum::http::StatusCode::NO_CONTENT, "{body}");
    }

    /// ADR-0048 decision 4: 5 guests at once on one session.
    #[tokio::test(start_paused = true)]
    async fn five_guests_hold_a_session_and_the_sixth_link_opens_when_a_seat_is_free() {
        let (passkeys, owner) = signed_in();
        let app = hosted(&passkeys).await;
        let mut first = None;
        for _ in 0..5 {
            let (id, code) = invited(&app, &owner, 1).await;
            joined(&app, &code).await;
            first.get_or_insert(id);
        }
        let (_, sixth) = invited(&app, &owner, 1).await;

        for _ in 0..2 {
            let (status, headers, body) = join(&app, MAC, &sixth).await;
            assert_eq!(status, axum::http::StatusCode::FORBIDDEN, "{body}");
            assert!(body.starts_with(FULL), "{body}");
            assert!(!headers.contains_key("set-cookie"), "a full answer");
        }

        let path = format!("/api/guests/{}", first.expect("five leases"));
        let (status, body) = send(&app, "DELETE", &path, &[("cookie", &owner)]).await;
        assert_eq!(status, axum::http::StatusCode::NO_CONTENT, "{body}");
        let (status, headers, body) = join(&app, MAC, &sixth).await;
        assert_eq!(status, axum::http::StatusCode::NO_CONTENT, "{body}");
        assert!(headers.contains_key("set-cookie"), "the code was not spent");
    }

    async fn visit(
        app: &Router,
        from: SocketAddr,
        cookie: &str,
    ) -> (axum::http::StatusCode, String) {
        send_from(app, from, "GET", VISIT, &[("cookie", cookie)], None).await
    }

    #[tokio::test(start_paused = true)]
    async fn a_guest_reads_the_title_of_its_session_and_nothing_else_of_it() {
        let (app, owner, id, guest) = visited().await;

        let (status, body) = visit(&app, THEIRS, &guest).await;
        assert_eq!(status, axum::http::StatusCode::OK, "{body}");
        assert_eq!(body, format!(r#"{{"title":"{TITLE}","label":"Guest 1"}}"#));

        for (from, cookie, why) in [
            (THEIRS, "", "no cookie"),
            (MAC, guest.as_str(), "another identity"),
            (PHONE, owner.as_str(), "a passkey session"),
        ] {
            let (status, body) = visit(&app, from, cookie).await;
            assert_eq!(status, axum::http::StatusCode::FORBIDDEN, "{why}: {body}");
            assert!(body.starts_with(NO_LEASE), "{why}: {body}");
        }

        let path = format!("/api/guests/{id}");
        let (status, body) = send(&app, "DELETE", &path, &[("cookie", &owner)]).await;
        assert_eq!(status, axum::http::StatusCode::NO_CONTENT, "{body}");
        let (status, body) = visit(&app, THEIRS, &guest).await;
        assert_eq!(
            status,
            axum::http::StatusCode::FORBIDDEN,
            "after End: {body}"
        );

        let (app, _, _, guest) = visited().await;
        tokio::time::advance(5 * MINUTE).await;
        let (status, body) = visit(&app, THEIRS, &guest).await;
        assert_eq!(status, axum::http::StatusCode::FORBIDDEN, "silence: {body}");
    }

    /// An upgrade of the guest's socket from `from`, with the headers `with`.
    async fn watch_from(
        app: &Router,
        from: SocketAddr,
        with: &[(&str, &str)],
    ) -> (axum::http::StatusCode, String) {
        let mut headers = vec![
            ("connection", "upgrade"),
            ("upgrade", "websocket"),
            ("sec-websocket-version", "13"),
            ("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ=="),
        ];
        headers.extend_from_slice(with);
        send_from(app, from, "GET", WATCH, &headers, None).await
    }

    /// The guest's socket asks for a live lease and the dashboard's `Origin`,
    /// and a passkey session or an agent token is no lease.
    #[tokio::test(start_paused = true)]
    async fn the_guest_socket_needs_a_live_lease_from_the_dashboards_own_page() {
        let (passkeys, owner) = signed_in();
        let bearer = format!("Bearer {}", passkeys.mint_agent("web").token);
        let app = hosted(&passkeys).await;
        let (id, code) = invited(&app, &owner, 1).await;
        let guest = joined(&app, &code).await;

        for (from, with, why) in [
            (THEIRS, vec![], "no cookie"),
            (PHONE, vec![("cookie", owner.as_str())], "a passkey session"),
            (
                THEIRS,
                vec![("authorization", bearer.as_str())],
                "an agent token",
            ),
            (MAC, vec![("cookie", guest.as_str())], "another identity"),
        ] {
            let (status, body) = watch_from(&app, from, &with).await;
            assert_eq!(status, axum::http::StatusCode::FORBIDDEN, "{why}: {body}");
            assert!(body.starts_with(NO_LEASE), "{why}: {body}");
        }

        let evil = [
            ("cookie", guest.as_str()),
            ("origin", "https://evil.example"),
        ];
        let (status, body) = watch_from(&app, THEIRS, &evil).await;
        assert_eq!(status, axum::http::StatusCode::FORBIDDEN, "{body}");
        assert!(
            body.contains("only the dashboard's own page may write"),
            "{body}"
        );

        // The gate and the route pass the lease. `oneshot` holds no
        // connection to upgrade, which is the 426.
        let origin = format!("https://{HUB}:8443");
        let ours = [("cookie", guest.as_str()), ("origin", origin.as_str())];
        let (status, body) = watch_from(&app, THEIRS, &ours).await;
        assert_eq!(status, axum::http::StatusCode::UPGRADE_REQUIRED, "{body}");

        let path = format!("/api/guests/{id}");
        let (status, body) = send(&app, "DELETE", &path, &[("cookie", &owner)]).await;
        assert_eq!(status, axum::http::StatusCode::NO_CONTENT, "{body}");
        let (status, body) = watch_from(&app, THEIRS, &ours).await;
        assert_eq!(
            status,
            axum::http::StatusCode::FORBIDDEN,
            "after End: {body}"
        );
        assert!(body.starts_with(NO_LEASE), "{body}");
    }

    /// A lease on thread `a` of `workspace` that `guest` holds, as its id and
    /// its token, made in the store with no request.
    fn leased(
        fleet: &heartbeat::Fleet,
        workspace: &str,
        guest: &yantra_multiplayer::lease::Identity,
    ) -> (String, String) {
        let now = tokio::time::Instant::now().into_std();
        let thread = yantra_multiplayer::room::Thread {
            workspace: workspace.to_owned(),
            thread: "a".to_owned(),
        };
        let cap = yantra_multiplayer::lease::Cap::hours(1).expect("a cap");
        let mut leases = fleet.guests.lock().expect("a lock");
        let link = leases.invite(thread, cap, now).expect("entropy");
        let (token, _) = leases
            .open(&link.code, guest.clone(), now)
            .expect("it opens");
        (link.id, token)
    }

    fn their_identity() -> yantra_multiplayer::lease::Identity {
        yantra_multiplayer::lease::Identity {
            node: "nTHEIRS".to_owned(),
            user: 2,
        }
    }

    /// ADR-0048 decision 3: an open guest socket ends with its lease.
    #[tokio::test(start_paused = true)]
    async fn an_open_guest_socket_learns_within_5_s_that_its_lease_ended() {
        const SOON: std::time::Duration = std::time::Duration::from_secs(5);
        let fleet = hosting(tailnet()).await;
        let (id, token) = leased(&fleet, "web", &their_identity());
        let ended = guest::lease_ended(fleet.guests.clone(), token, their_identity());
        tokio::pin!(ended);

        let waited = tokio::time::timeout(4 * MINUTE, &mut ended).await;
        assert!(waited.is_err(), "the lease lives");
        let now = tokio::time::Instant::now().into_std();
        assert!(fleet.guests.lock().expect("a lock").end(&id, now));
        let waited = tokio::time::timeout(SOON, &mut ended).await;
        assert!(waited.is_ok(), "End");

        let (_, token) = leased(&fleet, "web", &their_identity());
        let ended = guest::lease_ended(fleet.guests.clone(), token, their_identity());
        let waited = tokio::time::timeout(5 * MINUTE + SOON, ended).await;
        assert!(waited.is_ok(), "5 minutes with no heartbeat");
    }

    /// Over a real listener: a lease upgrades, and what the daemon says of a
    /// workspace it cannot load reaches the guest with no path and no name.
    #[tokio::test]
    async fn a_guest_socket_upgrades_and_the_daemons_words_name_no_path() {
        use terminal::tests::{TEXT, connect_to, frame};
        use tokio::io::AsyncBufReadExt;

        let mut fake = tailnet();
        let guest = fake.callers[&THEIRS.ip()].clone();
        fake.callers
            .insert(IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), guest);
        let fleet = hosting(fake.clone()).await;
        let (_, token) = leased(&fleet, "yantra-test-no-such-workspace", &their_identity());
        let authoriser =
            write::Authoriser::new(fake, &[], Path::new(SOCKET), passkey::Passkeys::trusting());
        let api = guest::router(authoriser, fleet);
        let cookie = format!("Cookie: __Host-yantra_guest={token}\r\n");

        let mut socket = connect_to(api, WATCH, &cookie).await;
        let mut line = String::new();
        socket.read_line(&mut line).await.expect("a status");
        assert!(line.starts_with("HTTP/1.1 101"), "{line}");
        while line != "\r\n" {
            line.clear();
            socket.read_line(&mut line).await.expect("a header");
        }
        let (op, said) = frame(&mut socket).await.expect("a frame");
        assert_eq!(op, TEXT);
        let said: serde_json::Value = serde_json::from_slice(&said).expect("JSON");
        assert_eq!(
            said,
            serde_json::json!({"type": "error", "kind": "unreachable",
                               "said": "the session cannot be reached now"})
        );
        let (op, _) = frame(&mut socket).await.expect("a frame");
        assert_eq!(op, 0x8, "a close frame");
    }

    fn nowhere() -> PathBuf {
        let dir = std::env::temp_dir().join("yantra-web-y140-nowhere");
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    /// Y-140's one real decision, asserted as a refusal for R-22's reason: a
    /// test that the embedded copy *is served* passes just as well when it is
    /// served over a `YANTRA_WEB` its owner mistyped.
    #[cfg(feature = "embed-dashboard")]
    #[tokio::test]
    async fn a_wrong_directory_is_refused_even_though_the_binary_carries_a_dashboard() {
        let refused = dashboard(Some(nowhere())).expect_err("a directory that is not there");

        assert!(matches!(refused, Error::Dashboard(_)), "{refused}");
    }

    #[cfg(feature = "embed-dashboard")]
    #[tokio::test]
    async fn naming_no_directory_serves_the_dashboard_the_binary_carries() {
        use axum::body::Body;
        use axum::http::Request;
        use tower::ServiceExt;

        let response = dashboard(None)
            .expect("the binary carries one")
            .oneshot(
                Request::builder()
                    .uri("/")
                    .body(Body::empty())
                    .expect("a request"),
            )
            .await
            .expect("a response");

        assert_eq!(response.status(), axum::http::StatusCode::OK);
    }

    /// The default build is unchanged by any of the above: it refuses the same
    /// wrong directory and it still has nothing of its own to serve.
    #[cfg(not(feature = "embed-dashboard"))]
    #[tokio::test]
    async fn without_the_feature_a_wrong_directory_is_refused_and_none_is_the_placeholder() {
        assert!(matches!(
            dashboard(Some(nowhere())),
            Err(Error::Dashboard(_))
        ));
        assert!(web::embedded().is_none());
    }
}
