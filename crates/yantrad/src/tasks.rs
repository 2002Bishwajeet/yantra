//! `/api/tasks`: the work the main agent delegates (ADR-0033 decisions 4, 5).
//! `yantra mcp` is the client.
//!
//! **The tasks live in this daemon's memory**, so a restart forgets them and
//! leaves their worktrees on the machines (decision 7).
//!
//! **A Claude task is a Chat thread** (Y-849). Claude stays on the ADR-0026
//! bridge (decision 1), so its task is a thread in the workspace on the
//! repository: the Chat's worktree, keeper, checkpoints and permission
//! requests, which the owner answers in Chat. Only the owner starts one. The
//! task keeps what it last saw of the thread, so it outlives the keeper.
//!
//! **No `GET` here awaits ssh** ([ADR-0019]), because the main agent polls
//! them. A task takes its diff summary itself when its turn ends, and again on
//! `stop`. The wait awaits that in memory, and ends when the daemon begins to
//! shut down. Starting, stopping and removing await ssh, because each is a
//! write that a caller sends once. A steer only queues the prompt in memory,
//! except that a Claude task with no keeper left starts one.
//!
//! [ADR-0019]: ../../../docs/adr/0019-a-probe-that-asks-a-machine-is-a-post.md

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use axum::extract::{ConnectInfo, Path, RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use yantra_core::chat::TurnState;
use yantra_core::commit;
use yantra_core::delegate::{self, Place, Progress, Task};
use yantra_core::install;
use yantra_core::inventory::Inventory;
use yantra_core::ssh::{self, Exec, Machine, Ssh};
use yantra_core::thread;
use yantra_core::workspace::{self, Workspace};

use crate::chat;
use crate::store::Store;
use crate::write::{Authoriser, Peer, Refused, Who, chain, identify, refuse_commit, remove_thread};

/// How long `stop` and `DELETE` let a cancelled Claude turn end and keep its
/// checkpoint. The keeper kills a turn that ignores the cancel for 10 s.
const STOP_WITHIN: Duration = Duration::from_secs(30);

struct Entry {
    machine: String,
    harness: &'static str,
    work: Work,
    /// The workspace of the agent token that started it, if one did.
    workspace: Option<String>,
}

enum Work {
    Acp(Arc<Task>),
    Claude(Box<ClaudeTask>),
}

impl Entry {
    fn place(&self) -> &Place {
        match &self.work {
            Work::Acp(task) => task.place(),
            Work::Claude(task) => &task.place,
        }
    }

    fn progress(&self) -> Progress {
        match &self.work {
            Work::Acp(task) => task.progress(),
            Work::Claude(task) => task.progress(),
        }
    }
}

/// A Chat thread the daemon started for a task, and what the task last saw of
/// it. The keeper leaves the registry when it closes, so the task reads the
/// thread's state from [`Seen`] and never from a keeper that may be gone.
struct ClaudeTask {
    /// The workspace the thread is in.
    workspace: String,
    /// The thread's place. Its id is `chat/<workspace>/<task id>`.
    place: Place,
    ssh: Ssh,
    chats: chat::Registry,
    seen: Arc<Seen>,
    follower: JoinHandle<()>,
}

struct Seen {
    progress: Mutex<Progress>,
    /// True while the thread's last turn has ended and its summary is taken.
    settled: watch::Sender<bool>,
}

impl Seen {
    /// A task whose first turn runs.
    fn running_now() -> Self {
        Self {
            progress: Mutex::new(Progress {
                state: delegate::State::Running,
                last_message: None,
                summary: None,
                steer_dropped: false,
            }),
            settled: watch::Sender::new(false),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Progress> {
        self.progress.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn running(&self) {
        self.lock().state = delegate::State::Running;
        self.settled.send_replace(false);
    }

    /// Takes the worktree's summary, and settles unless a turn began meanwhile.
    async fn summarise<E: Exec>(&self, machine: &E, place: &Place) {
        let summary = delegate::summarise(machine, &place.worktree, &place.base).await;
        let mut progress = self.lock();
        match summary {
            Ok(summary) => progress.summary = Some(summary),
            Err(error) => tracing::warn!(
                "task {} has no fresh summary: {}",
                thread::name(place),
                chain(&error)
            ),
        }
        if progress.state.is_terminal() {
            self.settled.send_replace(true);
        }
    }
}

impl Drop for ClaudeTask {
    fn drop(&mut self) {
        self.follower.abort();
    }
}

impl ClaudeTask {
    /// The task of the thread at `place`, whose first turn has started.
    fn new(chats: chat::Registry, ssh: Ssh, workspace: String, place: Place) -> Self {
        let seen = Arc::new(Seen::running_now());
        let follower = tokio::spawn(follow(
            Arc::clone(&seen),
            chats.clone(),
            ssh.clone(),
            workspace.clone(),
            place.clone(),
        ));
        Self {
            workspace,
            place,
            ssh,
            chats,
            seen,
            follower,
        }
    }

    fn thread(&self) -> &str {
        thread::name(&self.place)
    }

    fn progress(&self) -> Progress {
        let mut progress = self.seen.lock().clone();
        // The keeper holds the running turn's text, and no change is told for each word.
        if !progress.state.is_terminal()
            && let Some(turn) = self.chats.turn(&self.workspace, self.thread())
        {
            progress.last_message = turn.said;
        }
        progress
    }

    async fn wait(&self, limit: Duration) -> bool {
        let mut settled = self.seen.settled.subscribe();
        tokio::time::timeout(limit, settled.wait_for(|settled| *settled))
            .await
            .is_ok_and(|waited| waited.is_ok())
    }

    /// Cancels the running turn and waits for the follower to take its
    /// summary. A task with no turn to cancel ends where it is and takes a
    /// fresh summary, as an ACP task's `stop` does.
    async fn stop(&self) {
        if !*self.seen.settled.borrow() && self.chats.cancel(&self.workspace, self.thread()) {
            if !self.wait(STOP_WITHIN).await {
                tracing::warn!("task {} has not ended yet", self.thread());
            }
            return;
        }
        {
            let mut progress = self.seen.lock();
            if !progress.state.is_terminal() {
                progress.state = delegate::State::Cancelled;
            }
        }
        self.seen.summarise(&self.ssh, &self.place).await;
    }

    async fn steer(&self, prompt: String) -> Result<(), Refused> {
        chat::steer_task(
            self.chats.clone(),
            &self.workspace,
            self.place.clone(),
            prompt,
        )
        .await?;
        // The turn runs or is held now, so a wait must not answer with the last one.
        self.seen.running();
        Ok(())
    }

    /// Cancels the turn, then removes the thread as `chat rm` does. A thread
    /// the owner already removed in Chat is removed.
    async fn remove(&self, store: Option<&Store>) -> Result<(), Refused> {
        self.chats.cancel(&self.workspace, self.thread());
        let deadline = tokio::time::Instant::now() + STOP_WITHIN;
        while self.chats.occupied(&self.place.id) {
            if tokio::time::Instant::now() >= deadline {
                return Err(Refused::Verb {
                    status: StatusCode::CONFLICT,
                    said: "the task's turn has not ended yet; remove the task again".to_owned(),
                });
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        match remove_thread(store, &self.workspace, self.thread()).await {
            Ok(()) | Err(commit::Failed::NoThread { .. }) => Ok(()),
            Err(error) => Err(refuse_commit(error)),
        }
    }
}

/// How a turn ended, as a task's state.
fn ended(state: TurnState, message: Option<&String>) -> delegate::State {
    match state {
        TurnState::Completed => delegate::State::Completed,
        TurnState::Cancelled => delegate::State::Cancelled,
        TurnState::Failed => delegate::State::Failed(
            message.map_or_else(|| "the turn failed".to_owned(), String::clone),
        ),
    }
}

/// Keeps `seen` in step with the thread for as long as its task lives: a turn
/// that runs or is held makes it `running`, and a turn's end gives its state,
/// its last message and the worktree's summary. A later turn in the thread, a
/// steer's or one the owner types in Chat, makes it `running` again. It asks
/// `machine` for its git, so a test can script it.
async fn follow<E: Exec + Send + Sync + 'static>(
    seen: Arc<Seen>,
    chats: chat::Registry,
    machine: E,
    workspace: String,
    place: Place,
) {
    let mut changed = chats.changed();
    // The turn the task last settled on, so a keeper that stays idle does not settle it again.
    let mut last = None;
    loop {
        changed.borrow_and_update();
        match chats.turn(&workspace, thread::name(&place)) {
            Some(turn) if turn.busy => seen.running(),
            Some(turn) if last.as_ref() != Some(&turn) || !seen.lock().state.is_terminal() => {
                if let Some((state, message)) = &turn.ended {
                    {
                        let mut progress = seen.lock();
                        progress.state = ended(*state, message.as_ref());
                        progress.last_message = turn.said.clone();
                    }
                    seen.summarise(&machine, &place).await;
                    last = Some(turn);
                }
            }
            // No keeper, or one whose last turn is already told: what was seen stands.
            _ => {}
        }
        if changed.changed().await.is_err() {
            return;
        }
    }
}

type Tasks = Arc<Mutex<BTreeMap<String, Arc<Entry>>>>;
/// Turns a machine's name into where ssh goes. A test points it at its fixture.
type Locate = Arc<dyn Fn(&str) -> Option<Machine> + Send + Sync>;
/// Turns a workspace's name into its machine's. A test names its own.
type Home = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;
/// Every workspace that loads. A test names its own.
type Workspaces = Arc<dyn Fn() -> Vec<Workspace> + Send + Sync>;

#[derive(Clone)]
struct Delegates<I> {
    authoriser: Authoriser<I>,
    tasks: Tasks,
    locate: Locate,
    home: Home,
    workspaces: Workspaces,
    /// Where a Claude task's thread runs.
    chats: chat::Registry,
    store: Option<Store>,
    /// [`crate::heartbeat::Fleet::closing`].
    closing: watch::Sender<bool>,
}

pub fn router<I, S>(
    authoriser: Authoriser<I>,
    closing: watch::Sender<bool>,
    chats: chat::Registry,
    store: Option<Store>,
) -> Router<S>
where
    I: Inventory + Clone + Send + Sync + 'static,
    S: Clone + Send + Sync + 'static,
{
    routes(Delegates {
        authoriser,
        tasks: Tasks::default(),
        locate: Arc::new(ssh::machine_at),
        home: Arc::new(|name| workspace::load(name).ok().map(|w| w.machine)),
        workspaces: Arc::new(|| match workspace::list() {
            Ok(listing) => listing.workspaces,
            Err(error) => {
                tracing::warn!("tasks: the workspaces were not read: {}", chain(&error));
                Vec::new()
            }
        }),
        chats,
        store,
        closing,
    })
}

fn routes<I, S>(state: Delegates<I>) -> Router<S>
where
    I: Inventory + Clone + Send + Sync + 'static,
    S: Clone + Send + Sync + 'static,
{
    Router::new()
        .route("/tasks", post(start::<I>).get(list::<I>))
        .route("/tasks/{id}", get(read::<I>).delete(remove::<I>))
        .route("/tasks/{id}/stop", post(stop::<I>))
        .route("/tasks/{id}/steer", post(steer::<I>))
        .route("/tasks/{id}/wait", get(wait::<I>))
        .with_state(state)
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Start {
    machine: String,
    harness: String,
    repo: String,
    prompt: String,
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Steer {
    prompt: String,
}

#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct Started {
    id: String,
    machine: String,
    harness: &'static str,
    repo: String,
    worktree: String,
    branch: String,
    /// The workspace whose Chat shows a Claude task's thread.
    #[serde(skip_serializing_if = "Option::is_none")]
    workspace: Option<String>,
}

#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct Listed {
    #[serde(flatten)]
    task: Started,
    state: &'static str,
}

#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct Read {
    #[serde(flatten)]
    task: Started,
    state: &'static str,
    /// Why a `failed` task failed.
    error: Option<String>,
    last_message: Option<String>,
    summary: Option<Summary>,
    /// A steer was answered 200 but the task ended before its agent got it.
    steer_dropped: bool,
}

/// T3 Code's wait answer: the task, and whether the wait ran out first.
#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct Waited {
    #[serde(flatten)]
    task: Read,
    wait_timed_out: bool,
}

#[derive(Debug, serde::Serialize)]
struct Summary {
    changed: Vec<String>,
    shortstat: String,
}

#[derive(Debug, serde::Serialize)]
struct Removed {
    removed: bool,
}

fn started(id: &str, entry: &Entry) -> Started {
    let place = entry.place();
    Started {
        id: id.to_owned(),
        machine: entry.machine.clone(),
        harness: entry.harness,
        repo: place.repo.clone(),
        worktree: place.worktree.clone(),
        branch: place.branch.clone(),
        workspace: match &entry.work {
            Work::Acp(_) => None,
            Work::Claude(task) => Some(task.workspace.clone()),
        },
    }
}

fn state(progress: &Progress) -> (&'static str, Option<String>) {
    match &progress.state {
        delegate::State::Starting => ("starting", None),
        delegate::State::Running => ("running", None),
        delegate::State::Completed => ("completed", None),
        delegate::State::Cancelled => ("cancelled", None),
        delegate::State::Failed(error) => ("failed", Some(error.clone())),
    }
}

fn read_out(id: &str, entry: &Entry) -> Read {
    let progress = entry.progress();
    let (state, error) = state(&progress);
    Read {
        task: started(id, entry),
        state,
        error,
        last_message: progress.last_message,
        summary: progress.summary.map(|summary| Summary {
            changed: summary.changed,
            shortstat: summary.shortstat,
        }),
        steer_dropped: progress.steer_dropped,
    }
}

/// Task `id`, which an agent reaches only when its own token started it
/// (ADR-0044 decision 12).
fn find(tasks: &Tasks, id: &str, scope: Option<&str>) -> Result<Arc<Entry>, Refused> {
    let entry = tasks
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(id)
        .cloned()
        .ok_or_else(|| Refused::Verb {
            status: StatusCode::NOT_FOUND,
            said: format!("no task `{id}`: it was removed, or the daemon has restarted since"),
        })?;
    if scope.is_some_and(|scope| entry.workspace.as_deref() != Some(scope)) {
        return Err(Refused::AgentScope);
    }
    Ok(entry)
}

/// The caller, and the workspace an agent caller is bound to.
async fn scoped<I: Inventory>(
    state: &Delegates<I>,
    from: &Peer,
    headers: &HeaderMap,
) -> Result<(String, Option<String>), Refused> {
    match identify(&state.authoriser, from, headers).await? {
        Who::Owner(caller, _) => Ok((caller.node, None)),
        Who::Reader(_) => Err(Refused::ReadOnly),
        Who::Agent { caller, workspace } => Ok((caller.node, Some(workspace))),
        Who::Delegate { .. } => Err(Refused::DelegateScope),
    }
}

/// The workspace an agent caller is bound to, for a `GET`. The owner's
/// read-only session reads what the owner reads.
async fn seen<I: Inventory>(
    state: &Delegates<I>,
    from: &Peer,
    headers: &HeaderMap,
) -> Result<Option<String>, Refused> {
    match identify(&state.authoriser, from, headers).await? {
        Who::Owner(..) | Who::Reader(_) => Ok(None),
        Who::Agent { workspace, .. } => Ok(Some(workspace)),
        Who::Delegate { .. } => Err(Refused::DelegateScope),
    }
}

fn bad(said: String) -> Refused {
    Refused::Verb {
        status: StatusCode::BAD_REQUEST,
        said,
    }
}

/// The caller named a directory that is not a repository; git or ssh failing
/// on a machine the caller named correctly is not the caller's fault.
pub(crate) fn from_delegate(error: &delegate::Error) -> StatusCode {
    match error {
        delegate::Error::NotARepo { .. } | delegate::Error::RepoPath { .. } => {
            StatusCode::BAD_REQUEST
        }
        delegate::Error::Worktree { .. } | delegate::Error::Ended => StatusCode::CONFLICT,
        delegate::Error::Ssh(_) | delegate::Error::Acp(_) | delegate::Error::Keeper(_) => {
            StatusCode::SERVICE_UNAVAILABLE
        }
        delegate::Error::Random(_) => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

fn refused(error: &delegate::Error) -> Refused {
    Refused::Verb {
        status: from_delegate(error),
        said: chain(error),
    }
}

/// Why a Chat turn's token starts no Claude task. Its Claude turn could start
/// more Claude threads with no count limit (ADR-0040 finding 5), and no ADR
/// says which permission mode a token's task runs in.
const OWNER_ONLY: &str = "an agent token starts no Claude task: only the owner starts one. \
                          Start it with codex, gemini, grok or opencode";

async fn start<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Delegates<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
    Json(asked): Json<Start>,
) -> Result<(StatusCode, Json<Started>), Refused> {
    let (node, scope) = scoped(&state, &from, &headers).await?;
    // The name reaches `ssh`'s argv (ADR-0009).
    install::check_machine(&asked.machine).map_err(|error| bad(error.to_string()))?;
    if let Some(scope) = &scope
        && (state.home)(scope).as_deref() != Some(asked.machine.as_str())
    {
        return Err(Refused::AgentScope);
    }
    let harness = chat::harness_named(&asked.harness).map_err(bad)?;
    let candidates = match harness {
        Some(_) => Vec::new(),
        None => claude_workspaces(&state, scope.as_deref(), &asked)?,
    };
    let harness_name = chat::name_of(harness);
    let machine = (state.locate)(&asked.machine).ok_or_else(|| Refused::Verb {
        status: StatusCode::INTERNAL_SERVER_ERROR,
        said: "this daemon has no directory for its ssh sockets".to_owned(),
    })?;
    let ssh = Ssh::new(machine).map_err(|error| refused(&error.into()))?;
    tracing::info!("delegate to {harness_name} on {} for {node}", asked.machine,);

    // Spawned, so a caller that hangs up mid-prepare still leaves a task that
    // `DELETE` can find, rather than a worktree no task records.
    let (tasks, chats) = (Arc::clone(&state.tasks), state.chats.clone());
    let recorded = tokio::spawn(async move {
        let (id, work) = match harness {
            Some(harness) => {
                let task = Task::start(ssh, harness, &asked.repo, &asked.prompt)
                    .await
                    .map_err(|error| refused(&error))?;
                (task.place().id.clone(), Work::Acp(Arc::new(task)))
            }
            None => {
                let workspace = delegate::workspace_on(&ssh, &asked.repo, &candidates)
                    .await
                    .map_err(|error| refused(&error))?
                    .ok_or_else(|| no_workspace(&asked))?;
                let place = chat::start_task(chats.clone(), &workspace, asked.prompt)
                    .await
                    .map_err(|said| Refused::Verb {
                        status: StatusCode::SERVICE_UNAVAILABLE,
                        said,
                    })?;
                let id = thread::name(&place).to_owned();
                (
                    id,
                    Work::Claude(Box::new(ClaudeTask::new(chats, ssh, workspace, place))),
                )
            }
        };
        let entry = Arc::new(Entry {
            machine: asked.machine,
            harness: harness_name,
            work,
            workspace: scope,
        });
        let answer = started(&id, &entry);
        tasks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id, entry);
        Ok::<_, Refused>(answer)
    })
    .await
    .map_err(|error| Refused::Verb {
        status: StatusCode::INTERNAL_SERVER_ERROR,
        said: format!("starting the task failed: {error}"),
    })?;
    Ok((StatusCode::CREATED, Json(recorded?)))
}

/// The workspaces a Claude task on the asked machine may run in, or the
/// refusal that asks no machine: an agent token, or a machine with none.
fn claude_workspaces<I>(
    state: &Delegates<I>,
    scope: Option<&str>,
    asked: &Start,
) -> Result<Vec<Workspace>, Refused> {
    if scope.is_some() {
        return Err(Refused::Verb {
            status: StatusCode::FORBIDDEN,
            said: OWNER_ONLY.to_owned(),
        });
    }
    let on_machine: Vec<Workspace> = (state.workspaces)()
        .into_iter()
        .filter(|workspace| workspace.machine == asked.machine)
        .collect();
    if on_machine.is_empty() {
        return Err(no_workspace(asked));
    }
    Ok(on_machine)
}

/// A Claude task is a Chat thread, and a thread needs a workspace. The daemon
/// makes none, so the refusal names the fix.
fn no_workspace(asked: &Start) -> Refused {
    bad(format!(
        "no workspace on `{}` is on the repository of `{}`, and a Claude task runs as a Chat \
         thread of one. Make a workspace for that repository, then start the task again",
        asked.machine, asked.repo
    ))
}

async fn list<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Delegates<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
) -> Result<Json<Vec<Listed>>, Refused> {
    let scope = seen(&state, &from, &headers).await?;
    let tasks = state.tasks.lock().unwrap_or_else(PoisonError::into_inner);
    Ok(Json(
        tasks
            .iter()
            .filter(|(_, entry)| scope.is_none() || entry.workspace == scope)
            .map(|(id, entry)| Listed {
                task: started(id, entry),
                state: self::state(&entry.progress()).0,
            })
            .collect(),
    ))
}

async fn read<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Delegates<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Read>, Refused> {
    let scope = seen(&state, &from, &headers).await?;
    let entry = find(&state.tasks, &id, scope.as_deref())?;
    Ok(Json(read_out(&id, &entry)))
}

async fn stop<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Delegates<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Read>, Refused> {
    let (node, scope) = scoped(&state, &from, &headers).await?;
    let entry = find(&state.tasks, &id, scope.as_deref())?;
    tracing::info!("stop task {id} for {node}");
    match &entry.work {
        Work::Acp(task) => {
            if let Err(error) = task.stop().await {
                tracing::warn!("task {id} has no fresh summary: {}", chain(&error));
            }
        }
        Work::Claude(task) => task.stop().await,
    }
    Ok(Json(read_out(&id, &entry)))
}

async fn steer<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Delegates<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(asked): Json<Steer>,
) -> Result<Json<Read>, Refused> {
    let (node, scope) = scoped(&state, &from, &headers).await?;
    if asked.prompt.trim().is_empty() {
        return Err(bad("a steer needs a prompt".to_owned()));
    }
    let entry = find(&state.tasks, &id, scope.as_deref())?;
    tracing::info!("steer task {id} for {node}");
    match &entry.work {
        Work::Acp(task) => task.steer(&asked.prompt).map_err(|error| refused(&error))?,
        Work::Claude(task) => task.steer(asked.prompt).await?,
    }
    Ok(Json(read_out(&id, &entry)))
}

async fn wait<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Delegates<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
    Path(id): Path<String>,
    RawQuery(query): RawQuery,
) -> Result<Json<Waited>, Refused> {
    let scope = seen(&state, &from, &headers).await?;
    let limit = limit(query.as_deref()).map_err(bad)?;
    let entry = find(&state.tasks, &id, scope.as_deref())?;
    let waited = async {
        match &entry.work {
            Work::Acp(task) => task.wait(limit).await,
            Work::Claude(task) => task.wait(limit).await,
        }
    };
    let settled = until_closing(&state.closing, waited)
        .await
        .ok_or_else(|| Refused::Verb {
            status: StatusCode::SERVICE_UNAVAILABLE,
            said: "yantrad is shutting down; wait again once it is back".to_owned(),
        })?;
    Ok(Json(Waited {
        task: read_out(&id, &entry),
        wait_timed_out: !settled,
    }))
}

