//! When to look. What a look *means* is [`yantra_core::snapshot`]'s (ADR-0012).
//!
//! Nothing here awaits ssh on behalf of a request: the tasks below look on
//! their own schedule and write into the snapshot, and a handler reads memory.

use std::future::Future;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::RwLock;
use tokio::time::{Interval, MissedTickBehavior};
use yantra_core::attention::Forge;
use yantra_core::github::{self, Github};
use yantra_core::inventory::{Inventory, MachineInfo, Os, Ownership};
use yantra_core::notify::Relay;
use yantra_core::snapshot::{Readiness, Reading, Snapshot};
use yantra_core::{doctor, sessions, status, update, workspace};

use crate::events::{self, Event, Events};
use crate::github::Grant;
use crate::heartbeat::Fleet;
use crate::notify::{Notifier, Teller, Viewers};
use crate::watch;

/// `ssh.rs` sets `ControlPersist=300`, so anything under five minutes keeps
/// every ssh master warm — the poll is what makes the fleet fast rather than a
/// tax on it. Q6 is why it is a constant: one owner, one fleet, nothing to tune.
const EVERY: Duration = Duration::from_secs(30);

/// How long a verb's wake waits before it looks again (Y-639). `up` and
/// `resume` return before `claude` registers: a fresh one took about 0.85 s to
/// appear on the laptop, and the Mac or a Pi is slower. The first look
/// after the wake then reads the agent as unclear, and this look corrects it.
const SETTLE: Duration = Duration::from_secs(5);

/// The looks that leave the tailnet, and where the sentence above inverts: a
/// GitHub poll warms nothing and is spent from the owner's own quota, which
/// their `gh` and their `git push` draw on too. GitHub asks for this directly
/// — `/notifications` answered `X-Poll-Interval: 60` on 2026-08-10, so `EVERY`
/// would poll it at twice the rate its server requests. Three classes share
/// it since Y-342: the inbox, the repository list, and the grant check.
const ATTENTION: Duration = Duration::from_secs(300);

/// M16 §3.6, after T3 Code: each watched PR is read every two minutes. The
/// reads are conditional, so a PR that did not change spends no quota.
const PULLS: Duration = Duration::from_secs(120);

/// ADR-0027 §2: the published version is read hourly and never on the
/// request path. One call an hour fits even GitHub's anonymous sixty.
const RELEASE: Duration = Duration::from_secs(3600);

/// Y-731: the first read after boot can run before DNS answers. An unreachable
/// GitHub is read again this soon, doubling each time up to the class's own
/// interval. Any answer, a refusal included, waits the full interval.
const RETRY: Duration = Duration::from_secs(5);

/// Where Caddy's admin API listens unless the Caddyfile says `admin off` (Y-777).
const PROXY_ADMIN: SocketAddr = SocketAddr::new(std::net::IpAddr::V4(Ipv4Addr::LOCALHOST), 2019);

/// The longest the first readiness look waits for the first machines reading,
/// so a `tailscale` that does not answer cannot stop the sweep.
const FIRST_MACHINES: Duration = Duration::from_secs(10);

/// Loopback answers or refuses at once, so a connect this slow is not an answer.
const PROXY_ADMIN_LIMIT: Duration = Duration::from_secs(2);

pub type Model = Arc<RwLock<Snapshot>>;

/// One task per class. A fleet-wide session query costs a full `ConnectTimeout`
/// for every machine that is asleep, and the two cheap classes must not queue
/// behind it.
///
/// The agent class is the expensive one and the only one that is not fleet-wide
/// by construction, so [`yantra_core::status::fleet`] groups it by machine —
/// which is what keeps `EVERY` affordable as workspaces are added.
///
/// It is also the one the notifier reads: two consecutive agent readings are
/// the whole of its input, so `relay` adds a send to a loop that already exists
/// rather than a loop of its own.
///
/// The three classes the `grant` answers reach off the tailnet, and are the
/// ones not on `EVERY` — see [`ATTENTION`] for why. **They also wake when the
/// grant changes**, so a sign-in shows its repositories now and a logout
/// empties them now, rather than at the next tick.
///
/// `proxied` is whether the daemon trusts a proxy account on the socket.
pub fn spawn<I: Inventory + Send + Sync + 'static>(
    fleet: &Fleet,
    inventory: I,
    grant: Grant,
    relay: Option<Relay>,
    pulls_relay: Option<Relay>,
    proxied: bool,
) {
    let model = &fleet.model;
    let viewers = fleet.viewers.clone();

    let machines = model.clone();
    let flips = fleet.events.clone();
    let looked = Arc::new(tokio::sync::Notify::new());
    let first_machines = looked.clone();
    tokio::spawn(async move {
        loop {
            look_at_machines(&machines, &inventory, &flips).await;
            looked.notify_one();
            tokio::time::sleep(EVERY).await;
        }
    });

    let workspaces = model.clone();
    tokio::spawn(async move {
        loop {
            look_at_workspaces(&workspaces).await;
            tokio::time::sleep(EVERY).await;
        }
    });

    let sessions = model.clone();
    let chats = fleet.chats.clone();
    tokio::spawn(async move {
        loop {
            look_at_sessions(&sessions, &chats).await;
            tokio::time::sleep(EVERY).await;
        }
    });

    let agents = model.clone();
    let remembered = fleet.events.clone();
    let woken = fleet.look_at_agents.clone();
    let push = fleet.push.clone();
    tokio::spawn(async move {
        let mut notifier = Notifier::new(relay).pushing(push);
        let mut settling = false;
        loop {
            look_at_agents(&agents, &mut notifier, &viewers, &remembered).await;
            tick_or_verb(&woken, &mut settling).await;
        }
    });

    let readiness = model.clone();
    let facts = fleet.facts.clone();
    tokio::spawn(async move {
        // The hub and the tailnet peers come from the first machines reading.
        let _ = tokio::time::timeout(FIRST_MACHINES, first_machines.notified()).await;
        let mut sweeps = sweep_starts();
        loop {
            sweeps.tick().await;
            look_at_hub(&readiness, &facts.listening_on).await;
            look_at_readiness(&readiness).await;
        }
    });

    let proxy_admin = model.clone();
    tokio::spawn(async move {
        let mut open = false;
        loop {
            look_at_proxy_admin(&proxy_admin, proxied, PROXY_ADMIN, &mut open).await;
            tokio::time::sleep(EVERY).await;
        }
    });

    let attention = model.clone();
    let forge = grant.clone();
    tokio::spawn(async move {
        let mut backoff = Backoff::new(ATTENTION);
        loop {
            let unreachable = look_at_attention(&attention, &forge).await;
            tick_or_change(&forge, backoff.next(unreachable)).await;
        }
    });

    let github = model.clone();
    let checked = grant.clone();
    tokio::spawn(async move {
        let mut last = None;
        let mut backoff = Backoff::new(ATTENTION);
        loop {
            let unreachable =
                look_at_github(&github, &checked, &Github::default(), &mut last).await;
            tick_or_change(&checked, backoff.next(unreachable)).await;
        }
    });

    let release = model.clone();
    let reader = grant.clone();
    let channel = fleet.facts.channel.clone();
    let switched = fleet.look_at_release.clone();
    tokio::spawn(async move {
        let mut backoff = Backoff::new(RELEASE);
        loop {
            let unreachable =
                look_at_release(&release, &reader, &Github::default(), &channel).await;
            tokio::select! {
                () = tokio::time::sleep(backoff.next(unreachable)) => {}
                () = switched.notified() => {}
            }
        }
    });

    let pulls = fleet.pulls.clone();
    let reading = grant.clone();
    let (watchers, told) = (fleet.viewers.clone(), fleet.events.clone());
    let push = fleet.push.clone();
    tokio::spawn(async move {
        let mut teller = Teller::new(pulls_relay).pushing(push);
        let github = Github::default();
        loop {
            let token = reading.token().await;
            watch::poll(&pulls, &github, token, &mut teller, &watchers, &told).await;
            tokio::time::sleep(PULLS).await;
        }
    });

    // Also the rebuild at start: the watch keeps nothing across a restart.
    // Only the first pass GitHub answers is a baseline; a PR found later is new.
    let found = fleet.pulls.clone();
    let finding = grant.clone();
    tokio::spawn(async move {
        let github = Github::default();
        let mut rebuilt = false;
        let mut backoff = Backoff::new(ATTENTION);
        loop {
            let token = finding.token().await;
            let pass = watch::discover(&found, &github, token, !rebuilt).await;
            rebuilt |= pass.ends_the_baseline();
            tick_or_change(&finding, backoff.next(pass.unreachable)).await;
        }
    });

    let repos = model.clone();
    tokio::spawn(async move {
        let mut backoff = Backoff::new(ATTENTION);
        loop {
            let unreachable = look_at_repos(&repos, &grant).await;
            tick_or_change(&grant, backoff.next(unreachable)).await;
        }
    });
}