/// `None` once the daemon begins to shut down, because axum's graceful
/// shutdown waits for every request in flight and systemd would kill it.
pub(crate) async fn until_closing<F: Future>(
    closing: &watch::Sender<bool>,
    wait: F,
) -> Option<F::Output> {
    let mut closing = closing.subscribe();
    tokio::select! {
        biased;
        done = wait => Some(done),
        _ = closing.wait_for(|closing| *closing) => None,
    }
}

/// `timeoutMs` and nothing else, capped at [`delegate::WAIT_LIMIT`].
pub(crate) fn limit(query: Option<&str>) -> Result<Duration, String> {
    let mut asked = None;
    for pair in query
        .unwrap_or_default()
        .split('&')
        .filter(|pair| !pair.is_empty())
    {
        match pair.split_once('=') {
            Some(("timeoutMs", ms)) if asked.is_none() => {
                asked = Some(ms.parse::<u64>().map_err(|_| {
                    format!("timeoutMs is a whole number of milliseconds, not `{ms}`")
                })?);
            }
            _ => {
                return Err(format!(
                    "a wait takes one `timeoutMs` and nothing else, not `{pair}`"
                ));
            }
        }
    }
    Ok(asked.map_or(delegate::WAIT, |ms| {
        Duration::from_millis(ms).min(delegate::WAIT_LIMIT)
    }))
}