/// When each readiness sweep starts: `EVERY` after the last start, or when the
/// last sweep ends if it took longer (Y-832). A sleep after each sweep added
/// the slowest machine's time to every machine's age.
fn sweep_starts() -> Interval {
    let mut starts = tokio::time::interval(EVERY);
    starts.set_missed_tick_behavior(MissedTickBehavior::Delay);
    starts
}

async fn tick_or_change(grant: &Grant, wait: Duration) {
    tokio::select! {
        () = tokio::time::sleep(wait) => {}
        () = grant.changed() => {}
    }
}

/// How long a GitHub loop waits after a look (see [`RETRY`]).
struct Backoff {
    cap: Duration,
    current: Duration,
}

impl Backoff {
    fn new(cap: Duration) -> Self {
        Self {
            cap,
            current: RETRY,
        }
    }

    fn next(&mut self, unreachable: bool) -> Duration {
        if !unreachable {
            self.current = RETRY;
            return self.cap;
        }
        let wait = self.current;
        self.current = (wait * 2).min(self.cap);
        wait
    }
}

/// Only a GitHub that could not be asked is retried soon; a 4xx is an answer.
fn is_unreachable<T>(result: &Result<T, github::Error>) -> bool {
    matches!(result, Err(github::Error::Unreachable { .. }))
}

/// A verb's wake costs two looks: one now, and one [`SETTLE`] later.
async fn tick_or_verb(woken: &tokio::sync::Notify, settling: &mut bool) {
    if std::mem::take(settling) {
        tokio::time::sleep(SETTLE).await;
        return;
    }
    tokio::select! {
        () = tokio::time::sleep(EVERY) => {}
        () = woken.notified() => *settling = true,
    }
}

/// The one diff this sweep makes (ADR-0025): a machine the last look had
/// online and this one does not is remembered as `unreachable`. The first look
/// after a start has nothing to diff against, and a look that failed says
/// nothing, for the notifier's reason — an unknown fleet is not a changed one.
async fn look_at_machines<I: Inventory>(model: &Model, inventory: &I, events: &Events) {
    let reading = Arc::new(Reading::new(inventory.machines().await));
    let before = model.write().await.machines.replace(reading.clone());

    let was_online = |id: &str| {
        before
            .as_deref()
            .map(Reading::value)
            .and_then(|looked| looked.as_ref().ok())
            .is_some_and(|machines| machines.iter().any(|m| m.id == id && m.online))
    };
    if let Ok(machines) = reading.value() {
        for machine in machines.iter().filter(|m| !m.online && was_online(&m.id)) {
            events::remember(events, Event::unreachable(&machine.name)).await;
        }
    }
}

async fn look_at_workspaces(model: &Model) {
    let reading = Reading::new(workspace::list());
    model.write().await.workspaces = Some(Arc::new(reading));
}

/// Also adopts each Chat keeper no task of this daemon reads, so a turn that
/// outlived a restart is read again within one pass (ADR-0035 decision 9).
async fn look_at_sessions(model: &Model, chats: &crate::chat::Registry) {
    let reading = Reading::new(sessions::list().await);
    if let Ok(machines) = reading.value() {
        for machine in machines {
            for session in &machine.keepers {
                if !chats.holds(session)
                    && let Some(keeper) = yantra_core::keep::Keeper::parse(session)
                {
                    let (chats, machine) = (chats.clone(), machine.machine.clone());
                    tokio::spawn(async move {
                        crate::chat::adopt(&chats, &machine, keeper.workspace(), keeper.thread())
                            .await;
                    });
                }
            }
        }
    }
    model.write().await.sessions = Some(Arc::new(reading));
}

/// The dearest look of the five — twelve checks over ssh per machine — and the
/// reason it is a look rather than a handler: `doctor` costs a browser poll far
/// more than a session list does, and the rule about ssh on the request path is
/// this module's whole subject. The `term` is [`crate::write::term`]'s, because
/// nobody is sitting at this one either (I-36). An install runs it early (Y-386).
///
/// It also asks each online peer the dashboard counts as a machine (Y-579). The
/// peers come from the last machines reading, so this adds no `tailscale` call.
pub(crate) async fn look_at_readiness(model: &Model) {
    let peers = candidates(&*model.read().await);
    let ask = |name: String| async move { doctor::machine(&name, crate::write::term()).await };
    let swept = match doctor::fleet_names(&peers) {
        Ok(machines) => sweep(model, machines, ask).await,
        Err(err) => Err(err),
    };
    settle(&mut *model.write().await, Reading::new(swept));
}

/// Asks every machine at the same time and keeps each report when it is
/// ready, so a slow machine holds back no other machine's report (Y-832).
async fn sweep<A>(
    model: &Model,
    machines: Vec<String>,
    ask: impl Fn(String) -> A,
) -> Result<Vec<doctor::Report>, doctor::Error>
where
    A: Future<Output = doctor::Report> + Send + 'static,
{
    let asked: Vec<_> = machines
        .into_iter()
        .map(|name| {
            let (model, answer) = (model.clone(), ask(name.clone()));
            let kept = tokio::spawn(async move {
                let report = answer.await;
                model.write().await.keep(report.clone());
                report
            });
            (name, kept)
        })
        .collect();

    let mut reports = Vec::with_capacity(asked.len());
    for (machine, kept) in asked {
        reports.push(kept.await.map_err(|joined| doctor::Error::Interrupted {
            machine,
            reason: joined.to_string(),
        })?);
    }
    Ok(reports)
}

/// Y-830: a restart empties the kept checks, and New session hides a hub that
/// has none. So the hub is asked alone and first. Since Y-832 the sweep keeps
/// each report when it is ready, so this look gains little, and it stays. A
/// hub that has a check is left to the sweep.
///
/// The rule is [`counted`] and not `online`, because the web offers the hub by
/// that rule too.
pub(crate) async fn look_at_hub(model: &Model, listening_on: &[SocketAddr]) {
    let hub = {
        let snapshot = model.read().await;
        let tailnet = snapshot.machines.as_deref().map(Reading::value);
        tailnet
            .and_then(|looked| looked.as_ref().ok())
            .into_iter()
            .flatten()
            .find(|machine| crate::api::is_this_node(machine, listening_on))
            .filter(|hub| counted(hub) && !snapshot.checks.contains_key(&hub.name))
            .map(|hub| hub.name.clone())
    };
    let Some(hub) = hub else {
        return;
    };
    let report = doctor::machine(&hub, crate::write::term()).await;
    model.write().await.keep(report);
}

/// `runsSessions` in `web/src/lib/platform.ts`: the checks feed the dashboard's
/// counts, and a node it does not admit is never counted (D7 S2, Y-404).
fn counted(machine: &MachineInfo) -> bool {
    machine.ownership == Ownership::Yours && matches!(machine.os, Os::Linux | Os::MacOs)
}

fn candidates(snapshot: &Snapshot) -> Vec<String> {
    let tailnet = snapshot.machines.as_deref().map(Reading::value);
    tailnet
        .and_then(|looked| looked.as_ref().ok())
        .into_iter()
        .flatten()
        .filter(|machine| machine.online && counted(machine))
        .map(|machine| machine.name.clone())
        .collect()
}