async fn remove<I: Inventory + Clone + Send + Sync + 'static>(
    State(state): State<Delegates<I>>,
    ConnectInfo(from): ConnectInfo<Peer>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Removed>, Refused> {
    let (node, scope) = scoped(&state, &from, &headers).await?;
    let entry = find(&state.tasks, &id, scope.as_deref())?;
    tracing::info!("remove task {id} for {node}");
    // Kept on failure, so the caller can try the removal again.
    match &entry.work {
        Work::Acp(task) => task.remove().await.map_err(|error| refused(&error))?,
        Work::Claude(task) => task.remove(state.store.as_ref()).await?,
    }
    state
        .tasks
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(&id);
    Ok(Json(Removed { removed: true }))
}

/// The sshd fixture `yantra-core`'s own tests use, for the end-to-end test below.
#[cfg(test)]
#[path = "../../yantra-core/tests/common/mod.rs"]
mod common;

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::common;
    use super::*;
    use axum::body::Body;
    use axum::http::{Method, Request, header};
    use std::net::IpAddr;
    use std::net::SocketAddr;
    use tower::ServiceExt as _;
    use yantra_core::inventory::{Caller, Fake};

    const ME: u64 = 1;
    const MINE: [u8; 4] = [100, 64, 0, 2];

    fn app() -> Router {
        app_at(Arc::new(ssh::machine_at))
    }

    fn app_at(locate: Locate) -> Router {
        app_with(
            locate,
            crate::passkey::Passkeys::trusting(),
            Arc::new(|_| None),
        )
    }

    /// `home` names each workspace's machine, as `workspace.toml` would.
    fn app_with(locate: Locate, passkeys: crate::passkey::Passkeys, home: Home) -> Router {
        routes(delegates(locate, passkeys, home))
    }

    /// The routes' state, with no workspace and no task. A test adds its own.
    fn delegates(
        locate: Locate,
        passkeys: crate::passkey::Passkeys,
        home: Home,
    ) -> Delegates<Fake> {
        let caller = Caller {
            node: "nSOME000000011CNTRL".to_owned(),
            user: ME,
            tags: Vec::new(),
        };
        let fake = Fake {
            machines: Vec::new(),
            addresses: Vec::new(),
            callers: [(IpAddr::from(MINE), caller)].into_iter().collect(),
            owner: ME,
        };
        Delegates {
            authoriser: Authoriser::new(fake, &[], std::path::Path::new("yantrad.sock"), passkeys),
            tasks: Tasks::default(),
            locate,
            home,
            workspaces: Arc::new(Vec::new),
            chats: chat::Registry::default(),
            store: None,
            closing: watch::Sender::new(false),
        }
    }

    async fn send(
        method: Method,
        path: &str,
        body: Option<serde_json::Value>,
        from: [u8; 4],
    ) -> (StatusCode, String) {
        send_to(app(), method, path, body, from).await
    }

    async fn send_to(
        app: Router,
        method: Method,
        path: &str,
        body: Option<serde_json::Value>,
        from: [u8; 4],
    ) -> (StatusCode, String) {
        send_as(app, method, path, body, from, None).await
    }

    /// As [`send_to`], with `token` as a `Bearer` agent token (ADR-0044 decision 12).
    async fn send_as(
        app: Router,
        method: Method,
        path: &str,
        body: Option<serde_json::Value>,
        from: [u8; 4],
        token: Option<&str>,
    ) -> (StatusCode, String) {
        let mut request = Request::builder().method(method).uri(path);
        if let Some(token) = token {
            request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
        }
        if body.is_some() {
            request = request.header(header::CONTENT_TYPE, "application/json");
        }
        let mut request = request
            .body(body.map_or_else(Body::empty, |body| Body::from(body.to_string())))
            .expect("a request");
        request
            .extensions_mut()
            .insert(ConnectInfo(Peer::from(SocketAddr::from((from, 61620)))));
        let response = app
            .oneshot(request)
            .await
            .expect("the router is infallible");
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .expect("the body is in memory");
        (status, String::from_utf8_lossy(&body).into_owned())
    }

    fn body(machine: &str, harness: &str) -> serde_json::Value {
        serde_json::json!({"machine": machine, "harness": harness,
                           "repo": "/srv/r", "prompt": "fix it"})
    }

    #[tokio::test]
    async fn tasks_refuse_a_caller_who_is_not_the_owner() {
        for (method, path, body) in [
            (Method::POST, "/tasks", Some(body("pi", "opencode"))),
            (Method::GET, "/tasks", None),
            (Method::GET, "/tasks/ab12cd34", None),
            (Method::POST, "/tasks/ab12cd34/stop", None),
            (Method::POST, "/tasks/ab12cd34/steer", Some(steered())),
            (Method::GET, "/tasks/ab12cd34/wait?timeoutMs=1", None),
            (Method::DELETE, "/tasks/ab12cd34", None),
        ] {
            let (status, _) = send(method.clone(), path, body, [100, 64, 0, 9]).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}");
        }
    }

    #[tokio::test]
    async fn tasks_answer_404_for_an_id_this_daemon_does_not_hold() {
        for (method, path, body) in [
            (Method::GET, "/tasks/ab12cd34", None),
            (Method::POST, "/tasks/ab12cd34/stop", None),
            (Method::POST, "/tasks/ab12cd34/steer", Some(steered())),
            (Method::GET, "/tasks/ab12cd34/wait", None),
            (Method::DELETE, "/tasks/ab12cd34", None),
        ] {
            let (status, said) = send(method.clone(), path, body, MINE).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{method} {path}");
            assert!(said.contains("no task `ab12cd34`"), "{said}");
        }
        let (status, said) = send(Method::GET, "/tasks", None, MINE).await;
        assert_eq!((status, said.as_str()), (StatusCode::OK, "[]"));
    }

    fn steered() -> serde_json::Value {
        serde_json::json!({"prompt": "and the docs"})
    }

    #[tokio::test]
    async fn tasks_refuse_an_empty_steer_and_a_bad_wait_with_400() {
        let (status, said) = send(
            Method::POST,
            "/tasks/ab12cd34/steer",
            Some(serde_json::json!({"prompt": " \n"})),
            MINE,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{said}");
        assert_eq!(said, "a steer needs a prompt");
        for query in [
            "timeoutMs=-1",
            "timeoutMs=soon",
            "timeout=5",
            "timeoutMs=1&timeoutMs=2",
        ] {
            let (status, said) = send(
                Method::GET,
                &format!("/tasks/ab12cd34/wait?{query}"),
                None,
                MINE,
            )
            .await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{query}: {said}");
        }
    }

    #[test]
    fn a_wait_defaults_to_a_minute_and_stops_at_ten() {
        assert_eq!(limit(None), Ok(Duration::from_secs(60)));
        assert_eq!(limit(Some("")), Ok(Duration::from_secs(60)));
        assert_eq!(limit(Some("timeoutMs=0")), Ok(Duration::ZERO));
        assert_eq!(
            limit(Some("timeoutMs=1500")),
            Ok(Duration::from_millis(1500))
        );
        assert_eq!(
            limit(Some("timeoutMs=99999999999")),
            Ok(Duration::from_secs(600))
        );
    }

    #[tokio::test]
    async fn a_wait_in_flight_ends_when_the_daemon_begins_to_shut_down() {
        let closing = watch::Sender::new(false);
        let waiting = tokio::spawn({
            let closing = closing.clone();
            async move { until_closing(&closing, std::future::pending::<bool>()).await }
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(!waiting.is_finished());
        closing.send_replace(true);
        let ended = tokio::time::timeout(Duration::from_secs(1), waiting)
            .await
            .expect("the wait ends at once")
            .expect("the wait does not panic");
        assert_eq!(ended, None);
        assert_eq!(
            until_closing(&closing, std::future::ready(true)).await,
            Some(true),
            "a wait that is already done is not lost to the race"
        );
        let open = watch::Sender::new(false);
        assert_eq!(
            until_closing(&open, std::future::ready(true)).await,
            Some(true)
        );
    }

    /// Each refusal arrives before any machine is asked, which is also the only
    /// way the test can end: a body that passed would ssh to `pi`.
    #[tokio::test]
    async fn tasks_refuse_a_bad_harness_or_machine_before_ssh() {
        let (status, said) = send(Method::POST, "/tasks", Some(body("pi", "aider")), MINE).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(
            said.contains("claude, codex, gemini, grok or opencode"),
            "{said}"
        );

        for hostile in ["-oProxyCommand=id", "pi;id", "user@pi", ""] {
            let (status, said) = send(
                Method::POST,
                "/tasks",
                Some(body(hostile, "opencode")),
                MINE,
            )
            .await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{hostile}: {said}");
        }
    }

    /// ADR-0044 decision 12: an agent token starts a task only on its own
    /// workspace's machine. Each refusal comes before ssh, as above.
    #[tokio::test]
    async fn an_agent_token_starts_no_task_off_its_workspace_machine() {
        let passkeys = crate::passkey::Passkeys::memory();
        let web = passkeys.mint_agent("web");
        let gone = passkeys.mint_agent("gone");
        let app = app_with(
            Arc::new(ssh::machine_at),
            passkeys,
            Arc::new(|name| (name == "web").then(|| "pi".to_owned())),
        );

        for (token, machine) in [(&web.token, "box"), (&gone.token, "pi")] {
            let (status, said) = send_as(
                app.clone(),
                Method::POST,
                "/tasks",
                Some(body(machine, "opencode")),
                MINE,
                Some(token),
            )
            .await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{machine}: {said}");
        }
        let (status, said) = send_as(
            app.clone(),
            Method::GET,
            "/tasks",
            None,
            MINE,
            Some(&web.token),
        )
        .await;
        assert_eq!((status, said.as_str()), (StatusCode::OK, "[]"));
        let (status, _) = send_as(app, Method::GET, "/tasks", None, MINE, Some("forged")).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    const THREAD: &str = "0a1b2c3d4e5f6a7b";

    fn workspace(name: &str, machine: &str) -> Workspace {
        Workspace {
            name: name.to_owned(),
            machine: machine.to_owned(),
            repo: "/srv/r".into(),
            startup: None,
        }
    }

    fn thread_place() -> Place {
        Place {
            id: format!("chat/kw/{THREAD}"),
            repo: "/srv/r".to_owned(),
            worktree: format!("/home/u/.yantra/worktrees/chat/kw/{THREAD}"),
            branch: format!("yantra/chat/kw/{THREAD}"),
            base: "0123abcd".to_owned(),
        }
    }

    /// A Claude task needs a workspace on the machine, and the daemon makes
    /// none. The machine here has none, so the refusal comes before ssh.
    #[tokio::test]
    async fn a_claude_task_with_no_workspace_on_the_machine_is_400_and_names_the_fix() {
        let mut state = delegates(
            Arc::new(ssh::machine_at),
            crate::passkey::Passkeys::trusting(),
            Arc::new(|_| None),
        );
        state.workspaces = Arc::new(|| vec![workspace("web", "box")]);
        let (status, said) = send_to(
            routes(state),
            Method::POST,
            "/tasks",
            Some(body("pi", "claude")),
            MINE,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{said}");
        assert!(said.contains("no workspace on `pi`"), "{said}");
        assert!(
            said.contains("Make a workspace for that repository"),
            "{said}"
        );
    }

    /// Y-849 decision 4: only the owner starts a Claude task. The token's own
    /// workspace is on the machine, so only the harness refuses it.
    #[tokio::test]
    async fn an_agent_token_starts_no_claude_task() {
        let passkeys = crate::passkey::Passkeys::memory();
        let web = passkeys.mint_agent("web");
        let mut state = delegates(
            Arc::new(ssh::machine_at),
            passkeys,
            Arc::new(|name| (name == "web").then(|| "pi".to_owned())),
        );
        state.workspaces = Arc::new(|| vec![workspace("web", "pi")]);
        let (status, said) = send_as(
            routes(state),
            Method::POST,
            "/tasks",
            Some(body("pi", "claude")),
            MINE,
            Some(&web.token),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{said}");
        assert!(said.contains("only the owner starts one"), "{said}");
    }

    /// The owner's Claude task, as `start` records it, with a follower that
    /// reads `chats`.
    fn with_a_claude_task(state: &Delegates<Fake>) {
        let ssh = Ssh::new(ssh::machine_at("pi").expect("a state directory")).expect("a machine");
        let task = ClaudeTask::new(state.chats.clone(), ssh, "kw".to_owned(), thread_place());
        state
            .tasks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(
                THREAD.to_owned(),
                Arc::new(Entry {
                    machine: "pi".to_owned(),
                    harness: "claude",
                    work: Work::Claude(Box::new(task)),
                    workspace: None,
                }),
            );
    }

    #[tokio::test]
    async fn a_claude_task_lists_and_reads_as_a_chat_thread_from_memory() {
        let state = delegates(
            Arc::new(ssh::machine_at),
            crate::passkey::Passkeys::trusting(),
            Arc::new(|_| None),
        );
        state.chats.hold_for_test(&thread_place().id, true);
        with_a_claude_task(&state);
        let app: Router = routes(state);

        let (status, said) = send_to(app.clone(), Method::GET, "/tasks", None, MINE).await;
        assert_eq!(status, StatusCode::OK, "{said}");
        let listed: serde_json::Value = serde_json::from_str(&said).expect("JSON");
        assert_eq!(
            listed,
            serde_json::json!([{"id": THREAD, "machine": "pi", "harness": "claude",
                "repo": "/srv/r", "workspace": "kw", "state": "running",
                "worktree": format!("/home/u/.yantra/worktrees/chat/kw/{THREAD}"),
                "branch": format!("yantra/chat/kw/{THREAD}")}])
        );
        let (status, said) = send_to(
            app.clone(),
            Method::GET,
            &format!("/tasks/{THREAD}/wait?timeoutMs=1"),
            None,
            MINE,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{said}");
        let waited: serde_json::Value = serde_json::from_str(&said).expect("JSON");
        assert_eq!(waited["state"], "running", "{said}");
        assert_eq!(waited["waitTimedOut"], true, "{said}");
        assert_eq!(waited["workspace"], "kw", "{said}");
    }

    /// ADR-0044 decision 12 holds for a Claude task: a token of the very
    /// workspace the thread is in did not start it, so it does not reach it.
    #[tokio::test]
    async fn an_agent_token_does_not_see_or_reach_the_owners_claude_task() {
        let passkeys = crate::passkey::Passkeys::memory();
        let kw = passkeys.mint_agent("kw");
        let state = delegates(
            Arc::new(ssh::machine_at),
            passkeys,
            Arc::new(|name| (name == "kw").then(|| "pi".to_owned())),
        );
        with_a_claude_task(&state);
        let app: Router = routes(state);

        let (status, said) = send_as(
            app.clone(),
            Method::GET,
            "/tasks",
            None,
            MINE,
            Some(&kw.token),
        )
        .await;
        assert_eq!((status, said.as_str()), (StatusCode::OK, "[]"));
        for (method, path, body) in [
            (Method::GET, format!("/tasks/{THREAD}"), None),
            (Method::POST, format!("/tasks/{THREAD}/stop"), None),
            (
                Method::POST,
                format!("/tasks/{THREAD}/steer"),
                Some(steered()),
            ),
            (
                Method::GET,
                format!("/tasks/{THREAD}/wait?timeoutMs=1"),
                None,
            ),
            (Method::DELETE, format!("/tasks/{THREAD}"), None),
        ] {
            let (status, said) = send_as(
                app.clone(),
                method.clone(),
                &path,
                body,
                MINE,
                Some(&kw.token),
            )
            .await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}: {said}");
        }
    }

    /// A machine whose git answers one summary each time it is asked, and counts.
    struct Git(Arc<std::sync::atomic::AtomicUsize>);

    impl Exec for Git {
        async fn exec(&self, _: &str) -> Result<ssh::Output, ssh::Error> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(ssh::Output {
                status: 0,
                stdout: b" 1 file changed, 1 insertion(+)\n\0made.txt\0".to_vec(),
                stderr: Vec::new(),
            })
        }
    }

    async fn until(seen: &Seen, what: &str, done: impl Fn(&Progress) -> bool) -> Progress {
        let reached = async {
            loop {
                let progress = seen.lock().clone();
                if done(&progress) {
                    return progress;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(5), reached)
            .await
            .expect(what)
    }

    /// The follower maps the thread's turns to the task's states, takes the
    /// summary once a turn, and keeps what it saw when the keeper has gone.
    #[tokio::test]
    async fn a_claude_task_follows_its_threads_turns_and_outlives_the_keeper() {
        let chats = chat::Registry::default();
        let id = thread_place().id;
        chats.hold_for_test(&id, true);
        let seen = Arc::new(Seen::running_now());
        let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let asked = {
            let count = Arc::clone(&count);
            move || count.load(std::sync::atomic::Ordering::SeqCst)
        };
        let follower = tokio::spawn(follow(
            Arc::clone(&seen),
            chats.clone(),
            Git(count),
            "kw".to_owned(),
            thread_place(),
        ));
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(seen.lock().state, delegate::State::Running);
        assert!(!*seen.settled.borrow(), "a running turn is not settled");

        chats.end_for_test(&id, "Made it.", TurnState::Completed);
        let done = until(&seen, "the summary", |progress| progress.summary.is_some()).await;
        assert_eq!(done.state, delegate::State::Completed);
        assert_eq!(done.last_message.as_deref(), Some("Made it."));
        assert_eq!(
            done.summary.map(|summary| summary.changed),
            Some(vec!["made.txt".to_owned()])
        );
        let mut settled = seen.settled.subscribe();
        tokio::time::timeout(Duration::from_secs(5), settled.wait_for(|settled| *settled))
            .await
            .expect("the task settles")
            .expect("the task lives");
        assert_eq!(asked(), 1, "one summary for the turn");

        // The idle keeper closes: what the task saw stands.
        chats.drop_for_test(&id);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(seen.lock().state, delegate::State::Completed);
        assert_eq!(asked(), 1, "a keeper that goes takes no summary");

        // A later turn, a steer's or the owner's, in a new keeper.
        chats.hold_for_test(&id, true);
        until(&seen, "the next turn", |progress| {
            progress.state == delegate::State::Running
        })
        .await;
        assert!(!*seen.settled.borrow(), "running again");
        chats.end_for_test(&id, "Not logged in", TurnState::Failed);
        let failed = until(&seen, "the failure", |progress| {
            progress.state.is_terminal()
        })
        .await;
        assert_eq!(
            failed.state,
            delegate::State::Failed("Not logged in".to_owned())
        );
        follower.abort();
    }

    #[test]
    fn a_turns_end_is_the_tasks_state_and_a_failure_keeps_its_words() {
        assert_eq!(
            ended(TurnState::Completed, None),
            delegate::State::Completed
        );
        assert_eq!(
            ended(TurnState::Cancelled, None),
            delegate::State::Cancelled
        );
        let said = "Not logged in".to_owned();
        assert_eq!(
            ended(TurnState::Failed, Some(&said)),
            delegate::State::Failed(said.clone())
        );
        assert_eq!(
            ended(TurnState::Failed, None),
            delegate::State::Failed("the turn failed".to_owned())
        );
    }

    #[test]
    fn tasks_map_a_directory_that_is_not_a_repo_to_400_and_ssh_to_503() {
        let not = delegate::Error::NotARepo {
            repo: "/tmp".to_owned(),
        };
        assert_eq!(from_delegate(&not), StatusCode::BAD_REQUEST);
        let relative = delegate::Error::RepoPath {
            repo: "repo".to_owned(),
        };
        assert_eq!(from_delegate(&relative), StatusCode::BAD_REQUEST);
        let random = delegate::Error::Random(std::io::Error::other("no entropy"));
        assert_eq!(from_delegate(&random), StatusCode::INTERNAL_SERVER_ERROR);
        let ssh = delegate::Error::Ssh(ssh::Error::Transport {
            host: "pi".to_owned(),
            diagnosis: "timed out".to_owned(),
        });
        assert_eq!(from_delegate(&ssh), StatusCode::SERVICE_UNAVAILABLE);
        let git = delegate::Error::Worktree {
            stderr: "fatal: invalid reference: HEAD".to_owned(),
        };
        assert_eq!(from_delegate(&git), StatusCode::CONFLICT);
        assert_eq!(from_delegate(&delegate::Error::Ended), StatusCode::CONFLICT);
    }

    /// The routes `yantra mcp` calls, end to end against a real sshd, git and
    /// `opencode acp` (§B3). The fixture has no model login, so the turn may
    /// fail; what matters is the worktree, the fields and the cleanup.
    #[tokio::test]
    async fn a_task_starts_reads_stops_and_removes_through_the_routes() {
        const REPO: &str = "/home/yantra/repo";
        let patience = std::time::Duration::from_secs(120);
        let Some(fixture) = common::SshFixture::start().expect("the fixture starts") else {
            return;
        };
        // Short on purpose: `%C` adds 40 characters and the socket path budget is 90.
        let dir = std::path::PathBuf::from(format!("/tmp/yx-tsk-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a state directory");
        let machine = Machine {
            host: fixture.host().to_owned(),
            user: Some(common::USER.to_owned()),
            port: Some(fixture.port()),
            identity: Some(fixture.key_path()),
            state_dir: dir.clone(),
        };
        let app = app_at(Arc::new(move |name: &str| {
            (name == "fixture").then(|| machine.clone())
        }));
        fixture
            .run(&format!(
                "mkdir -p {REPO} && cd {REPO} && git init -q && echo one > README \
                 && git add README && git -c user.name=t -c user.email=t@example.com \
                 commit -qm one"
            ))
            .expect("a repository");
        let json = |said: &str| -> serde_json::Value {
            serde_json::from_str(said).expect("the daemon answers JSON")
        };

        let asked = serde_json::json!({"machine": "fixture", "harness": "opencode",
                                       "repo": REPO, "prompt": "Say hello."});
        let (status, said) = tokio::time::timeout(
            patience,
            send_to(app.clone(), Method::POST, "/tasks", Some(asked), MINE),
        )
        .await
        .expect("start answers in time");
        assert_eq!(status, StatusCode::CREATED, "{said}");
        let started = json(&said);
        let id = started["id"].as_str().expect("an id").to_owned();
        let worktree = started["worktree"].as_str().expect("a worktree").to_owned();
        assert_eq!(started["branch"], format!("yantra/{id}"));
        assert_eq!(started["repo"], REPO);

        let begun = std::time::Instant::now();
        loop {
            let (status, said) = send_to(
                app.clone(),
                Method::GET,
                &format!("/tasks/{id}"),
                None,
                MINE,
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{said}");
            let read = json(&said);
            for field in ["state", "lastMessage", "summary", "error"] {
                assert!(read.get(field).is_some(), "{field}: {said}");
            }
            if read["state"] != "starting" {
                break;
            }
            assert!(
                begun.elapsed() < patience,
                "the task stayed starting: {said}"
            );
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }

        fixture
            .run(&format!(
                "cd {worktree} && echo two > 'left out.txt' && echo three > kept.md \
                 && git add kept.md \
                 && git -c user.name=t -c user.email=t@example.com commit -qm three"
            ))
            .expect("the work lands");
        let (status, said) = tokio::time::timeout(
            patience,
            send_to(
                app.clone(),
                Method::POST,
                &format!("/tasks/{id}/stop"),
                None,
                MINE,
            ),
        )
        .await
        .expect("stop answers in time");
        assert_eq!(status, StatusCode::OK, "{said}");
        let stopped = json(&said);
        assert!(
            ["completed", "cancelled", "failed"].contains(&stopped["state"].as_str().unwrap_or("")),
            "{said}"
        );
        let changed = &stopped["summary"]["changed"];
        for written in ["left out.txt", "kept.md"] {
            assert!(
                changed
                    .as_array()
                    .is_some_and(|all| all.iter().any(|p| p == written)),
                "{written}: {said}"
            );
        }
        assert!(
            stopped["summary"]["shortstat"]
                .as_str()
                .is_some_and(|s| !s.is_empty()),
            "{said}"
        );

        let (status, said) = send_to(app.clone(), Method::GET, "/tasks", None, MINE).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json(&said)[0]["id"], id.as_str(), "{said}");

        let (status, said) = tokio::time::timeout(
            patience,
            send_to(
                app.clone(),
                Method::DELETE,
                &format!("/tasks/{id}"),
                None,
                MINE,
            ),
        )
        .await
        .expect("remove answers in time");
        assert_eq!(
            (status, said.as_str()),
            (StatusCode::OK, r#"{"removed":true}"#)
        );
        let (status, _) = send_to(
            app.clone(),
            Method::GET,
            &format!("/tasks/{id}"),
            None,
            MINE,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let left = |worktree: &str| {
            fixture
                .run(&format!(
                    "test -e {worktree} && echo there; git -C {REPO} branch --list 'yantra/*'"
                ))
                .expect("the machine answers")
        };
        let after = left(&worktree);
        assert!(after.trim().is_empty(), "{after}");

        // A caller that hangs up while the worktree is made still leaves a
        // task to find and remove.
        let asked = serde_json::json!({"machine": "fixture", "harness": "opencode",
                                       "repo": REPO, "prompt": "Say hello."});
        let dropped = tokio::time::timeout(
            std::time::Duration::ZERO,
            send_to(app.clone(), Method::POST, "/tasks", Some(asked), MINE),
        )
        .await;
        assert!(dropped.is_err(), "the request was dropped mid-prepare");
        let begun = std::time::Instant::now();
        let listed = loop {
            let (status, said) = send_to(app.clone(), Method::GET, "/tasks", None, MINE).await;
            assert_eq!(status, StatusCode::OK, "{said}");
            let listed = json(&said);
            if listed.as_array().is_some_and(|all| !all.is_empty()) {
                break listed;
            }
            assert!(begun.elapsed() < patience, "no task was recorded");
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        };
        let id = listed[0]["id"].as_str().expect("an id").to_owned();
        let worktree = listed[0]["worktree"]
            .as_str()
            .expect("a worktree")
            .to_owned();
        let (status, said) = tokio::time::timeout(
            patience,
            send_to(
                app.clone(),
                Method::DELETE,
                &format!("/tasks/{id}"),
                None,
                MINE,
            ),
        )
        .await
        .expect("remove answers in time");
        assert_eq!(status, StatusCode::OK, "{said}");
        let after = left(&worktree);
        assert!(after.trim().is_empty(), "{after}");

        drop(fixture);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Steer, wait and cancel, end to end against a real sshd and a real
    /// `opencode acp` (§B3). The fixture has no model login, so how the turns
    /// end is not asserted; the answers, the states and the cleanup are.
    #[tokio::test]
    async fn a_task_is_steered_waited_for_and_cancelled_through_the_routes() {
        const REPO: &str = "/home/yantra/steered";
        let patience = std::time::Duration::from_secs(120);
        let Some(fixture) = common::SshFixture::start().expect("the fixture starts") else {
            return;
        };
        let dir = std::path::PathBuf::from(format!("/tmp/yx-str-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a state directory");
        let machine = Machine {
            host: fixture.host().to_owned(),
            user: Some(common::USER.to_owned()),
            port: Some(fixture.port()),
            identity: Some(fixture.key_path()),
            state_dir: dir.clone(),
        };
        let app = app_at(Arc::new(move |name: &str| {
            (name == "fixture").then(|| machine.clone())
        }));
        fixture
            .run(&format!(
                "mkdir -p {REPO} && cd {REPO} && git init -q && echo one > README \
                 && git add README && git -c user.name=t -c user.email=t@example.com \
                 commit -qm one"
            ))
            .expect("a repository");
        let json = |said: &str| -> serde_json::Value {
            serde_json::from_str(said).expect("the daemon answers JSON")
        };
        let call = |method: Method, path: String, body: Option<serde_json::Value>| {
            let app = app.clone();
            async move {
                tokio::time::timeout(patience, send_to(app, method, &path, body, MINE))
                    .await
                    .expect("the daemon answers in time")
            }
        };
        let terminal = ["completed", "cancelled", "failed"];

        let asked = serde_json::json!({"machine": "fixture", "harness": "opencode",
                                       "repo": REPO, "prompt": "Say hello."});
        let (status, said) = call(Method::POST, "/tasks".to_owned(), Some(asked)).await;
        assert_eq!(status, StatusCode::CREATED, "{said}");
        let started = json(&said);
        let id = started["id"].as_str().expect("an id").to_owned();
        let worktree = started["worktree"].as_str().expect("a worktree").to_owned();

        // opencode takes seconds to open a session, so the task is still starting.
        let steer = serde_json::json!({"prompt": format!("Also say yantra-steer-{id}.")});
        let (status, said) = call(
            Method::POST,
            format!("/tasks/{id}/steer"),
            Some(steer.clone()),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{said}");
        assert_eq!(json(&said)["id"], id.as_str(), "{said}");

        for ms in [1, 30_000] {
            let (status, said) = call(
                Method::GET,
                format!("/tasks/{id}/wait?timeoutMs={ms}"),
                None,
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{said}");
            let waited = json(&said);
            let timed_out = waited["waitTimedOut"].as_bool().expect("waitTimedOut");
            let state = waited["state"].as_str().expect("a state");
            assert!(
                timed_out || terminal.contains(&state),
                "a wait that did not time out ends on a settled task: {said}"
            );
        }

        let (status, said) = call(Method::POST, format!("/tasks/{id}/stop"), None).await;
        assert_eq!(status, StatusCode::OK, "{said}");
        let stopped = json(&said);
        assert!(
            terminal.contains(&stopped["state"].as_str().unwrap_or("")),
            "{said}"
        );
        assert!(stopped["summary"].is_object(), "{said}");

        let (status, said) = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            send_to(
                app.clone(),
                Method::GET,
                &format!("/tasks/{id}/wait?timeoutMs=600000"),
                None,
                MINE,
            ),
        )
        .await
        .expect("a cancelled task's wait answers at once");
        assert_eq!(status, StatusCode::OK, "{said}");
        assert_eq!(json(&said)["waitTimedOut"], false, "{said}");

        let (status, said) = call(Method::POST, format!("/tasks/{id}/steer"), Some(steer)).await;
        assert_eq!(status, StatusCode::CONFLICT, "{said}");

        let (status, said) = call(Method::DELETE, format!("/tasks/{id}"), None).await;
        assert_eq!(
            (status, said.as_str()),
            (StatusCode::OK, r#"{"removed":true}"#)
        );
        let after = fixture
            .run(&format!(
                "test -e {worktree} && echo there; git -C {REPO} branch --list 'yantra/*'"
            ))
            .expect("the machine answers");
        assert!(after.trim().is_empty(), "{after}");

        drop(fixture);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// ADR-0044's done test: a session token from decision 12 starts a task on
    /// its own workspace, against a real sshd and `opencode acp` (§B3). Another
    /// workspace's token does not list the task and gets 403 on each of its routes.
    #[tokio::test]
    async fn an_agent_token_starts_a_task_on_its_workspace_and_no_other_reaches_it() {
        const REPO: &str = "/home/yantra/scoped";
        let patience = std::time::Duration::from_secs(120);
        let Some(fixture) = common::SshFixture::start().expect("the fixture starts") else {
            return;
        };
        let dir = std::path::PathBuf::from(format!("/tmp/yx-agt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a state directory");
        let machine = Machine {
            host: fixture.host().to_owned(),
            user: Some(common::USER.to_owned()),
            port: Some(fixture.port()),
            identity: Some(fixture.key_path()),
            state_dir: dir.clone(),
        };
        let passkeys = crate::passkey::Passkeys::memory();
        let web = passkeys.mint_agent("web");
        let api = passkeys.mint_agent("api");
        let app = app_with(
            Arc::new(move |name: &str| (name == "fixture").then(|| machine.clone())),
            passkeys,
            Arc::new(|name| ["web", "api"].contains(&name).then(|| "fixture".to_owned())),
        );
        fixture
            .run(&format!(
                "mkdir -p {REPO} && cd {REPO} && git init -q && echo one > README \
                 && git add README && git -c user.name=t -c user.email=t@example.com \
                 commit -qm one"
            ))
            .expect("a repository");
        let json = |said: &str| -> serde_json::Value {
            serde_json::from_str(said).expect("the daemon answers JSON")
        };
        let call = |token: &str, method: Method, path: String, body: Option<serde_json::Value>| {
            let app = app.clone();
            let token = token.to_owned();
            async move {
                tokio::time::timeout(
                    patience,
                    send_as(app, method, &path, body, MINE, Some(&token)),
                )
                .await
                .expect("the daemon answers in time")
            }
        };

        let asked = serde_json::json!({"machine": "fixture", "harness": "opencode",
                                       "repo": REPO, "prompt": "Say hello."});
        let (status, said) = call(&web.token, Method::POST, "/tasks".to_owned(), Some(asked)).await;
        assert_eq!(status, StatusCode::CREATED, "{said}");
        let started = json(&said);
        let id = started["id"].as_str().expect("an id").to_owned();
        let worktree = started["worktree"].as_str().expect("a worktree").to_owned();

        let (status, said) = call(&web.token, Method::GET, "/tasks".to_owned(), None).await;
        assert_eq!(status, StatusCode::OK, "{said}");
        assert_eq!(json(&said)[0]["id"], id.as_str(), "{said}");
        let (status, said) = call(&web.token, Method::GET, format!("/tasks/{id}"), None).await;
        assert_eq!(status, StatusCode::OK, "{said}");

        let (status, said) = call(&api.token, Method::GET, "/tasks".to_owned(), None).await;
        assert_eq!((status, said.as_str()), (StatusCode::OK, "[]"));
        for (method, path, body) in [
            (Method::GET, format!("/tasks/{id}"), None),
            (Method::POST, format!("/tasks/{id}/stop"), None),
            (Method::POST, format!("/tasks/{id}/steer"), Some(steered())),
            (Method::GET, format!("/tasks/{id}/wait?timeoutMs=1"), None),
            (Method::DELETE, format!("/tasks/{id}"), None),
        ] {
            let (status, said) = call(&api.token, method.clone(), path.clone(), body).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}: {said}");
        }

        let (status, said) = call(&web.token, Method::DELETE, format!("/tasks/{id}"), None).await;
        assert_eq!(
            (status, said.as_str()),
            (StatusCode::OK, r#"{"removed":true}"#)
        );
        let after = fixture
            .run(&format!(
                "test -e {worktree} && echo there; git -C {REPO} branch --list 'yantra/*'"
            ))
            .expect("the machine answers");
        assert!(after.trim().is_empty(), "{after}");

        drop(fixture);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