/// A sweep's end lands here. [`sweep`] has kept each report already, and a
/// second keep would give each one the age of the slowest machine's answer
/// (Y-832). A failed sweep drops nothing. An `Ok` sweep drops only a name that
/// neither it nor the tailnet holds: `POST …/readiness` takes any name, so the
/// map would otherwise grow without limit. No tailnet reading means nothing is
/// known to be gone.
pub(crate) fn settle(snapshot: &mut Snapshot, reading: Readiness) {
    if let Ok(reports) = reading.value() {
        let tailnet = snapshot.machines.as_deref().map(Reading::value);
        if let Some(Ok(tailnet)) = tailnet {
            snapshot.checks.retain(|name, _| {
                reports.iter().any(|report| report.machine == *name)
                    || tailnet.iter().any(|machine| machine.name == *name)
            });
        }
    }
    snapshot.readiness = Some(Arc::new(reading));
}

/// Three round trips to GitHub, which is why it is here and not in a handler:
/// a browser polls whether or not anyone is looking. No grant is a failed
/// reading carrying why, never an empty inbox — nothing waiting and nothing
/// asked are the two answers this daemon must never fold together (R-23).
async fn look_at_attention<F: Forge>(model: &Model, forge: &F) -> bool {
    let attention = forge.attention().await;
    let unreachable = is_unreachable(&attention);
    land(
        &mut model.write().await.attention,
        attention,
        "the GitHub inbox",
    );
    unreachable
}

/// Y-745: the first failed read marks the good reading in `slot` and leaves it
/// there. The mark is set once, so the next failed read replaces the reading.
fn outlasts<T>(
    slot: &Option<Arc<Reading<T>>>,
    good: impl FnOnce(&T) -> bool,
    what: &str,
    failure: &str,
) -> bool {
    let kept = slot
        .as_deref()
        .is_some_and(|kept| good(kept.value()) && kept.outlive(failure));
    if kept {
        tracing::warn!("{what} keeps its last reading through one failed read: {failure}");
    }
    kept
}

/// Where a GitHub read lands. No grant and a refusal are answers and show at
/// once; any other failure is kept out once. True when the earlier reading stayed.
fn land<T>(
    slot: &mut Option<Arc<Reading<Result<T, github::Error>>>>,
    read: Result<T, github::Error>,
    what: &str,
) -> bool {
    if let Err(error) = &read
        && !matches!(error, github::Error::NoGrant | github::Error::Refused)
        && outlasts(slot, Result::is_ok, what, &crate::write::chain(error))
    {
        return true;
    }
    *slot = Some(Arc::new(Reading::new(read)));
    false
}

/// The one look that touches no machine in the fleet: whether the grant this
/// daemon holds is still accepted, which the readiness sweep beside it cannot
/// ask. Its own task because a local answer must not queue behind a
/// `ConnectTimeout` per asleep machine. A grant from the environment learns
/// its account here; one the daemon made already knows it.
async fn look_at_github(
    model: &Model,
    grant: &Grant,
    github: &Github,
    last: &mut Option<Verdict>,
) -> bool {
    let asked = match grant.token().await {
        None => None,
        Some(token) => Some(github.account(&token).await),
    };
    let unreachable = asked.as_ref().is_some_and(is_unreachable);
    if let Some(Ok(account)) = &asked {
        grant.learned(account.clone()).await;
    }
    let verdict = match &asked {
        Some(Ok(account)) => Some(Verdict::Accepted(account.login.clone())),
        Some(Err(github::Error::Refused)) => Some(Verdict::Refused),
        _ => None,
    };
    if let Some(verdict) = verdict.filter(|verdict| last.as_ref() != Some(verdict)) {
        match &verdict {
            Verdict::Accepted(login) => {
                tracing::info!("GitHub accepts the grant, signed in as {login}");
            }
            Verdict::Refused => {
                let login = grant.read().await.login;
                let login = login
                    .as_deref()
                    .unwrap_or("an account this daemon never learned");
                tracing::warn!("GitHub refused the grant for {login}");
            }
        }
        *last = Some(verdict);
    }
    let asked = asked.map(|asked| asked.map(|account| account.login));
    let check = doctor::github(asked.as_ref());
    let mut snapshot = model.write().await;
    // *Unknown* is only a GitHub that could not be asked. No grant and a 401 are *absent*.
    let kept = check.state == doctor::State::Unknown
        && outlasts(
            &snapshot.github,
            |last| last.state == doctor::State::Present,
            "the GitHub grant check",
            &check.detail,
        );
    if !kept {
        snapshot.github = Some(Arc::new(Reading::new(check)));
    }
    unreachable
}

/// GitHub's last answer about the grant. An unreachable GitHub is not one.
#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    Accepted(String),
    Refused,
}

/// Y-777: whether the proxy's admin API answers on this host while the daemon trusts a proxy
/// account. One loopback connect and no ssh, so it has its own task for the reason
/// [`look_at_github`] has. The journal has one warning each time the port turns open.
async fn look_at_proxy_admin(model: &Model, proxied: bool, address: SocketAddr, open: &mut bool) {
    let asked = if proxied {
        let connect = tokio::net::TcpStream::connect(address);
        Some(
            match tokio::time::timeout(PROXY_ADMIN_LIMIT, connect).await {
                Ok(answer) => answer.map(drop),
                Err(slow) => Err(slow.into()),
            },
        )
    } else {
        None
    };
    let check = doctor::proxy_admin(asked.as_ref());
    let was_open = std::mem::replace(open, check.state == doctor::State::Absent);
    if *open && !was_open {
        tracing::warn!("{}", check.detail);
    }
    model.write().await.proxy_admin = Some(Arc::new(Reading::new(check)));
}

/// Every repository the grant can see, for New session to search **in the
/// browser**: a typed box polls, and a read handler never awaits the network.
/// The organisations that own none of them are read with the same token, and
/// only when the list itself was read.
async fn look_at_repos(model: &Model, grant: &Grant) -> bool {
    let github = Github::default();
    let (repos, hidden) = match grant.token().await {
        None => (Err(github::Error::NoGrant), None),
        Some(token) => {
            let repos = github.repos(&token).await;
            let hidden = match &repos {
                Ok(repos) => Some(
                    github
                        .orgs(&token)
                        .await
                        .map(|orgs| github::hidden(&orgs, repos)),
                ),
                Err(_) => None,
            };
            (repos, hidden)
        }
    };
    let unreachable = is_unreachable(&repos) || hidden.as_ref().is_some_and(is_unreachable);
    settle_repos(&mut *model.write().await, repos, hidden);
    unreachable
}

/// A list that stays through a failed read stays with the organisations read
/// beside it. A list that failed has none.
fn settle_repos(
    snapshot: &mut Snapshot,
    repos: Result<Vec<github::Repo>, github::Error>,
    hidden: Option<Result<Vec<String>, github::Error>>,
) {
    if land(&mut snapshot.repos, repos, "the repository list") {
        return;
    }
    match hidden {
        Some(hidden) => {
            land(&mut snapshot.hidden, hidden, "the hidden organisations");
        }
        None => snapshot.hidden = None,
    }
}

/// The newest published release on the box's channel, with the grant when
/// there is one and anonymously when there is not (ADR-0027 §4, Y-662). A
/// channel file that names no channel is looked at as stable, and About shows
/// it as unknown.
async fn look_at_release(model: &Model, grant: &Grant, github: &Github, channel: &Path) -> bool {
    let channel = read_channel(channel).await.unwrap_or_default();
    let token = grant.token().await;
    let release = github.latest_release(channel, token.as_ref()).await;
    let unreachable = is_unreachable(&release);
    model.write().await.release = Some((channel, Arc::new(Reading::new(release))));
    unreachable
}

/// The channel file, read off the worker (I-13). `None` when it names no
/// channel or cannot be read, and the journal says which.
pub(crate) async fn read_channel(path: &Path) -> Option<update::Channel> {
    let path = path.to_owned();
    match tokio::task::spawn_blocking(move || update::channel(&path)).await {
        Ok(Ok(channel)) => Some(channel),
        Ok(Err(error)) => {
            tracing::warn!(
                "the update channel is unreadable: {}",
                crate::write::chain(&error)
            );
            None
        }
        Err(_) => None,
    }
}

/// The reading lands in the model before anything is sent, so a browser never
/// waits on a relay — and a look that *failed* tells nobody anything, because
/// an unknown fleet is not a changed one (I-47).
async fn look_at_agents(
    model: &Model,
    notifier: &mut Notifier,
    viewers: &Viewers,
    events: &Events,
) {
    let reading = Arc::new(Reading::new(status::fleet().await));
    model.write().await.agents = Some(reading.clone());
    if let Ok(fleet) = reading.value() {
        notifier
            .tell(fleet, &crate::notify::watched(viewers).await, events)
            .await;
    }
}

#[cfg(test)]
// `expect` in a test is a deliberate abort with a message; the workspace lint
// targets the daemon, where the same call would take it down.
#[allow(clippy::expect_used)]
mod tests {
    use super::*;
    use std::net::IpAddr;
    use yantra_core::attention::{self, Attention};
    use yantra_core::github::Token;
    use yantra_core::inventory::Fake;
    use yantra_core::sessions::MachineSessions;

    fn machine(name: &str) -> MachineInfo {
        MachineInfo {
            ownership: Ownership::Yours,
            id: format!("n-{name}"),
            name: name.to_string(),
            dns_name: format!("{name}.example.ts.net."),
            os: Os::Linux,
            online: true,
            control_lost: false,
            last_seen: None,
            expired: false,
            key_expires: None,
            addresses: Vec::new(),
        }
    }

    /// Y-639: a verb wakes the agent sweep, even one that lands while a look is
    /// running, and with no verb the sweep waits out `EVERY`.
    #[tokio::test(start_paused = true)]
    async fn a_verb_wakes_the_agent_sweep_before_every() {
        let woken = tokio::sync::Notify::new();
        let mut settling = false;
        let start = tokio::time::Instant::now();
        woken.notify_one();
        tick_or_verb(&woken, &mut settling).await;
        assert!(start.elapsed() < SETTLE);

        tick_or_verb(&woken, &mut settling).await;
        assert!(start.elapsed() >= SETTLE && start.elapsed() < EVERY);

        tick_or_verb(&woken, &mut settling).await;
        assert!(start.elapsed() >= SETTLE + EVERY);
    }

    /// Y-639: `up` returns before `claude` registers, so the look the verb
    /// wakes finds no agent. The sweep looks again before `EVERY`, and the
    /// agent reads as running then.
    #[tokio::test(start_paused = true)]
    async fn an_agent_that_registers_after_up_reads_as_running_before_every() {
        let woken = Arc::new(tokio::sync::Notify::new());
        let readings = Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut registry = vec![true, false, false];
        let (waking, seen) = (woken.clone(), readings.clone());
        let sweep = tokio::spawn(async move {
            let mut settling = false;
            loop {
                let registered = registry.pop().unwrap_or(true);
                seen.lock()
                    .expect("readings")
                    .push((tokio::time::Instant::now(), registered));
                tick_or_verb(&waking, &mut settling).await;
            }
        });

        tokio::time::sleep(Duration::from_secs(1)).await;
        let up = tokio::time::Instant::now();
        woken.notify_one();
        tokio::time::sleep(SETTLE + Duration::from_secs(1)).await;
        sweep.abort();

        let readings = readings.lock().expect("readings").clone();
        let after: Vec<_> = readings.iter().filter(|(at, _)| *at >= up).collect();
        assert_eq!(after.len(), 2, "{readings:?}");
        assert!(!after[0].1, "the first look after up finds no agent");
        assert!(after[1].1, "the second look finds it");
        assert!(after[1].0 - up < EVERY);
    }

    /// I-47's lesson in the read model: a browser that arrives before the first
    /// refresh must be told nobody has looked, not that the tailnet is empty.
    #[tokio::test]
    async fn nobody_has_looked_yet_is_not_the_same_answer_as_nothing_is_there() {
        let model = Model::default();
        assert!(model.read().await.machines.is_none());

        look_at_machines(&model, &Fake::default(), &Events::default()).await;

        let reading = model.read().await.machines.clone().expect("looked");
        let machines = reading.value().as_ref().expect("the tailnet answered");
        assert!(machines.is_empty());
    }

    /// ADR-0025's one new diff: a machine that was online and is not now is an
    /// event, once — and the first look after a start, which has no previous
    /// reading, says nothing about a machine that is offline from the start.
    #[tokio::test]
    async fn a_machine_that_stops_being_online_is_remembered_once() {
        let model = Model::default();
        let events = Events::default();
        let looking = |online: bool| Fake {
            machines: vec![MachineInfo {
                ownership: yantra_core::inventory::Ownership::Yours,
                online,
                ..machine("pi")
            }],
            ..Fake::default()
        };

        look_at_machines(&model, &looking(false), &events).await;
        assert!(events.read().await.is_empty(), "nothing to diff against");

        look_at_machines(&model, &looking(true), &events).await;
        look_at_machines(&model, &looking(false), &events).await;
        look_at_machines(&model, &looking(false), &events).await;

        let remembered = events::newest_first(&events).await;
        assert_eq!(remembered.len(), 1, "{remembered:?}");
        assert_eq!(remembered[0].kind, "unreachable");
        assert_eq!(remembered[0].machine.as_deref(), Some("pi"));
        assert_eq!(remembered[0].workspace, None);
    }

    #[tokio::test]
    async fn a_reading_is_stamped_when_it_is_taken_and_ages_from_there() {
        let model = Model::default();
        let inventory = Fake {
            machines: vec![machine("pi")],
            ..Fake::default()
        };
        look_at_machines(&model, &inventory, &Events::default()).await;

        let reading = model.read().await.machines.clone().expect("looked");
        let first = reading.age();
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(reading.age() >= first + Duration::from_millis(20));
    }

    /// A tailnet that cannot be asked is a fourth state, and folding it into
    /// "nobody has looked yet" would make a permanently broken daemon look like
    /// one that had just started.
    #[tokio::test]
    async fn a_look_that_failed_is_recorded_rather_than_left_looking_untaken() {
        struct Down;
        impl Inventory for Down {
            async fn machines(&self) -> Result<Vec<MachineInfo>, yantra_core::inventory::Error> {
                Err(yantra_core::inventory::Error::Command {
                    stderr: "failed to connect to local tailscaled".into(),
                })
            }
            async fn addresses(&self) -> Result<Vec<IpAddr>, yantra_core::inventory::Error> {
                unreachable!("the refresher only asks for machines")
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

        let model = Model::default();
        look_at_machines(&model, &Down, &Events::default()).await;

        let reading = model.read().await.machines.clone().expect("looked");
        let failure = reading.value().as_ref().expect_err("the look failed");
        assert!(failure.to_string().contains("tailscaled"));
    }

    /// Y-054's rule surviving the cache: the machine that timed out is in the
    /// answer a handler serves, carrying why.
    #[tokio::test]
    async fn a_machine_that_did_not_answer_is_reported_and_not_dropped() {
        let model = Model::default();
        model.write().await.sessions = Some(Arc::new(Reading::new(Ok(vec![
            MachineSessions {
                machine: "pi".into(),
                sessions: Ok(Vec::new()),
                keepers: Vec::new(),
            },
            MachineSessions {
                machine: "macbook".into(),
                sessions: Err(sessions::Error::Interrupted {
                    machine: "macbook".into(),
                    reason: "connection timed out".into(),
                }),
                keepers: Vec::new(),
            },
        ]))));

        let served = model.read().await.clone();
        let reading = served.sessions.expect("looked");
        let answers = reading.value().as_ref().expect("the fleet was asked");
        assert_eq!(
            answers
                .iter()
                .map(|a| a.machine.as_str())
                .collect::<Vec<_>>(),
            ["pi", "macbook"]
        );
        let unreachable = answers[1]
            .sessions
            .as_ref()
            .expect_err("macbook did not answer");
        assert!(unreachable.to_string().contains("connection timed out"));
    }

    fn report(name: &str, detail: &str) -> doctor::Report {
        doctor::Report {
            machine: name.to_string(),
            checks: vec![doctor::Check {
                check: "reachable",
                state: doctor::State::Present,
                detail: detail.to_string(),
                took_ms: None,
            }],
        }
    }

    fn detail(snapshot: &Snapshot, name: &str) -> String {
        snapshot.checks[name].value().checks[0].detail.clone()
    }

    fn on_the_tailnet(machines: Vec<MachineInfo>) -> Snapshot {
        Snapshot {
            machines: Some(Arc::new(Reading::new(Ok(machines)))),
            ..Snapshot::default()
        }
    }

    fn failed_sweep() -> Readiness {
        Reading::new(Err(doctor::Error::Interrupted {
            machine: "pi".into(),
            reason: "the task stopped".into(),
        }))
    }

    /// An unknown fleet is not a changed one, and the sweep beside it still
    /// reads as failed for a client that asks.
    #[test]
    fn a_failed_sweep_keeps_every_result_and_is_still_recorded() {
        let mut snapshot = on_the_tailnet(vec![machine("pi")]);
        snapshot.keep(report("pi", "old"));

        settle(&mut snapshot, failed_sweep());

        assert_eq!(detail(&snapshot, "pi"), "old");
        let last = snapshot.readiness.expect("the sweep was recorded");
        assert!(last.value().is_err());
    }

    #[tokio::test]
    async fn a_sweep_that_answered_replaces_the_report_the_machine_had() {
        let model = Model::new(RwLock::new(on_the_tailnet(vec![machine("pi")])));
        for said in ["old", "new"] {
            let swept = sweep(&model, vec!["pi".to_owned()], |name| async move {
                report(&name, said)
            })
            .await;
            settle(&mut *model.write().await, Reading::new(swept));
        }
        assert_eq!(detail(&*model.read().await, "pi"), "new");
    }

    /// Answers as a healthy machine does, except the mic probe, which never
    /// answers.
    struct HungMic;

    impl yantra_core::ssh::Exec for HungMic {
        async fn exec(
            &self,
            command: &str,
        ) -> Result<yantra_core::ssh::Output, yantra_core::ssh::Error> {
            if command.contains("pactl") {
                std::future::pending::<()>().await;
            }
            Ok(yantra_core::ssh::Output {
                status: 0,
                stdout: b"/usr/bin/found\n".to_vec(),
                stderr: Vec::new(),
            })
        }
    }

    /// Y-832's done condition: a machine with a hung probe holds back no other
    /// report, its own report ends at the probe limit, and the sweep's end
    /// does not make the first reports look new.
    #[tokio::test(start_paused = true)]
    async fn a_hung_machine_holds_back_no_other_report() {
        let names = ["hung", "mac", "pi"];
        let model = Model::new(RwLock::new(on_the_tailnet(
            names.into_iter().map(machine).collect(),
        )));
        let started = tokio::time::Instant::now();
        let sweeping = model.clone();
        let swept = tokio::spawn(async move {
            let ask = |name: String| async move {
                if name == "hung" {
                    let checks = doctor::of(&HungMic, "alacritty").await;
                    return doctor::Report {
                        machine: name,
                        checks,
                    };
                }
                report(&name, "answered")
            };
            let swept = sweep(&sweeping, names.map(str::to_owned).to_vec(), ask).await;
            settle(&mut *sweeping.write().await, Reading::new(swept));
        });

        tokio::time::sleep(Duration::from_secs(1)).await;
        let first = {
            let snapshot = model.read().await;
            assert!(snapshot.checks.contains_key("pi"));
            assert!(!snapshot.checks.contains_key("hung"));
            assert!(snapshot.readiness.is_none(), "the sweep has not ended");
            snapshot.checks["mac"].clone()
        };

        swept.await.expect("the sweep ends");
        assert!(started.elapsed() < EVERY, "{:?}", started.elapsed());
        let snapshot = model.read().await;
        let mic = snapshot.checks["hung"]
            .value()
            .checks
            .iter()
            .find(|check| check.check == "mic")
            .expect("a mic check");
        assert_eq!(mic.state, doctor::State::Unknown, "{}", mic.detail);
        let recorded = snapshot.readiness.as_ref().expect("the sweep was recorded");
        assert_eq!(recorded.value().as_ref().expect("it answered").len(), 3);
        assert!(
            Arc::ptr_eq(&first, &snapshot.checks["mac"]),
            "the end of the sweep kept mac again, so its age started again"
        );
    }

    /// Y-832: a sweep starts `EVERY` after the last start. A sweep that took
    /// longer is followed at once, and the next start is `EVERY` after that.
    #[tokio::test(start_paused = true)]
    async fn a_slow_sweep_does_not_add_its_time_to_the_period() {
        let mut sweeps = sweep_starts();
        let began = tokio::time::Instant::now();
        let mut starts = Vec::new();
        for took in [5, 40, 5] {
            sweeps.tick().await;
            starts.push(began.elapsed().as_secs());
            tokio::time::sleep(Duration::from_secs(took)).await;
        }
        sweeps.tick().await;
        starts.push(began.elapsed().as_secs());
        assert_eq!(starts, [0, 30, 70, 100]);
    }

    /// `POST …/readiness` takes any name, so this is what bounds the map.
    #[test]
    fn a_name_gone_from_the_tailnet_and_the_sweep_is_dropped() {
        let mut snapshot = on_the_tailnet(vec![machine("pi")]);
        snapshot.keep(report("typo", "eleven unknowns"));
        snapshot.keep(report("pi", "new"));

        settle(&mut snapshot, Reading::new(Ok(vec![report("pi", "new")])));

        assert!(!snapshot.checks.contains_key("typo"));
        assert!(snapshot.checks.contains_key("pi"));
    }

    #[test]
    fn an_offline_machine_the_sweep_skipped_keeps_its_result() {
        let mut snapshot = on_the_tailnet(vec![MachineInfo {
            online: false,
            ..machine("pi")
        }]);
        snapshot.keep(report("pi", "from before it slept"));

        assert!(candidates(&snapshot).is_empty(), "offline is not asked");
        settle(&mut snapshot, Reading::new(Ok(Vec::new())));

        assert_eq!(detail(&snapshot, "pi"), "from before it slept");
    }

    /// With no tailnet reading nothing says a name is gone, so nothing goes.
    #[test]
    fn a_tailnet_that_could_not_be_read_drops_nothing() {
        let mut snapshot = Snapshot {
            machines: Some(Arc::new(Reading::new(Err(
                yantra_core::inventory::Error::Command {
                    stderr: "failed to connect to local tailscaled".into(),
                },
            )))),
            ..Snapshot::default()
        };
        snapshot.keep(report("pi", "kept"));

        assert!(candidates(&snapshot).is_empty());
        settle(&mut snapshot, Reading::new(Ok(Vec::new())));

        assert_eq!(detail(&snapshot, "pi"), "kept");
    }

    const BOUND: &str = "100.64.0.1:7717";

    /// `.invalid` does not resolve, so ssh fails fast and the report is honest
    /// unknowns.
    fn hub() -> MachineInfo {
        MachineInfo {
            addresses: vec!["100.64.0.1".parse().expect("an address")],
            ..machine("yantra-box.invalid")
        }
    }

    async fn look_at_hub_of(snapshot: Snapshot, bound: &str) -> Fleet {
        let fleet = Fleet {
            model: Arc::new(RwLock::new(snapshot)),
            ..Fleet::default()
        };
        look_at_hub(&fleet.model, &[bound.parse().expect("an address")]).await;
        fleet
    }

    /// Y-830: after a start the hub has a report before anybody presses Check.
    #[tokio::test]
    async fn the_hub_is_checked_with_no_sweep_and_no_post() {
        let fleet = look_at_hub_of(on_the_tailnet(vec![machine("pi"), hub()]), BOUND).await;

        let body = crate::api::tests::get_json(fleet, "/readiness").await;
        assert_eq!(body["looked"], "ok", "{body}");
        let named: Vec<_> = body["data"]
            .as_array()
            .expect("a list")
            .iter()
            .map(|report| report["machine"].clone())
            .collect();
        assert_eq!(named, ["yantra-box.invalid"], "{body}");
    }

    /// The hub does not have to be online on the tailnet list: the web offers
    /// it by `runsSessions` alone.
    #[tokio::test]
    async fn a_hub_the_tailnet_calls_offline_is_still_checked() {
        let offline = MachineInfo {
            online: false,
            ..hub()
        };
        let fleet = look_at_hub_of(on_the_tailnet(vec![offline]), BOUND).await;
        assert!(
            fleet
                .model
                .read()
                .await
                .checks
                .contains_key("yantra-box.invalid")
        );
    }

    #[tokio::test]
    async fn a_daemon_bound_to_no_nodes_address_asks_nothing() {
        let fleet = look_at_hub_of(on_the_tailnet(vec![hub()]), "127.0.0.1:7717").await;

        assert!(fleet.model.read().await.checks.is_empty());
        let body = crate::api::tests::get_json(fleet, "/readiness").await;
        assert_eq!(body, serde_json::json!({"looked": "never"}));
    }

    #[tokio::test]
    async fn no_machines_reading_asks_nothing() {
        let fleet = look_at_hub_of(Snapshot::default(), BOUND).await;
        assert!(fleet.model.read().await.checks.is_empty());
    }

    #[tokio::test]
    async fn a_hub_the_dashboard_does_not_count_is_not_asked() {
        for uncounted in [
            MachineInfo {
                os: Os::Windows,
                ..hub()
            },
            MachineInfo {
                ownership: Ownership::Tagged,
                ..hub()
            },
        ] {
            let fleet = look_at_hub_of(on_the_tailnet(vec![uncounted]), BOUND).await;
            assert!(fleet.model.read().await.checks.is_empty());
        }
    }

    #[tokio::test]
    async fn a_hub_that_has_a_check_is_left_to_the_sweep() {
        let mut snapshot = on_the_tailnet(vec![hub()]);
        snapshot.keep(report("yantra-box.invalid", "kept"));

        let fleet = look_at_hub_of(snapshot, BOUND).await;

        assert_eq!(
            detail(&*fleet.model.read().await, "yantra-box.invalid"),
            "kept"
        );
    }

    #[test]
    fn the_sweep_asks_the_tailnet_computers_and_no_phone() {
        let snapshot = on_the_tailnet(vec![
            machine("g14"),
            MachineInfo {
                os: Os::Ios,
                ..machine("iphone")
            },
        ]);
        assert_eq!(candidates(&snapshot), ["g14"]);
    }

    /// D7 S2: a node `runsSessions` does not admit gets no check and no count,
    /// and `GET /api/readiness` is what the Settings count divides by.
    #[test]
    fn the_sweep_asks_only_the_machines_the_dashboard_counts() {
        let snapshot = on_the_tailnet(vec![
            machine("g14"),
            MachineInfo {
                os: Os::MacOs,
                ..machine("mac")
            },
            MachineInfo {
                os: Os::Windows,
                ..machine("pc")
            },
            MachineInfo {
                os: Os::Other("freebsd".into()),
                ..machine("bsd")
            },
            MachineInfo {
                ownership: Ownership::Shared,
                ..machine("friend")
            },
            MachineInfo {
                ownership: Ownership::Tagged,
                ..machine("server")
            },
        ]);
        assert_eq!(candidates(&snapshot), ["g14", "mac"]);
    }

    /// The same shape as the port: settable nowhere, and low enough that every
    /// ssh master is still warm when the next look starts (`ControlPersist=300`).
    #[test]
    fn the_interval_is_a_constant_not_configuration() {
        assert_eq!(EVERY, Duration::from_secs(30));
        assert!(EVERY < Duration::from_secs(300));
    }

    /// GitHub's own floor, measured rather than chosen: `/notifications`
    /// answers `X-Poll-Interval: 60`, so the fleet's interval is one this
    /// daemon is asked not to use against that server.
    #[test]
    fn the_feed_is_polled_slower_than_the_fleet_because_the_quota_is_not_ours() {
        assert!(ATTENTION >= Duration::from_secs(60));
        assert!(ATTENTION > EVERY);
    }

    /// [`attention::Error`] carries a `serde_json::Error` and is not `Clone`,
    /// so the absent half is a `None` the fake turns into one.
    struct Inbox(Option<Attention>);

    impl Forge for Inbox {
        async fn attention(&self) -> Result<Attention, attention::Error> {
            self.0.clone().ok_or(attention::Error::NoGrant)
        }
    }

    #[tokio::test]
    async fn the_feed_is_a_reading_of_its_own_that_ages_from_when_it_was_taken() {
        let model = Model::default();
        assert!(model.read().await.attention.is_none());

        look_at_attention(
            &model,
            &Inbox(Some(Attention {
                notifications: 27,
                ..Attention::default()
            })),
        )
        .await;

        let reading = model.read().await.attention.clone().expect("looked");
        let first = reading.age();
        assert_eq!(
            reading.value().as_ref().expect("gh answered").notifications,
            27
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(reading.age() >= first + Duration::from_millis(20));
    }

    /// A daemon nobody has signed in is the commonest state this class has —
    /// and an empty inbox is what it must never look like, because nothing
    /// waiting is an answer a person acts on.
    #[tokio::test]
    async fn no_grant_is_a_failed_reading_and_not_an_empty_inbox() {
        let model = Model::default();
        look_at_attention(&model, &Inbox(None)).await;

        let reading = model.read().await.attention.clone().expect("looked");
        let failure = reading.value().as_ref().expect_err("the look failed");
        assert!(failure.to_string().contains("no GitHub grant"), "{failure}");
    }

    /// The same rule for the repository list: no grant is a failed look that
    /// names the remedy, and nothing is asked of GitHub to learn it.
    #[tokio::test]
    async fn repos_without_a_grant_are_a_failed_reading_that_names_the_login() {
        let model = Model::default();
        look_at_repos(&model, &Grant::default()).await;

        let reading = model.read().await.repos.clone().expect("looked");
        let failure = reading.value().as_ref().expect_err("the look failed");
        assert!(
            failure.to_string().contains("yantra github login"),
            "{failure}"
        );
        assert!(model.read().await.hidden.is_none());
    }

    /// No grant is *absent* on the check, earned without a network call.
    #[tokio::test]
    async fn the_grant_check_without_a_grant_is_absent_and_asks_nothing() {
        let (capture, _logging) = logged();
        let model = Model::default();
        let mut last = None;
        look_at_github(&model, &Grant::default(), &Github::default(), &mut last).await;

        let reading = model.read().await.github.clone().expect("looked");
        assert_eq!(reading.value().state, doctor::State::Absent);
        assert!(reading.value().detail.contains("yantra github login"));
        assert_eq!(last, None);
        assert!(capture.0.lock().expect("the log").is_empty());
    }

    /// Y-777, the row's readiness test: an admin port that answers while a proxy account is
    /// trusted is *absent* on `GET /readiness/proxy`, and the journal says so once.
    #[tokio::test]
    async fn an_open_admin_port_fails_the_proxy_check_only_when_a_proxy_is_trusted() {
        let (capture, _logging) = logged();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a loopback port");
        let address = listener.local_addr().expect("its address");
        let fleet = Fleet::default();
        let served = || crate::api::tests::get_json(fleet.clone(), "/readiness/proxy");
        let mut open = false;

        for _ in 0..2 {
            look_at_proxy_admin(&fleet.model, true, address, &mut open).await;
        }
        let body = served().await;
        assert_eq!(body["data"]["check"], "proxy-admin", "{body}");
        assert_eq!(body["data"]["state"], "absent", "{body}");
        assert!(body["age_seconds"].as_u64().is_some(), "{body}");
        let log = String::from_utf8_lossy(&capture.0.lock().expect("the log")).into_owned();
        assert_eq!(log.matches("admin off").count(), 1, "{log}");

        look_at_proxy_admin(&fleet.model, false, address, &mut open).await;
        assert_eq!(served().await["data"]["state"], "present");

        drop(listener);
        look_at_proxy_admin(&fleet.model, true, address, &mut open).await;
        assert_eq!(served().await["data"]["state"], "present");
    }

    fn logged() -> (
        crate::terminal::tests::Capture,
        tracing::subscriber::DefaultGuard,
    ) {
        let capture = crate::terminal::tests::Capture::default();
        let writer = capture.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_max_level(tracing::Level::TRACE)
            .with_writer(move || writer.clone())
            .finish();
        (capture, tracing::subscriber::set_default(subscriber))
    }

    const ACCEPTED: &str = "200 OK\r\nContent-Length: 19\r\n\r\n{\"login\":\"octocat\"}";
    const REFUSED: &str = "401 Unauthorized\r\nContent-Length: 0\r\n\r\n";

    /// A GitHub on loopback that gives one answer per connection. Joined, it
    /// has closed its port, so the next read finds GitHub unreachable.
    fn github_answering(answers: Vec<&'static str>) -> (String, std::thread::JoinHandle<()>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a loopback port");
        let api = format!("http://{}", listener.local_addr().expect("its address"));
        let served = std::thread::spawn(move || {
            for answer in answers {
                let (mut stream, _) = listener.accept().expect("the look connects");
                let mut request = Vec::new();
                let mut byte = [0u8; 1];
                while !request.ends_with(b"\r\n\r\n") && stream.read(&mut byte).unwrap_or(0) == 1 {
                    request.push(byte[0]);
                }
                stream
                    .write_all(format!("HTTP/1.1 {answer}").as_bytes())
                    .expect("the fake answers");
            }
        });
        (api, served)
    }

    /// Y-648: the journal says when GitHub starts or stops accepting the
    /// grant, once per change, with the login and never the token.
    #[tokio::test]
    async fn the_grant_look_logs_each_change_once_and_never_the_token() {
        let (api, served) = github_answering(vec![ACCEPTED, REFUSED, REFUSED, ACCEPTED]);

        let (capture, _logging) = logged();
        let model = Model::default();
        let grant = Grant::holding(Some(Token::new("ghp_secret-value".to_owned())));
        let github = Github::at(&api, &api);
        let mut last = None;
        let mut lines = Vec::new();
        for _ in 0..4 {
            look_at_github(&model, &grant, &github, &mut last).await;
            lines.push(
                String::from_utf8_lossy(&capture.0.lock().expect("the log"))
                    .lines()
                    .count(),
            );
        }
        served.join().expect("the fake served every look");

        let log = String::from_utf8_lossy(&capture.0.lock().expect("the log")).into_owned();
        let accepted = "accepts the grant, signed in as octocat";
        let refused = "refused the grant for octocat";
        assert_eq!(lines, [1, 2, 2, 3], "{log}");
        let first = log.find(accepted).expect(&log);
        let gone = log.find(refused).expect(&log);
        let back = log.rfind(accepted).expect(&log);
        assert!(first < gone && gone < back, "{log}");
        assert!(!log.contains("ghp_secret-value"), "{log}");
    }

    /// ADR-0027 §2: a GitHub that could not be asked is a failed reading,
    /// which About draws as a failure and never as *current*.
    #[tokio::test]
    async fn a_release_read_that_failed_is_stored_as_failed() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a loopback port");
        let gone = format!("http://{}", listener.local_addr().expect("its address"));
        drop(listener);

        let model = Model::default();
        look_at_release(
            &model,
            &Grant::default(),
            &Github::at(&gone, &gone),
            Path::new("/nonexistent"),
        )
        .await;

        let (_, reading) = model.read().await.release.clone().expect("looked");
        let failure = reading.value().as_ref().expect_err("the look failed");
        assert!(
            matches!(failure, github::Error::Unreachable { .. }),
            "{failure}"
        );
    }

    /// Y-731: an unreachable GitHub is asked again soon, and later each
    /// time it answers, up to the class's own interval.
    #[test]
    fn an_unreachable_read_backs_off_from_five_seconds_to_the_interval() {
        let mut backoff = Backoff::new(ATTENTION);
        let waits: Vec<u64> = (0..8).map(|_| backoff.next(true).as_secs()).collect();
        assert_eq!(waits, [5, 10, 20, 40, 80, 160, 300, 300]);
    }

    #[test]
    fn any_answer_waits_the_full_interval_and_resets_the_backoff() {
        let mut backoff = Backoff::new(RELEASE);
        backoff.next(true);
        backoff.next(true);
        assert_eq!(backoff.next(false), RELEASE);
        assert_eq!(backoff.next(true), Duration::from_secs(5));
    }

    /// Answers in order, then fails the test if asked again.
    struct Answers(
        std::sync::Mutex<std::collections::VecDeque<Result<Attention, attention::Error>>>,
    );

    impl Answers {
        fn new(answers: impl IntoIterator<Item = Result<Attention, attention::Error>>) -> Self {
            Self(std::sync::Mutex::new(answers.into_iter().collect()))
        }
    }

    impl Forge for Answers {
        async fn attention(&self) -> Result<Attention, attention::Error> {
            self.0
                .lock()
                .expect("the answers")
                .pop_front()
                .expect("asked no more than it was given")
        }
    }

    /// The loop's own steps, without its `loop`: look, then wait.
    async fn look_and_wait<F: Forge>(model: &Model, forge: &F, backoff: &mut Backoff) {
        let unreachable = look_at_attention(model, forge).await;
        tick_or_change(&Grant::default(), backoff.next(unreachable)).await;
    }

    /// Y-731's done condition: the read at boot runs before DNS answers, and
    /// the next one lands seconds later rather than five minutes later.
    #[tokio::test(start_paused = true)]
    async fn a_read_at_boot_that_found_no_network_is_read_again_within_seconds() {
        let model = Model::default();
        let forge = Answers::new([
            Err(attention::Error::Unreachable {
                reason: "failed to lookup address information".into(),
            }),
            Ok(Attention::default()),
        ]);
        let mut backoff = Backoff::new(ATTENTION);
        let start = tokio::time::Instant::now();

        look_and_wait(&model, &forge, &mut backoff).await;
        let failed = model.read().await.attention.clone().expect("looked");
        assert!(failed.value().is_err());

        look_at_attention(&model, &forge).await;
        let read = model.read().await.attention.clone().expect("looked");
        assert!(read.value().is_ok());
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "{:?}",
            start.elapsed()
        );
    }

    /// A refused grant is an answer: asking faster spends the owner's quota
    /// and changes nothing.
    #[tokio::test(start_paused = true)]
    async fn a_refused_grant_waits_the_full_interval() {
        let model = Model::default();
        let forge = Answers::new([Err(attention::Error::Refused)]);
        let mut backoff = Backoff::new(ATTENTION);
        let start = tokio::time::Instant::now();

        look_and_wait(&model, &forge, &mut backoff).await;
        assert!(start.elapsed() >= ATTENTION, "{:?}", start.elapsed());
    }

    const LOOKUP: &str = "failed to lookup address information";
    const KEPT: &str = "keeps its last reading through one failed read";

    fn unreachable() -> github::Error {
        github::Error::Unreachable {
            reason: LOOKUP.into(),
        }
    }

    fn inbox(notifications: u32) -> Result<Attention, attention::Error> {
        Ok(Attention {
            notifications,
            ..Attention::default()
        })
    }

    fn journal(capture: &crate::terminal::tests::Capture) -> String {
        String::from_utf8_lossy(&capture.0.lock().expect("the log")).into_owned()
    }

    /// Y-745's first case: one failed read leaves the last good inbox on
    /// `/attention`, with the failure beside it and the good read's age.
    #[tokio::test]
    async fn one_failed_read_keeps_the_last_inbox_and_says_why_it_is_old() {
        let (capture, _logging) = logged();
        let fleet = Fleet::default();
        let forge = Answers::new([inbox(27), Err(unreachable())]);
        look_at_attention(&fleet.model, &forge).await;
        let good = fleet.model.read().await.attention.clone().expect("looked");

        let soon = look_at_attention(&fleet.model, &forge).await;

        assert!(soon, "Y-731 still reads again after five seconds");
        let kept = fleet.model.read().await.attention.clone().expect("looked");
        assert!(Arc::ptr_eq(&good, &kept), "the age is the good read's");
        let body = crate::api::tests::get_json(fleet.clone(), "/attention").await;
        assert_eq!(body["looked"], "ok", "{body}");
        assert_eq!(body["data"]["notifications"], 27, "{body}");
        assert_eq!(
            body["retrying"],
            format!("GitHub could not be reached: {LOOKUP}"),
            "{body}"
        );
        let log = journal(&capture);
        assert_eq!(log.matches(KEPT).count(), 1, "{log}");
        assert!(log.contains(LOOKUP), "{log}");
    }

    /// The second case: the reading is kept once, so reads that keep failing
    /// show the failure.
    #[tokio::test]
    async fn a_second_failed_read_in_a_row_shows_the_failure() {
        let (capture, _logging) = logged();
        let fleet = Fleet::default();
        let forge = Answers::new([inbox(27), Err(unreachable()), Err(unreachable())]);
        for _ in 0..3 {
            look_at_attention(&fleet.model, &forge).await;
        }

        let body = crate::api::tests::get_json(fleet.clone(), "/attention").await;
        assert_eq!(body["looked"], "failed", "{body}");
        assert!(body.get("data").is_none(), "{body}");
        assert!(
            body["error"].as_str().is_some_and(|e| e.contains(LOOKUP)),
            "{body}"
        );
        let log = journal(&capture);
        assert_eq!(log.matches(KEPT).count(), 1, "{log}");
    }

    /// The third case: a grant that is gone or refused is an answer, and an
    /// earlier account's inbox must not stay on screen behind it.
    #[tokio::test]
    async fn a_grant_that_is_gone_or_refused_shows_at_once() {
        for (gone, said) in [
            (github::Error::NoGrant, "yantra github login"),
            (github::Error::Refused, "refused the grant"),
        ] {
            let fleet = Fleet::default();
            let forge = Answers::new([inbox(27), Err(gone)]);
            for _ in 0..2 {
                look_at_attention(&fleet.model, &forge).await;
            }

            let body = crate::api::tests::get_json(fleet.clone(), "/attention").await;
            assert_eq!(body["looked"], "failed", "{body}");
            assert!(
                body["error"].as_str().is_some_and(|e| e.contains(said)),
                "{body}"
            );
        }
    }

    /// The mark belongs to the reading, so a good read ends it, and that
    /// reading can be kept in its turn.
    #[tokio::test]
    async fn a_good_read_after_a_kept_one_carries_no_mark() {
        let fleet = Fleet::default();
        let forge = Answers::new([
            inbox(27),
            Err(unreachable()),
            inbox(3),
            Err(github::Error::Status {
                status: 502,
                what: "the inbox",
            }),
        ]);
        for _ in 0..3 {
            look_at_attention(&fleet.model, &forge).await;
        }
        let body = crate::api::tests::get_json(fleet.clone(), "/attention").await;
        assert_eq!(body["looked"], "ok", "{body}");
        assert_eq!(body["data"]["notifications"], 3, "{body}");
        assert!(body.get("retrying").is_none(), "{body}");

        look_at_attention(&fleet.model, &forge).await;
        let body = crate::api::tests::get_json(fleet.clone(), "/attention").await;
        assert_eq!(body["data"]["notifications"], 3, "{body}");
        assert_eq!(
            body["retrying"], "GitHub answered 502 to the inbox",
            "{body}"
        );
    }

    /// The grant check has no `failed`: accepted stays *present* through one
    /// read that could not ask, and is *unknown* after the second.
    #[tokio::test]
    async fn the_grant_check_stays_present_through_one_read_that_could_not_ask() {
        let (api, served) = github_answering(vec![ACCEPTED]);
        let (capture, _logging) = logged();
        let fleet = Fleet::default();
        let grant = Grant::holding(Some(Token::new("ghp_secret-value".to_owned())));
        let github = Github::at(&api, &api);
        let mut last = None;
        let check = || crate::api::tests::get_json(fleet.clone(), "/readiness/github");

        look_at_github(&fleet.model, &grant, &github, &mut last).await;
        served.join().expect("the fake served the first look");
        let fresh = check().await;
        assert_eq!(fresh["data"]["state"], "present", "{fresh}");
        assert!(fresh.get("retrying").is_none(), "{fresh}");

        let soon = look_at_github(&fleet.model, &grant, &github, &mut last).await;
        assert!(soon, "Y-731 still reads again after five seconds");
        let kept = check().await;
        assert_eq!(kept["data"]["state"], "present", "{kept}");
        assert!(
            kept["data"]["detail"]
                .as_str()
                .is_some_and(|d| d.contains("signed in as octocat")),
            "{kept}"
        );
        assert!(
            kept["retrying"]
                .as_str()
                .is_some_and(|why| why.contains("could not be asked")),
            "{kept}"
        );

        look_at_github(&fleet.model, &grant, &github, &mut last).await;
        let failing = check().await;
        assert_eq!(failing["data"]["state"], "unknown", "{failing}");
        assert!(failing.get("retrying").is_none(), "{failing}");

        let log = journal(&capture);
        assert_eq!(log.matches(KEPT).count(), 1, "{log}");
        assert!(!log.contains("ghp_secret-value"), "{log}");
    }

    /// A 401 is GitHub's answer about the grant, so it is *absent* at once.
    #[tokio::test]
    async fn the_grant_check_is_absent_at_once_when_github_refuses_the_grant() {
        let (api, served) = github_answering(vec![ACCEPTED, REFUSED]);
        let fleet = Fleet::default();
        let grant = Grant::holding(Some(Token::new("ghp_secret-value".to_owned())));
        let github = Github::at(&api, &api);
        let mut last = None;
        for _ in 0..2 {
            look_at_github(&fleet.model, &grant, &github, &mut last).await;
        }
        served.join().expect("the fake served both looks");

        let body = crate::api::tests::get_json(fleet.clone(), "/readiness/github").await;
        assert_eq!(body["data"]["state"], "absent", "{body}");
        assert!(body.get("retrying").is_none(), "{body}");
    }

    fn listed() -> Snapshot {
        let mut snapshot = Snapshot::default();
        settle_repos(
            &mut snapshot,
            Ok(Vec::new()),
            Some(Ok(vec!["Org".to_owned()])),
        );
        snapshot
    }

    fn marks(snapshot: &Snapshot) -> (Option<&str>, Option<&str>) {
        (
            snapshot.repos.as_deref().and_then(Reading::outlived),
            snapshot.hidden.as_deref().and_then(Reading::outlived),
        )
    }

    /// The repository list follows the inbox's rule, and the organisations
    /// read beside a kept list stay with it.
    #[test]
    fn a_repository_list_is_kept_once_with_its_organisations() {
        let mut snapshot = listed();

        settle_repos(&mut snapshot, Err(unreachable()), None);
        let repos = snapshot.repos.as_deref().expect("looked");
        assert!(repos.value().is_ok());
        assert!(repos.outlived().is_some_and(|why| why.contains(LOOKUP)));
        let hidden = snapshot.hidden.as_deref().expect("kept beside the list");
        assert_eq!(hidden.value().as_ref().ok(), Some(&vec!["Org".to_owned()]));
        assert_eq!(hidden.outlived(), None);

        settle_repos(&mut snapshot, Err(unreachable()), None);
        let repos = snapshot.repos.as_deref().expect("looked");
        assert!(matches!(
            repos.value(),
            Err(github::Error::Unreachable { .. })
        ));
        assert!(snapshot.hidden.is_none());

        settle_repos(&mut snapshot, Ok(Vec::new()), Some(Ok(Vec::new())));
        assert_eq!(marks(&snapshot), (None, None));
    }

    #[test]
    fn a_repository_list_fails_at_once_when_the_grant_is_gone_or_refused() {
        for gone in [github::Error::NoGrant, github::Error::Refused] {
            let mut snapshot = listed();
            settle_repos(&mut snapshot, Err(gone), None);

            let repos = snapshot.repos.as_deref().expect("looked");
            assert!(repos.value().is_err());
            assert!(snapshot.hidden.is_none());
        }
    }

    /// The organisations are a read of their own under a list that answered.
    #[test]
    fn the_hidden_organisations_are_kept_once_under_a_list_that_answered() {
        let mut snapshot = listed();

        settle_repos(&mut snapshot, Ok(Vec::new()), Some(Err(unreachable())));
        let hidden = snapshot.hidden.as_deref().expect("looked");
        assert_eq!(hidden.value().as_ref().ok(), Some(&vec!["Org".to_owned()]));
        assert!(marks(&snapshot).0.is_none(), "the list itself is fresh");
        assert!(marks(&snapshot).1.is_some_and(|why| why.contains(LOOKUP)));

        settle_repos(&mut snapshot, Ok(Vec::new()), Some(Err(unreachable())));
        let hidden = snapshot.hidden.as_deref().expect("looked");
        assert!(hidden.value().is_err());

        let mut snapshot = listed();
        settle_repos(
            &mut snapshot,
            Ok(Vec::new()),
            Some(Err(github::Error::Refused)),
        );
        let hidden = snapshot.hidden.as_deref().expect("looked");
        assert!(matches!(hidden.value(), Err(github::Error::Refused)));
    }

    #[test]
    fn the_release_is_read_hourly_and_no_faster_than_the_feed() {
        assert_eq!(RELEASE, Duration::from_secs(3600));
        assert!(RELEASE > ATTENTION);
    }
}
