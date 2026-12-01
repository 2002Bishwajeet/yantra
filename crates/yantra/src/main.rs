//! `yantra` — the command-line client.
//!
//! The CLI is the daemon's first client and its honesty check: anything the web
//! UI can do must be expressible here first. It calls `yantra-core` in-process
//! today and becomes an HTTP client of `yantrad` in M2 (ADR-0005), which is a
//! change of *where* the work is called from, not *what* it does.

use clap::{CommandFactory as _, Parser, Subcommand};
use std::io::IsTerminal as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use yantra_core::agent;
use yantra_core::attach;
use yantra_core::attention::{self, Attention, Forge as _};
use yantra_core::clone;
use yantra_core::commit;
use yantra_core::dirs;
use yantra_core::doctor::{self, Report, State};
use yantra_core::extract;
use yantra_core::github::{self, Github};
use yantra_core::history;
use yantra_core::identity;
use yantra_core::install::{self, Outcome};
use yantra_core::inventory::{Inventory as _, MachineInfo, Tailscale};
use yantra_core::layout;
use yantra_core::logs;
use yantra_core::mic;
use yantra_core::notify;
use yantra_core::placement;
use yantra_core::price;
use yantra_core::probe;
use yantra_core::remove;
use yantra_core::resume;
use yantra_core::sessions::{self, MachineSessions};
use yantra_core::status::Verdict;
use yantra_core::terminfo::{self, Chosen};
use yantra_core::thread;
use yantra_core::tokens;
use yantra_core::up;
use yantra_core::update;
use yantra_core::workspace::{self, Listing};

mod behind;
mod dash;
mod jobs;
mod mcp;
mod passkey;
mod why;

#[derive(Debug, Parser)]
#[command(
    name = "yantra",
    version = yantra_core::about::VERSION,
    about = "a personal developer control plane",
    after_help = "Workspaces live in ~/.config/yantra/workspaces/<name>.toml"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Open a workspace and its tmux session
    Up {
        /// Workspace name, without the `.toml`
        workspace: String,
        /// Start a coding agent in the session
        #[arg(long, value_enum)]
        agent: Option<AgentArg>,
    },
    /// Write a new workspace file
    New {
        /// Workspace name, without the `.toml`
        workspace: String,
        /// ssh destination to run it on, as `~/.ssh/config` spells it
        #[arg(long)]
        machine: String,
        /// Path to the repository **on that machine**, not on this one. That
        /// machine completes a `~/…`
        #[arg(long)]
        repo: PathBuf,
        /// Command to run when the session opens, instead of an agent
        #[arg(long)]
        startup: Option<String>,
    },
    /// Change an existing workspace's fields
    #[command(group(clap::ArgGroup::new("fields").required(true).multiple(true)
        .args(["machine", "repo", "startup", "no_startup"])))]
    Edit {
        /// Workspace name, without the `.toml`
        workspace: String,
        /// ssh destination to run it on, as `~/.ssh/config` spells it
        #[arg(long)]
        machine: Option<String>,
        /// Path to the repository **on that machine**, not on this one. That
        /// machine completes a `~/…`
        #[arg(long)]
        repo: Option<PathBuf>,
        /// Command to run when the session opens, instead of an agent
        #[arg(long, conflicts_with = "no_startup")]
        startup: Option<String>,
        /// Drop the startup command, so the session opens a plain shell
        #[arg(long)]
        no_startup: bool,
    },
    /// Replace a workspace file that will not load, with bytes read from stdin
    Repair {
        /// Workspace name, without the `.toml`
        workspace: String,
    },
    /// Attach this terminal to a workspace's session
    Attach {
        /// Workspace name, without the `.toml`
        workspace: String,
    },
    /// Start the agent again on the conversation it left off
    Resume {
        /// Workspace name, without the `.toml`
        workspace: String,
    },
    /// Show what the workspace's agent has been saying
    Logs {
        /// Workspace name, without the `.toml`
        workspace: String,
        /// How many turns to show
        #[arg(short = 'n', long, default_value_t = 20)]
        lines: usize,
    },
    /// Say whether the workspace's agent is running, finished or crashed
    Status {
        /// Workspace name, without the `.toml`
        workspace: String,
    },
    /// Add up the tokens the workspace's session has spent
    Tokens {
        /// Workspace name, without the `.toml`
        workspace: String,
    },
    /// Stop the workspace's session, giving the agent a chance to shut down
    Down {
        /// Workspace name, without the `.toml`
        workspace: String,
    },
    /// Ask a machine whether a directory is there, and what git origin it holds
    Probe {
        /// Machine, as `~/.ssh/config` spells it
        machine: String,
        /// Path **on that machine**, not on this one: absolute, or `~/…`
        path: String,
    },
    /// Clone a repository onto a machine, inside a tmux session there
    Clone {
        /// `https://host/path`, `ssh://user@host/path` or `user@host:path`
        url: String,
        /// Machine, as `~/.ssh/config` spells it
        #[arg(long)]
        machine: String,
        /// Where to put it **on that machine**: absolute, or `~/…`
        #[arg(long)]
        into: String,
    },
    /// Install what a machine is missing of tmux, git and claude, and the microphone when asked
    Install {
        /// Machine, as `~/.ssh/config` spells it
        machine: String,
        /// Also set up the virtual microphone: PipeWire, its drop-in and linger (Linux)
        #[arg(long)]
        mic: bool,
    },
    /// Stream this laptop's microphone into a machine's virtual mic until Ctrl-C
    Mic {
        /// Machine, as `~/.ssh/config` spells it
        machine: String,
    },
    /// Stop a tmux session by machine and name, for one no workspace claims
    Kill {
        /// Machine, as `~/.ssh/config` spells it
        machine: String,
        /// tmux session name, as `yantra ls sessions` prints it
        session: String,
    },
    /// Delete a workspace, refusing while its session is still open
    Rm {
        /// Workspace name, without the `.toml`
        workspace: String,
        /// Delete without asking the machine. Use when it cannot be reached, or
        /// when stranding the session is what you want
        #[arg(long)]
        force: bool,
    },
    /// List what Yantra can see
    Ls {
        #[command(subcommand)]
        target: LsTarget,
    },
    /// Publish a message to the relay this machine is configured with
    Notify {
        /// What to say. It is sent as written and nothing is composed into it
        message: String,
        /// A headline shown above it
        #[arg(long)]
        title: Option<String>,
        /// Urgency, 1 (min) to 5 (max)
        #[arg(long, value_parser = clap::value_parser!(u8).range(1..=5))]
        priority: Option<u8>,
    },
    /// Write the relay down where yantrad reads it, and publish a test message
    Relay {
        /// The ntfy topic URL. On a public server the topic is the password
        url: String,
        /// Only a protected topic needs one
        #[arg(long)]
        token: Option<String>,
    },
    /// The GitHub grant yantrad reads repositories and the work inbox with
    Github {
        #[command(subcommand)]
        action: GithubAction,
    },
    /// A workspace's chat threads, each in its own worktree
    Chat {
        #[command(subcommand)]
        action: ChatAction,
    },
    /// Commit a chat thread's work with the machine's git identity. With no
    /// `-m`, `claude -p` on the machine writes the message
    Commit {
        /// Workspace name, without the `.toml`
        workspace: String,
        /// The thread's id, as `yantra chat ls` prints it
        thread: String,
        /// The commit message, such as one `--draft` printed and you edited
        #[arg(short, long, conflicts_with = "draft")]
        message: Option<String>,
        /// Print the message claude writes and commit nothing
        #[arg(long)]
        draft: bool,
    },
    /// Push a chat thread's branch with the machine's credential, and set
    /// its upstream
    Push {
        /// Workspace name, without the `.toml`
        workspace: String,
        /// The thread's id, as `yantra chat ls` prints it
        thread: String,
    },
    /// A chat thread's pull request, opened with the GitHub grant
    Pr {
        #[command(subcommand)]
        action: PrAction,
    },
    /// This machine's conversation history, as the appliance receives it
    History {
        #[command(subcommand)]
        action: HistoryAction,
    },
    /// Say what each machine can and cannot do — a read, it changes nothing
    Doctor {
        /// ssh destination to check. Every machine a workspace names, if omitted
        machine: Option<String>,
        /// Print the checks as JSON, for an installer or an agent to read
        #[arg(long)]
        json: bool,
    },
    /// List this machine's systemd user timers, each job's last result and its state file
    Jobs {
        /// Print the jobs as JSON
        #[arg(long)]
        json: bool,
    },
    /// Teach a machine about the terminal you are sitting at
    FixTerminfo {
        /// ssh destination, spelled the way a workspace's `machine` spells it
        machine: String,
    },
    /// Forget the host key Yantra recorded for a machine, so the next check records the new one
    ForgetHostKey {
        /// ssh destination, spelled the way a workspace's `machine` spells it
        machine: String,
    },
    /// Prepare this account's ssh identity, and print the public key to place
    SshIdentity {
        /// Write this one machine's block, logging in as `--user`. The join
        /// command does this through the daemon
        #[arg(long, requires = "user")]
        machine: Option<String>,
        /// The account on that machine
        #[arg(long, requires = "machine")]
        user: Option<String>,
    },
    /// Print the join command's script, which a new machine pipes into `sh`
    ///
    /// It writes nothing. An account with no key gets a script with no key,
    /// and is told to run `yantra ssh-identity`, which makes the key
    JoinScript,
    /// Say which build this is
    About,
    /// Install the current release on this box and restart what runs.
    /// Needs root
    Update {
        /// Only say whether a newer release is published; install nothing
        #[arg(long)]
        check: bool,
        /// stable or nightly. Without --check it is written to
        /// /etc/yantra/channel; by default the box keeps the channel it
        /// has, and a new box is on stable
        #[arg(long)]
        channel: Option<update::Channel>,
    },
    /// Serve MCP on stdin and stdout, so a main agent can delegate tasks
    /// through yantrad (ADR-0033). With no --daemon it uses yantrad's socket
    /// on the hub, where an account with a delegation starts Chat threads
    /// (ADR-0049)
    Mcp {
        /// yantrad's address, such as http://appliance:7717
        #[arg(long)]
        daemon: Option<String>,
    },
    /// The owner's passkeys, on the hub (ADR-0044). Run as the yantra
    /// account: sudo -u yantra yantra passkey code
    Passkey {
        #[command(subcommand)]
        action: PasskeyAction,
    },
    /// The devices signed in to the dashboard, on the hub (ADR-0044)
    Session {
        #[command(subcommand)]
        action: SessionAction,
    },
    /// The hub accounts the owner lent Chat threads to, on the hub
    /// (ADR-0049). The owner approves one in the dashboard, with a passkey
    Delegation {
        #[command(subcommand)]
        action: DelegationAction,
    },
    /// The dashboard layout yantrad serves, in ~/.config/yantra/dashboard.json
    Layout {
        #[command(subcommand)]
        action: LayoutAction,
    },
    /// Steer the rooms live agents talk in (ADR-0038)
    Room {
        #[command(subcommand)]
        action: RoomAction,
    },
    /// Rank the machines whose heartbeat is fresh, and say why each one won
    /// or lost. Exits 1 when none can be placed
    Why {
        /// Workspace name, without the `.toml`; its machine is marked
        #[arg(required_unless_present_any = ["repo", "path"])]
        workspace: Option<String>,
        /// Ask each fresh machine over ssh whether it holds `owner/name`
        #[arg(long, value_parser = placement::Wanted::repo, conflicts_with = "path")]
        repo: Option<placement::Wanted>,
        /// Ask each fresh machine over ssh whether it holds this folder
        #[arg(long, value_parser = placement::Wanted::path)]
        path: Option<placement::Wanted>,
        /// yantrad's address, such as http://appliance:7717
        #[arg(long)]
        daemon: String,
    },
    /// The fleet in the terminal: what needs you, the sessions and the machines.
    /// Enter attaches to the selected session over ssh; detach to come back
    Dash {
        /// yantrad's address, such as http://appliance:7717
        #[arg(long)]
        daemon: String,
        /// Read only: no key reaches a session
        #[arg(long)]
        view_only: bool,
    },
}

impl Command {
    /// The yantrad a command names, which is the one its version is checked against.
    fn daemon(&self) -> Option<&str> {
        match self {
            Self::Mcp { daemon } => daemon.as_deref(),
            Self::Why { daemon, .. }
            | Self::Dash { daemon, .. }
            | Self::Room {
                action:
                    RoomAction::New { daemon, .. }
                    | RoomAction::Ls { daemon }
                    | RoomAction::Show { daemon, .. }
                    | RoomAction::Edit { daemon, .. }
                    | RoomAction::Rm { daemon, .. }
                    | RoomAction::Resume { daemon, .. }
                    | RoomAction::Post { daemon, .. },
            } => Some(daemon),
            Self::Chat {
                action: ChatAction::New { daemon, .. } | ChatAction::Rm { daemon, .. },
            } => daemon.as_deref(),
            _ => None,
        }
    }
}

/// Spelled out rather than a bare bool so that adding a second agent is a new
/// variant, not a new flag — even though the guardrail says that day is far off.
#[derive(Debug, Clone, Copy, clap::ValueEnum)]
enum AgentArg {
    Claude,
}

#[derive(Debug, Subcommand)]
enum GithubAction {
    /// Sign in with the device flow, and write the grant down where yantrad reads it
    Login,
    /// Remove the grant from that file
    Logout,
    /// Say whether this shell holds a grant, and whom GitHub says it is
    Status,
    /// Use your own OAuth App's client id instead of the one this build carries
    ClientId {
        /// The app's client id, from github.com/settings/developers
        #[arg(required_unless_present = "clear")]
        id: Option<String>,
        /// Remove it, falling back to the build's own id
        #[arg(long, conflicts_with = "id")]
        clear: bool,
    },
}

#[derive(Debug, Subcommand)]
enum ChatAction {
    /// Open a thread from a GitHub issue, and print the issue as a draft
    /// prompt. With --prompt, yantrad on this hub opens the thread and starts
    /// its first turn, for an account that holds a delegation. With --home,
    /// start Claude in a machine's home folder instead
    New {
        /// Workspace name, without the `.toml`
        #[arg(required_unless_present = "home")]
        workspace: Option<String>,
        /// The issue, as owner/repo#number
        #[arg(long, required_unless_present_any = ["home", "prompt"], conflicts_with = "home")]
        issue: Option<github::IssueRef>,
        /// Chat in this machine's home folder, with no workspace, worktree or
        /// checkpoint
        #[arg(long, conflicts_with = "workspace", requires_all = ["daemon", "prompt"])]
        home: Option<String>,
        /// yantrad's address, such as http://appliance:7717. Only the daemon
        /// keeps a home thread
        #[arg(long, requires = "home")]
        daemon: Option<String>,
        /// The thread's first prompt
        #[arg(long)]
        prompt: Option<String>,
    },
    /// Send a prompt to a thread that this account's delegation opened, on
    /// the hub: it starts a turn, or steers the turn that runs
    Send {
        /// The thread's id, as `yantra chat new --prompt` printed it
        thread: String,
        #[arg(long)]
        prompt: String,
    },
    /// Stop the turn of a thread that this account's delegation opened
    Stop {
        /// The thread's id
        thread: String,
    },
    /// List the workspace's threads with each one's issue and PR
    Ls {
        /// Workspace name, without the `.toml`
        workspace: String,
    },
    /// Remove a thread after a confirmation: its keeper, worktree, branch,
    /// checkpoints, journals and images
    Rm {
        /// Workspace name, without the `.toml`
        workspace: String,
        /// The thread's id, as `yantra chat ls` prints it
        thread: String,
        /// Remove without asking; needed when stdin is not a terminal
        #[arg(long)]
        yes: bool,
        /// yantrad's address, such as http://appliance:7717. The daemon then
        /// removes the thread and forgets its row in the thread store, which
        /// is the only way to clear a thread whose worktree is gone
        #[arg(long)]
        daemon: Option<String>,
    },
    /// Attach to a shell in the thread's worktree, opening it the first time.
    /// The agent works in the same tree
    Terminal {
        /// Workspace name, without the `.toml`
        workspace: String,
        /// The thread's id, as `yantra chat ls` prints it
        thread: String,
    },
}

#[derive(Debug, Subcommand)]
enum PrAction {
    /// Open a PR from the thread's pushed branch to the default branch. An
    /// issue thread's PR says `Closes #n`. A PR already open is printed
    Open {
        /// Workspace name, without the `.toml`
        workspace: String,
        /// The thread's id, as `yantra chat ls` prints it
        thread: String,
        /// The PR's title; the tip commit's subject when absent
        #[arg(long)]
        title: Option<String>,
        /// The PR's body; the tip commit's body when absent
        #[arg(long)]
        body: Option<String>,
    },
    /// Squash-merge the thread's open PR after a confirmation, then delete
    /// its remote branch
    Merge {
        /// Workspace name, without the `.toml`
        workspace: String,
        /// The thread's id, as `yantra chat ls` prints it
        thread: String,
        /// Merge without asking; needed when stdin is not a terminal
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Debug, Subcommand)]
enum PasskeyAction {
    /// Make a code that enrols one device. It lives 10 minutes and works once
    Code,
    /// List the passkeys and the signed-in devices
    List,
    /// Remove a passkey and sign out every device it signed in
    Remove {
        /// The passkey's name, as `yantra passkey list` shows it
        name: String,
    },
}

#[derive(Debug, Subcommand)]
enum SessionAction {
    /// Sign out one device. Its next request is refused, and its open
    /// terminals and chats close
    Revoke {
        /// The session's id, as `yantra passkey list` shows it
        id: String,
    },
    /// Make a session that only reads, for the build loop's look at this
    /// box. Its token shows once
    Read {
        /// A name for it, as `yantra passkey list` will show it
        name: String,
    },
}

#[derive(Debug, Subcommand)]
enum DelegationAction {
    /// List each delegation with its uses and its refused calls
    List,
    /// End an account's delegation now. Its next request is refused, its
    /// running turns stop, and its threads stay
    Revoke {
        /// The account, as `yantra delegation list` shows it
        account: String,
    },
}

#[derive(Debug, Subcommand)]
enum LayoutAction {
    /// Print the layout as JSON
    Show,
    /// Replace the layout. The file names the rev it was read at, and a
    /// newer rev on disk refuses it
    Set {
        /// A layout as `show` prints it, or `-` for stdin
        file: PathBuf,
    },
}

#[derive(Debug, Subcommand)]
enum RoomAction {
    /// Define a room in a workspace. Its definition outlives a restart of
    /// yantrad; its messages do not
    New {
        /// The room's name: 1 to 32 of a-z, 0-9 and -
        room: String,
        /// The workspace the room belongs to
        #[arg(long)]
        workspace: String,
        /// What the room is for, at most 500 characters
        #[arg(long)]
        brief: Option<String>,
        /// The branch handoffs start from; the workspace's current branch when absent
        #[arg(long)]
        base: Option<String>,
        /// yantrad's address, such as http://appliance:7717
        #[arg(long)]
        daemon: String,
    },
    /// List the rooms yantrad holds
    Ls {
        /// yantrad's address, such as http://appliance:7717
        #[arg(long)]
        daemon: String,
    },
    /// Show a room and the messages it keeps
    Show {
        /// The room's name
        room: String,
        /// yantrad's address, such as http://appliance:7717
        #[arg(long)]
        daemon: String,
    },
    /// Set a defined room's brief. An empty brief clears it
    Edit {
        /// The room's name
        room: String,
        /// What the room is for, at most 500 characters
        #[arg(long)]
        brief: String,
        /// yantrad's address, such as http://appliance:7717
        #[arg(long)]
        daemon: String,
    },
    /// End a room and delete its definition. A room already gone exits 0
    Rm {
        /// The room's name
        room: String,
        /// yantrad's address, such as http://appliance:7717
        #[arg(long)]
        daemon: String,
    },
    /// Set a room's turn budget back to 0, so its agents may send again
    Resume {
        /// The room's name
        room: String,
        /// yantrad's address, such as http://appliance:7717
        #[arg(long)]
        daemon: String,
    },
    /// Write to a room as the owner. Its count goes back to 0 and every agent
    /// thread in it wakes
    Post {
        /// The room's name
        room: String,
        /// The message, at most 16 KiB
        text: String,
        /// yantrad's address, such as http://appliance:7717
        #[arg(long)]
        daemon: String,
    },
}

#[derive(Debug, Subcommand)]
enum HistoryAction {
    /// Write a redacted copy of every agent transcript to the folder Syncthing
    /// sends. Needs `gitleaks` on PATH
    Stage,
    /// Cut training rows for a decision from a redacted history folder, and
    /// check each one with `gitleaks` again. Needs `gitleaks` on PATH
    Extract {
        /// The decision the rows are for
        #[arg(long, value_enum)]
        decision: Decision,
        /// Where `rows.jsonl`, `rows.meta.jsonl` and `questions.json` go
        #[arg(long)]
        out: PathBuf,
        /// A staging folder or the archive, the one that holds `claude/`
        folder: PathBuf,
    },
}

/// A value enum, so the tool-permission decision is a second variant later.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
enum Decision {
    SessionState,
}

#[derive(Debug, Subcommand)]
enum LsTarget {
    /// Machines in the tailnet
    Machines,
    /// One level of a machine's filesystem, with the git repositories marked.
    /// Names beginning with a dot are not listed; reach one by naming it
    Dirs {
        /// Machine, as `~/.ssh/config` spells it
        machine: String,
        /// Path **on that machine**: absolute, or `~/…`. Its `$HOME` if omitted
        path: Option<String>,
        /// Make one directory of this name under the path first
        #[arg(long)]
        make: Option<String>,
    },
    /// tmux sessions on the machines your workspaces name
    Sessions,
    /// Workspaces defined in ~/.config/yantra/workspaces
    Workspaces,
    /// Issues, reviews and notifications waiting for you on GitHub
    Attention,
    /// The last events the daemon would have pushed — held by yantrad, in memory
    Notifications,
    /// Every repository the GitHub grant can see, newest push first
    Repos {
        /// Keep only the repositories whose `owner/name` contains this
        #[arg(long)]
        search: Option<String>,
    },
}

#[tokio::main]
async fn main() -> ExitCode {
    let command = Cli::parse().command;
    if let Some(daemon) = command.as_ref().and_then(Command::daemon)
        && let Some(line) = behind::warning(daemon).await
    {
        eprintln!("{line}");
    }
    match command {
        Some(Command::Up { workspace, agent }) => up(&workspace, agent).await,
        Some(Command::New {
            workspace,
            machine,
            repo,
            startup,
        }) => new(&workspace, &machine, &repo, startup.as_deref()).await,
        Some(Command::Edit {
            workspace,
            machine,
            repo,
            startup,
            no_startup,
        }) => {
            edit(
                &workspace,
                workspace::Changes {
                    machine,
                    repo,
                    startup: startup.map(Some).or(no_startup.then_some(None)),
                },
            )
            .await
        }
        Some(Command::Repair { workspace }) => repair(&workspace),
        Some(Command::Attach { workspace }) => attach(&workspace).await,
        Some(Command::Resume { workspace }) => resume(&workspace).await,
        Some(Command::Logs { workspace, lines }) => show_logs(&workspace, lines).await,
        Some(Command::Status { workspace }) => show_status(&workspace).await,
        Some(Command::Tokens { workspace }) => show_tokens(&workspace).await,
        Some(Command::Down { workspace }) => down(&workspace).await,
        Some(Command::Probe { machine, path }) => probe(&machine, &path).await,
        Some(Command::Clone { url, machine, into }) => clone_repo(&url, &machine, &into).await,
        Some(Command::Install { machine, mic }) => install_basics(&machine, mic).await,
        Some(Command::Mic { machine }) => mic_stream(&machine).await,
        Some(Command::Kill { machine, session }) => kill(&machine, &session).await,
        Some(Command::Rm { workspace, force }) => rm(&workspace, force).await,
        Some(Command::Ls {
            target: LsTarget::Machines,
        }) => ls_machines().await,
        Some(Command::Ls {
            target:
                LsTarget::Dirs {
                    machine,
                    path,
                    make,
                },
        }) => ls_dirs(&machine, path.as_deref(), make.as_deref()).await,
        Some(Command::Ls {
            target: LsTarget::Sessions,
        }) => ls_sessions().await,
        Some(Command::Ls {
            target: LsTarget::Workspaces,
        }) => ls_workspaces(),
        Some(Command::Ls {
            target: LsTarget::Attention,
        }) => ls_attention().await,
        Some(Command::Ls {
            target: LsTarget::Notifications,
        }) => ls_notifications().await,
        Some(Command::Ls {
            target: LsTarget::Repos { search },
        }) => ls_repos(search.as_deref()).await,
        Some(Command::Notify {
            message,
            title,
            priority,
        }) => {
            publish(notify::Message {
                body: message,
                title,
                priority,
                click: None,
                path: None,
            })
            .await
        }
        Some(Command::Relay { url, token }) => relay(&url, token.as_deref()).await,
        Some(Command::Github {
            action: GithubAction::Login,
        }) => github_login().await,
        Some(Command::Github {
            action: GithubAction::Logout,
        }) => github_logout(),
        Some(Command::Github {
            action: GithubAction::Status,
        }) => github_status().await,
        Some(Command::Github {
            action: GithubAction::ClientId { id, clear },
        }) => github_client_id(id.as_deref(), clear),
        Some(Command::Chat {
            action:
                ChatAction::New {
                    workspace,
                    issue,
                    home,
                    daemon,
                    prompt,
                },
        }) => match (workspace, issue, home, daemon, prompt) {
            (_, _, Some(machine), Some(daemon), Some(prompt)) => {
                chat_new_home(daemon, machine, prompt).await
            }
            (Some(workspace), issue, None, None, Some(prompt)) => {
                let issue = issue.map(|issue| issue.to_string());
                let body = serde_json::json!({"workspace": workspace, "prompt": prompt,
                                              "issue": issue});
                hub_post("/api/delegated/threads", &body)
            }
            (Some(workspace), Some(issue), ..) => chat_new(&workspace, &issue).await,
            _ => {
                eprintln!("yantra: chat new takes a workspace with --issue or --prompt, or --home");
                ExitCode::FAILURE
            }
        },
        Some(Command::Chat {
            action: ChatAction::Send { thread, prompt },
        }) => hub_post(
            &format!(
                "/api/delegated/threads/{}/prompt",
                passkey::segment(&thread)
            ),
            &serde_json::json!({"prompt": prompt}),
        ),
        Some(Command::Chat {
            action: ChatAction::Stop { thread },
        }) => hub_call(
            "POST",
            &format!("/api/delegated/threads/{}/stop", passkey::segment(&thread)),
            passkey::delegated,
        ),
        Some(Command::Chat {
            action: ChatAction::Ls { workspace },
        }) => chat_ls(&workspace).await,
        Some(Command::Chat {
            action:
                ChatAction::Rm {
                    workspace,
                    thread,
                    yes,
                    daemon,
                },
        }) => chat_rm(&workspace, &thread, yes, daemon).await,
        Some(Command::Chat {
            action: ChatAction::Terminal { workspace, thread },
        }) => chat_terminal(&workspace, &thread).await,
        Some(Command::Commit {
            workspace,
            thread,
            message,
            draft,
        }) => commit_thread(&workspace, &thread, message.as_deref(), draft).await,
        Some(Command::Push { workspace, thread }) => push_thread(&workspace, &thread).await,
        Some(Command::Pr {
            action:
                PrAction::Open {
                    workspace,
                    thread,
                    title,
                    body,
                },
        }) => pr_open(&workspace, &thread, title.as_deref(), body.as_deref()).await,
        Some(Command::Pr {
            action:
                PrAction::Merge {
                    workspace,
                    thread,
                    yes,
                },
        }) => pr_merge(&workspace, &thread, yes).await,
        Some(Command::History {
            action: HistoryAction::Stage,
        }) => history_stage(),
        Some(Command::History {
            action:
                HistoryAction::Extract {
                    decision: Decision::SessionState,
                    out,
                    folder,
                },
        }) => history_extract(&folder, &out),
        Some(Command::Doctor { machine, json }) => doctor(machine.as_deref(), json).await,
        Some(Command::Jobs { json }) => jobs::run(json).await,
        Some(Command::FixTerminfo { machine }) => fix_terminfo(&machine).await,
        Some(Command::ForgetHostKey { machine }) => forget_host_key(&machine).await,
        Some(Command::SshIdentity {
            machine: Some(machine),
            user: Some(user),
        }) => ssh_join(&machine, &user),
        Some(Command::SshIdentity { .. }) => ssh_identity(),
        Some(Command::JoinScript) => join_script().await,
        Some(Command::About) => about(),
        Some(Command::Update {
            check: true,
            channel,
        }) => {
            let channel =
                match channel.map_or_else(|| update::channel(Path::new(update::CHANNEL)), Ok) {
                    Ok(channel) => channel,
                    Err(err) => {
                        report_error(&err);
                        return ExitCode::FAILURE;
                    }
                };
            update_check_with(&Github::default(), channel, github::from_env().as_ref()).await
        }
        Some(Command::Update {
            check: false,
            channel,
        }) => update_apply(channel).await,
        Some(Command::Mcp { daemon }) => serve_mcp(daemon).await,
        Some(Command::Passkey { action }) => passkey_command(&action),
        Some(Command::Session {
            action: SessionAction::Revoke { id },
        }) => hub_call(
            "DELETE",
            &format!("/api/sessions/{}", passkey::segment(&id)),
            |_| Ok(format!("signed out session {id}")),
        ),
        Some(Command::Session {
            action: SessionAction::Read { name },
        }) => hub_call(
            "POST",
            &format!("/api/sessions/read/{}", passkey::segment(&name)),
            passkey::read_only,
        ),
        Some(Command::Delegation {
            action: DelegationAction::List,
        }) => hub_call("GET", "/api/delegations", passkey::delegations),
        Some(Command::Delegation {
            action: DelegationAction::Revoke { account },
        }) => hub_call(
            "DELETE",
            &format!("/api/delegations/{}", passkey::segment(&account)),
            |_| {
                Ok(format!(
                    "revoked the delegation of {account}: its turns stop and its threads stay"
                ))
            },
        ),
        Some(Command::Room {
            action: RoomAction::Resume { room, daemon },
        }) => room_resume(room, daemon).await,
        Some(Command::Room {
            action: RoomAction::Post { room, text, daemon },
        }) => room_post(room, text, daemon).await,
        Some(Command::Room {
            action:
                RoomAction::New {
                    room,
                    workspace,
                    brief,
                    base,
                    daemon,
                },
        }) => {
            let said = format!("room {room} made in workspace {workspace}");
            let name = room.clone();
            room_verb(
                "new",
                Some(&name),
                move || {
                    mcp::create(
                        &daemon,
                        &room,
                        &workspace,
                        brief.as_deref(),
                        base.as_deref(),
                    )
                },
                |_| println!("{said}"),
            )
            .await
        }
        Some(Command::Room {
            action: RoomAction::Ls { daemon },
        }) => {
            room_verb(
                "ls",
                None,
                move || mcp::list(&daemon),
                |rooms| {
                    print!("{}", room_table(rooms));
                },
            )
            .await
        }
        Some(Command::Room {
            action: RoomAction::Show { room, daemon },
        }) => {
            let name = room.clone();
            room_verb(
                "show",
                Some(&name),
                move || mcp::show(&daemon, &room),
                |view| print!("{}", room_view(view)),
            )
            .await
        }
        Some(Command::Room {
            action:
                RoomAction::Edit {
                    room,
                    brief,
                    daemon,
                },
        }) => {
            let name = room.clone();
            room_verb(
                "edit",
                Some(&name),
                move || mcp::edit(&daemon, &room, &brief),
                |_| println!("room {name}: brief saved"),
            )
            .await
        }
        Some(Command::Room {
            action: RoomAction::Rm { room, daemon },
        }) => {
            let name = room.clone();
            room_verb(
                "rm",
                Some(&name),
                move || mcp::remove(&daemon, &room),
                |answer| match answer["removed"].as_bool() {
                    Some(false) => println!("room {name} was already gone"),
                    _ => println!("room {name} removed"),
                },
            )
            .await
        }
        Some(Command::Layout {
            action: LayoutAction::Show,
        }) => layout_show(),
        Some(Command::Layout {
            action: LayoutAction::Set { file },
        }) => layout_set(&file),
        Some(Command::Why {
            workspace,
            repo,
            path,
            daemon,
        }) => why(workspace, repo.or(path), daemon).await,
        Some(Command::Dash { daemon, view_only }) => {
            if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
                eprintln!("yantra: dash needs a terminal on stdin and stdout");
                return ExitCode::FAILURE;
            }
            dash::run(daemon, view_only).await
        }
        // clap would make a bare `yantra` an error exiting 2. It printed help
        // and exited 0 before this crate had a parser, and that is the contract.
        None => match Cli::command().print_help() {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("yantra: {err}");
                ExitCode::FAILURE
            }
        },
    }
}

/// A file that is not a layout prints the default, as yantrad serves it.
fn layout_show() -> ExitCode {
    let shown = match layout::read() {
        Err(layout::Error::Corrupt(reason)) => {
            eprintln!("yantra: dashboard.json is not a layout ({reason}), so this is the default");
            Ok(layout::Layout::default())
        }
        read => read,
    };
    match shown {
        Ok(shown) => {
            // A plain struct always serialises.
            println!(
                "{}",
                serde_json::to_string_pretty(&shown).unwrap_or_default()
            );
            ExitCode::SUCCESS
        }
        Err(err) => {
            report_error(&err);
            ExitCode::FAILURE
        }
    }
}

fn layout_set(file: &Path) -> ExitCode {
    let bytes = if file == Path::new("-") {
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(&mut std::io::stdin(), &mut bytes).map(|_| bytes)
    } else {
        std::fs::read(file)
    };
    let saved = match bytes {
        Ok(bytes) => layout::Layout::parse(&bytes).and_then(|sent| layout::replace(&sent)),
        Err(err) => {
            report_error(&err);
            return ExitCode::FAILURE;
        }
    };
    match saved {
        Ok(saved) => {
            println!("saved the layout at rev {}", saved.rev);
            ExitCode::SUCCESS
        }
        Err(err) => {
            report_error(&err);
            if matches!(err, layout::Error::Stale(_)) {
                eprintln!("\x20 note: `yantra layout show` prints the current layout to edit.");
            }
            ExitCode::FAILURE
        }
    }
}

/// Exits 0 when stdin ends, which is how an MCP client closes the server.
async fn serve_mcp(daemon: Option<String>) -> ExitCode {
    let served = tokio::task::spawn_blocking(move || {
        mcp::serve(
            daemon.as_deref(),
            std::io::stdin().lock(),
            std::io::stdout().lock(),
        )
    })
    .await;
    match served {
        Ok(Ok(())) => ExitCode::SUCCESS,
        Ok(Err(error)) => {
            eprintln!("yantra mcp: {error}");
            ExitCode::FAILURE
        }
        Err(error) => {
            eprintln!("yantra mcp: {error}");
            ExitCode::FAILURE
        }
    }
}

/// One request on the hub's socket, and what `done` makes of its body.
fn hub_call(
    method: &str,
    path: &str,
    done: impl FnOnce(&str) -> Result<String, String>,
) -> ExitCode {
    said(passkey::call(Path::new(passkey::SOCKET), method, path).and_then(|body| done(&body)))
}

/// A delegate's prompt on the hub's socket, and the thread it reached.
fn hub_post(path: &str, body: &serde_json::Value) -> ExitCode {
    let sent = passkey::post(Path::new(passkey::SOCKET), path, body);
    said(sent.and_then(|body| passkey::delegated(&body)))
}

fn said(answer: Result<String, String>) -> ExitCode {
    match answer {
        Ok(said) => {
            println!("{}", said.trim_end());
            ExitCode::SUCCESS
        }
        Err(said) => {
            eprintln!("yantra: {said}");
            ExitCode::FAILURE
        }
    }
}

fn passkey_command(action: &PasskeyAction) -> ExitCode {
    match action {
        PasskeyAction::Code => hub_call("POST", "/api/passkey/code", |body| {
            let code: serde_json::Value = serde_json::from_str(body)
                .map_err(|error| format!("yantrad sent no code: {error}"))?;
            Ok(format!(
                "{}\nOpen the dashboard on the device, choose Set up this device, and type this code within 10 minutes. It works once.",
                code["code"].as_str().unwrap_or_default()
            ))
        }),
        PasskeyAction::List => hub_call("GET", "/api/passkey", passkey::listed),
        PasskeyAction::Remove { name } => hub_call(
            "DELETE",
            &format!("/api/passkey/{}", passkey::segment(name)),
            |_| {
                Ok(format!(
                    "removed the passkey {name} and signed out its devices"
                ))
            },
        ),
    }
}

async fn room_resume(name: String, daemon: String) -> ExitCode {
    if !yantra_multiplayer::room::valid_name(&name) {
        eprintln!("yantra: {}", yantra_multiplayer::room::Error::BadName(name));
        return ExitCode::FAILURE;
    }
    let room = name.clone();
    match tokio::task::spawn_blocking(move || mcp::resume(&daemon, &room)).await {
        Ok(Ok(())) => {
            println!("room {name} resumed");
            ExitCode::SUCCESS
        }
        Ok(Err(said)) => {
            eprintln!("yantra: {said}");
            ExitCode::FAILURE
        }
        Err(error) => {
            eprintln!("yantra room resume: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn room_post(name: String, text: String, daemon: String) -> ExitCode {
    if !yantra_multiplayer::room::valid_name(&name) {
        eprintln!("yantra: {}", yantra_multiplayer::room::Error::BadName(name));
        return ExitCode::FAILURE;
    }
    let room = name.clone();
    match tokio::task::spawn_blocking(move || mcp::post_message(&daemon, &room, &text)).await {
        Ok(Ok(said)) => {
            let delivered = serde_json::from_str::<serde_json::Value>(&said)
                .ok()
                .and_then(|answer| answer["delivered"].as_u64());
            match delivered {
                Some(delivered) => println!("posted to room {name}: {delivered} members see it"),
                None => println!("posted to room {name}"),
            }
            ExitCode::SUCCESS
        }
        Ok(Err(said)) => {
            eprintln!("yantra: {said}");
            ExitCode::FAILURE
        }
        Err(error) => {
            eprintln!("yantra room post: {error}");
            ExitCode::FAILURE
        }
    }
}

/// `room new`, `ls`, `show`, `edit` and `rm`: refuses a bad name before the
/// daemon is asked, as `room resume` does, and hands the answer to `done`.
async fn room_verb(
    verb: &str,
    name: Option<&str>,
    call: impl FnOnce() -> Result<String, String> + Send + 'static,
    done: impl FnOnce(&serde_json::Value),
) -> ExitCode {
    if let Some(name) = name
        && !yantra_multiplayer::room::valid_name(name)
    {
        eprintln!(
            "yantra: {}",
            yantra_multiplayer::room::Error::BadName(name.to_owned())
        );
        return ExitCode::FAILURE;
    }
    match tokio::task::spawn_blocking(call).await {
        Ok(Ok(said)) => {
            done(&serde_json::from_str(&said).unwrap_or_default());
            ExitCode::SUCCESS
        }
        Ok(Err(said)) => {
            eprintln!("yantra: {said}");
            ExitCode::FAILURE
        }
        Err(error) => {
            eprintln!("yantra room {verb}: {error}");
            ExitCode::FAILURE
        }
    }
}

/// One line per room. A room with no workspace is one an agent made.
fn room_table(rooms: &serde_json::Value) -> String {
    let rooms = rooms.as_array().map(Vec::as_slice).unwrap_or_default();
    if rooms.is_empty() {
        return "no rooms\n".to_owned();
    }
    rooms
        .iter()
        .map(|room| {
            format!(
                "{:<32}  {:<20}  {} members  {} messages  {}/{}{}\n",
                room["name"].as_str().unwrap_or_default(),
                room["workspace"].as_str().unwrap_or("(made by an agent)"),
                room["members"],
                room["messages"],
                room["spent"],
                room["budget"],
                if room["paused"] == true {
                    "  paused"
                } else {
                    ""
                },
            )
        })
        .collect()
}

/// The summary, then each message as `seq from: text`.
fn room_view(room: &serde_json::Value) -> String {
    let field = |key: &str| room[key].as_str().map(terminal_safe);
    let mut out = format!(
        "room {}\nworkspace {}\n",
        field("name").unwrap_or_default(),
        field("workspace").unwrap_or_else(|| "(made by an agent)".to_owned()),
    );
    if let Some(base) = field("base") {
        out.push_str(&format!("base {base}\n"));
    }
    if let Some(brief) = field("brief") {
        out.push_str(&format!("brief {brief}\n"));
    }
    for message in room["log"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
    {
        out.push_str(&format!(
            "{:>4} {}: {}\n",
            message["seq"].as_u64().unwrap_or_default(),
            terminal_safe(message["from"].as_str().unwrap_or_default()),
            terminal_safe(message["text"].as_str().unwrap_or_default()),
        ));
    }
    out
}

/// A message is another agent's text, so no escape sequence reaches the terminal.
fn terminal_safe(text: &str) -> String {
    text.chars()
        .map(|c| {
            if c.is_control() && c != '\n' {
                '\u{fffd}'
            } else {
                c
            }
        })
        .collect()
}

async fn why(name: Option<String>, wanted: Option<placement::Wanted>, daemon: String) -> ExitCode {
    let workspace = name.map(|name| workspace::load(&name));
    let find = placement::find();
    match why::why(workspace, wanted, workspace::list, daemon, &find).await {
        Ok(report) => {
            print!("{}", report.text);
            if report.placed {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Err(err) => {
            report_error(&err);
            ExitCode::FAILURE
        }
    }
}

async fn up(name: &str, agent: Option<AgentArg>) -> ExitCode {
    let agent = agent.map(|AgentArg::Claude| up::Agent::Claude);
    match up::up(name, &local_term(), agent).await {
        Ok(report) => {
            let session = report.opened.session();
            let verb = if report.opened.was_created() {
                "opened"
            } else {
                "attached to"
            };
            let machine = &report.workspace.machine;
            println!("{verb} {} on {machine}", report.workspace.name);
            if let Some(launch) = &report.launched {
                println!("  agent:  claude, session {}", launch.session_id);
            } else if agent.is_some() {
                println!("  agent:  already running in that session, left alone");
            }
            println!(
                "  attach: {}",
                attach_hint(
                    machine,
                    &report.tmux.command(),
                    &session.name,
                    report.term.term()
                )
            );
            if let Chosen::Substituted { wanted } = &report.term {
                println!("{}", downgrade_notice(machine, wanted));
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            report_error(&err);
            if matches!(err, up::Error::Agent(agent::Error::NotLoggedIn { .. })) {
                eprintln!("{KEYCHAIN_NOTE}");
            }
            ExitCode::FAILURE
        }
    }
}

async fn resume(name: &str) -> ExitCode {
    match resume::resume(name, &local_term()).await {
        Ok(report) => {
            let machine = &report.workspace.machine;
            match &report.outcome {
                resume::Outcome::Resumed(launch) => {
                    println!("resumed {} on {machine}", report.workspace.name);
                    println!(
                        "  agent:  claude, session {}, continuing the last conversation in {}",
                        launch.session_id,
                        report.workspace.repo.display()
                    );
                }
                // Not an error: an agent that is already working is the state
                // the user was asking for, and starting a second is the bug.
                resume::Outcome::AlreadyRunning => println!(
                    "{} on {machine} already has an agent running, left alone",
                    report.workspace.name
                ),
            }
            println!(
                "  attach: {}",
                attach_hint(
                    machine,
                    &report.tmux.command(),
                    &report.workspace.name,
                    report.term.term()
                )
            );
            if let Chosen::Substituted { wanted } = &report.term {
                println!("{}", downgrade_notice(machine, wanted));
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            report_error(&err);
            match err {
                resume::Error::AwaitingTrust { .. } => eprintln!("{}", trust_note(name)),
                resume::Error::NoAgent { .. } => eprintln!("{}", no_agent_note(name)),
                resume::Error::Agent(agent::Error::NotLoggedIn { .. }) => {
                    eprintln!("{KEYCHAIN_NOTE}");
                }
                _ => {}
            }
            ExitCode::FAILURE
        }
    }
}

/// I-44, in the one place someone meets it. Without this the message reads as
/// nonsense on a Mac where `claude` works perfectly in a terminal — which is
/// every Mac, because the keychain is reachable there and not over ssh.
///
/// It no longer suggests `ssh <machine> claude auth status`: since ADR-0018 §5
/// that is the one process whose answer is known to be wrong, and sending
/// someone to reproduce a false negative is worse than saying nothing.
const KEYCHAIN_NOTE: &str = "\
\x20 note: on macOS the agent's token lives in the login keychain, and only a
        process the login session forked can read it. yantra asks inside that
        machine's tmux server for that reason, so this answer means the server
        itself was started without the keychain — over ssh, most likely. start
        one from a login session on that machine and try again.";

async fn show_logs(name: &str, lines: usize) -> ExitCode {
    match logs::logs(name, lines, 0).await {
        Ok(transcript) => {
            print!("{}", render_logs(&transcript));
            ExitCode::SUCCESS
        }
        Err(err) => {
            report_error(&err);
            if matches!(
                err,
                logs::Error::NoTranscript { .. } | logs::Error::NoTurnYet { .. }
            ) {
                eprintln!("{}", transcript_note(name));
            }
            ExitCode::FAILURE
        }
    }
}

/// I-49: an agent that was launched and never spoken to has no transcript, and
/// one still at the trust prompt never got that far — two states this error
/// cannot tell apart, and `status` can.
fn transcript_note(workspace: &str) -> String {
    format!(
        "\x20 note: a fresh agent has none yet, and one waiting at claude's trust prompt\n\
         \x20       never gets that far. which of those it is:\n\
         \x20         yantra status {workspace}"
    )
}

fn render_logs(transcript: &logs::Transcript) -> String {
    let mut out = format!(
        "transcript: {}\nlast write: {}\n\n",
        transcript.path,
        ago(transcript.idle_for())
    );
    if transcript.entries.is_empty() {
        out.push_str("nothing has been said in this session yet\n");
        return out;
    }

    for entry in &transcript.entries {
        let who = match entry.who {
            logs::Who::User => "you",
            logs::Who::Assistant => "claude",
        };
        out.push_str(&format!(
            "{:<9}  {who:<6}  ",
            time_of_day(entry.at.as_deref())
        ));
        // Continuations line up under the first line rather than under the
        // clock, so a wrapped paragraph still reads as one turn.
        out.push_str(&entry.text.replace('\n', "\n                   "));
        out.push('\n');
        // One line per call, because a target is a sentence and a comma-joined
        // list of them reads as neither.
        for call in &entry.tools {
            out.push_str(&format!("                   tool: {}", call.name));
            if let Some(target) = &call.target {
                out.push_str(&format!(" {}", target.replace('\n', " ")));
            }
            out.push('\n');
        }
    }
    out
}

/// The clock part of an ISO-8601 instant, labelled `Z`: the transcript is
/// written in UTC on the agent's machine, and an unlabelled `21:52:48` reads as
/// the reader's own clock while being hours from it.
///
/// The label is appended rather than sliced, because the zone designator sits
/// after a fractional-second field that is present or absent at the writer's
/// discretion. `get` rather than a slice because the field is someone else's
/// and a short string must not take the process down.
fn time_of_day(at: Option<&str>) -> String {
    at.and_then(|at| at.get(11..19))
        .map(|clock| format!("{clock}Z"))
        .unwrap_or_default()
}

fn ago(seconds: i64) -> String {
    match seconds {
        s if s < 60 => format!("{s}s ago"),
        s if s < 3600 => format!("{}m ago", s / 60),
        s if s < 86_400 => format!("{}h ago", s / 3600),
        s => format!("{}d ago", s / 86_400),
    }
}

/// Exit 0 whenever the transcript was read, including for a session that has
/// spent nothing — unlike `status`, this reports a measurement rather than a
/// state, and zero is one.
async fn show_tokens(name: &str) -> ExitCode {
    match tokens::tokens(name, None).await {
        Ok(spend) => {
            print!("{}", render_tokens(&spend));
            ExitCode::SUCCESS
        }
        Err(err) => {
            report_error(&err);
            if matches!(
                err,
                logs::Error::NoTranscript { .. } | logs::Error::NoTurnYet { .. }
            ) {
                eprintln!("{}", transcript_note(name));
            }
            ExitCode::FAILURE
        }
    }
}

/// The four counts do not add up to a fifth — they are not the same unit of
/// anything — so the only figure that adds them is money, and it is the last
/// line because it is what the question was. **The date it was priced at is on
/// that line with it** (Y-182): a table written down in a binary reports wrong
/// money the day a price changes and says nothing while it does, and a visible
/// date is what the owner chose instead of silence.
fn render_tokens(spend: &tokens::Spend) -> String {
    let total = spend.total();
    let rows = [
        ("input", total.input),
        ("output", total.output),
        ("cache write", total.cache_write),
        ("cache read", total.cache_read),
    ];
    let counts: Vec<String> = rows.iter().map(|(_, count)| thousands(*count)).collect();
    let width = counts.iter().map(String::len).max().unwrap_or(0);

    let mut out = format!("transcript: {}\n\n", spend.path);
    for ((label, _), count) in rows.iter().zip(&counts) {
        out.push_str(&format!("  {label:<12}  {count:>width$}\n"));
    }
    if total.responses == 0 {
        out.push_str("\nthis session has spent nothing yet\n");
        return out;
    }

    // Fast mode is billed at twice base input and twice output, and the table
    // carries neither — so nothing here is priced, per model or in total.
    let priced = spend.fast == 0;
    let name = spend.by_model.keys().map(String::len).max().unwrap_or(0);
    // `None` until something is priced: a sum over nothing is `0.0`, and
    // `$0.00` for a session this table priced none of is a figure a reader
    // would act on (R-23). Found by Y-199, which publishes the same numbers.
    let mut charged: Option<f64> = None;
    let mut unpriced = Vec::new();
    out.push('\n');
    for (model, counts) in &spend.by_model {
        let cost = priced
            .then(|| price::rate(model))
            .flatten()
            .map(|rate| rate.charge(counts));
        match cost {
            Some(cost) => charged = Some(charged.unwrap_or(0.0) + cost),
            None => unpriced.push(model.as_str()),
        }
        out.push_str(&format!(
            "  {model:<name$}  {responses:>4} response{plural}  {cost:>7}\n",
            responses = counts.responses,
            plural = if counts.responses == 1 { " " } else { "s" },
            cost = cost.map_or_else(|| "—".to_owned(), money),
        ));
    }

    if !priced {
        out.push_str(&format!(
            "\nno cost: {} response{} ran in fast mode, which is billed at a rate\n\
             this price table does not carry\n",
            spend.fast,
            if spend.fast == 1 { "" } else { "s" }
        ));
        return out;
    }

    let Some(charged) = charged else {
        out.push_str(
            "\nno cost: the price table carries none of the models above, so there\n\
             is no figure to give\n",
        );
        return out;
    };

    out.push_str(&format!(
        "\n{} at prices of {}\n",
        money(charged),
        price::AS_OF
    ));
    for model in unpriced {
        out.push_str(&format!(
            "{model} is not in that table, so its tokens are not in that figure\n"
        ));
    }
    out
}

/// Under a cent is not nothing, and `$0.00` would say it was.
fn money(amount: f64) -> String {
    if amount > 0.0 && amount < 0.005 {
        "<$0.01".to_owned()
    } else {
        format!("${amount:.2}")
    }
}

/// Every figure here runs to six or seven digits, and unseparated they cannot
/// be compared at a glance — which is the only thing anyone does with them.
fn thousands(count: u64) -> String {
    let digits = count.to_string();
    let mut out = String::new();
    for (at, digit) in digits.chars().enumerate() {
        if at > 0 && (digits.len() - at).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

async fn show_status(name: &str) -> ExitCode {
    match yantra_core::status::status(name).await {
        Ok(report) => {
            println!("{} on {}", report.workspace.name, report.workspace.machine);
            println!("  state:  {}", describe(&report.verdict));
            if let Some(agent) = &report.agent {
                println!(
                    "  agent:  claude, session {}, pid {}",
                    agent.session_id, agent.pid
                );
            }
            if report.verdict == Verdict::AwaitingTrust {
                println!("{}", trust_note(&report.workspace.name));
            }
            // Non-zero when nothing is running, so `yantra status x && …` means
            // what it looks like it means in a shell.
            if report.verdict.is_running() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Err(err) => {
            report_error(&err);
            ExitCode::FAILURE
        }
    }
}

/// `status` and `logs` match a workspace's repo against the absolute path an
/// agent reports, so the machine completes a `~/…` before it is written. Any
/// other repo asks no machine.
async fn repo_on(machine: &str, repo: &Path) -> Result<PathBuf, probe::Error> {
    match repo.to_str() {
        Some(text) => probe::expand(machine, text).await.map(PathBuf::from),
        None => Ok(repo.to_owned()),
    }
}

/// The machine is asked only for a `~/…` repo ([`repo_on`]). Any other repo is
/// one small file, written with the fleet asleep: `up` is what discovers
/// whether `machine` and `repo` were right, on the far side and before a
/// session exists (Y-081).
async fn new(name: &str, machine: &str, repo: &Path, startup: Option<&str>) -> ExitCode {
    let repo = match repo_on(machine, repo).await {
        Ok(repo) => repo,
        Err(err) => {
            report_error(&err);
            return ExitCode::FAILURE;
        }
    };
    match yantra_core::workspace::create(name, machine, &repo, startup) {
        Ok(workspace) => {
            println!("created {} on {}", workspace.name, workspace.machine);
            println!("  repo:   {}", workspace.repo.display());
            if let Some(startup) = &workspace.startup {
                println!("  startup: {startup}");
            }
            println!("  next:   yantra up {} --agent claude", workspace.name);
            ExitCode::SUCCESS
        }
        Err(err) => {
            report_error(&err);
            ExitCode::FAILURE
        }
    }
}

async fn edit(name: &str, mut changes: workspace::Changes) -> ExitCode {
    // The machine the edit names is the one the repo will be on. A workspace
    // that will not load has none, and `edit::edit` reports that file.
    if let Some(repo) = &changes.repo
        && let Some(machine) = changes
            .machine
            .clone()
            .or_else(|| Some(workspace::load(name).ok()?.machine))
    {
        match repo_on(&machine, repo).await {
            Ok(repo) => changes.repo = Some(repo),
            Err(err) => {
                report_error(&err);
                return ExitCode::FAILURE;
            }
        }
    }
    match yantra_core::edit::edit(name, &changes).await {
        Ok(edited) => {
            let workspace = &edited.workspace;
            if edited.changed {
                println!("edited {} on {}", workspace.name, workspace.machine);
            } else {
                println!(
                    "{} on {} already reads that way",
                    workspace.name, workspace.machine
                );
            }
            println!("  repo:   {}", workspace.repo.display());
            match &workspace.startup {
                Some(startup) => println!("  startup: {startup}"),
                None => println!("  startup: none, so the session opens a shell"),
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            report_error(&err);
            ExitCode::FAILURE
        }
    }
}

/// The one write that does not compose the file
/// ([ADR-0020](../../docs/adr/0020-a-raw-write-only-from-broken-to-valid.md)).
/// It exists so the terminal is not second-class: `$EDITOR` repairs the file
/// too and says nothing about whether the repair worked, while this refuses
/// bytes that still will not load and names the next error.
///
/// The read half is `cat`. Every refusal already prints the path, and `yantra
/// ls workspaces` prints it under the table for the file that did not load.
fn repair(name: &str) -> ExitCode {
    let mut text = String::new();
    if let Err(err) = std::io::Read::read_to_string(&mut std::io::stdin(), &mut text) {
        report_error(&err);
        return ExitCode::FAILURE;
    }

    match workspace::repair(name, &text) {
        Ok(workspace) => {
            println!("repaired {} on {}", workspace.name, workspace.machine);
            println!("  repo:   {}", workspace.repo.display());
            match &workspace.startup {
                Some(startup) => println!("  startup: {startup}"),
                None => println!("  startup: none, so the session opens a shell"),
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            report_error(&err);
            ExitCode::FAILURE
        }
    }
}

async fn down(name: &str) -> ExitCode {
    match yantra_core::down::down(name).await {
        Ok(report) => {
            let machine = &report.workspace.machine;
            if report.stopped {
                println!("stopped {} on {machine}", report.workspace.name);
                // What it was doing when it was stopped, which is only knowable
                // before the session is destroyed and is gone by now. Absent for
                // a session that held no agent, which has no ending to report.
                if let Some(ending) = &report.ending {
                    println!("  agent:  {}", describe(ending));
                }
            } else {
                println!("{} was not running on {machine}", report.workspace.name);
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            report_error(&err);
            ExitCode::FAILURE
        }
    }
}

fn describe(verdict: &Verdict) -> String {
    match verdict {
        Verdict::NoSession => "no session on that machine".to_owned(),
        Verdict::Running => "running".to_owned(),
        Verdict::Finished => "finished (exit 0)".to_owned(),
        Verdict::Stopped => "stopped cleanly (exit 143)".to_owned(),
        Verdict::Crashed { status } => format!("crashed (exit {status})"),
        Verdict::Killed { signal } => {
            format!("killed by SIG{signal}, so it ran no shutdown of its own")
        }
        Verdict::AwaitingTrust => {
            "waiting at claude's trust prompt, so it has done nothing yet".to_owned()
        }
        Verdict::NoAgent => "no agent — the session was opened as a shell".to_owned(),
        Verdict::Unclear { because } => format!("unclear — {because}"),
    }
}

/// `resume` will not start a first agent, because that is `up --agent` and the
/// session already holds a shell someone may be working in.
fn no_agent_note(workspace: &str) -> String {
    format!(
        "\x20 note: resume continues a conversation, and this session never had one.\n\
         \x20       to start an agent in it:\n\
         \x20         yantra up {workspace} --agent claude"
    )
}

/// I-49 at the one place someone meets it. The state is only legible if it says
/// who has to act, and ADR-0011 means that is never Yantra: it sends the agent no
/// input, so the dialog is answered by a person or not at all.
fn trust_note(workspace: &str) -> String {
    format!(
        "\x20 note: the first run in a directory asks whether you trust it, and the agent\n\
         \x20       does nothing at all until a human answers — yantra never answers it\n\
         \x20       for you. this prints the command that attaches:\n\
         \x20         yantra up {workspace}\n\
         \x20       then choose `Yes, I trust this folder`."
    )
}

/// The terminal the user is sitting at. Unset under cron and in CI, which is
/// not an error — it is the same case as a terminal the far side never heard of.
fn local_term() -> String {
    std::env::var("TERM").unwrap_or_else(|_| terminfo::FALLBACK.to_owned())
}

/// Names the loss and the one command that ends it. Printing a shell pipeline
/// to paste would work too; this way the error handling is Yantra's.
fn downgrade_notice(machine: &str, wanted: &str) -> String {
    format!(
        "  note: {machine} has no `{wanted}`, so the attach above uses `{}`.\n\
         \x20       colour depth and styled underlines are what that costs.\n\
         \x20       fix it once with: yantra fix-terminfo {machine}",
        terminfo::FALLBACK
    )
}

/// The one command that proves a topic, a token and egress from a box with no
/// screen, so every refusal names the variable that would change it — and the
/// token is never one of the things printed (§B4).
async fn publish(message: notify::Message) -> ExitCode {
    let Some(relay) = notify::from_env() else {
        eprintln!("yantra: no relay is configured, so there is nowhere to publish to");
        eprintln!("{}", relay_note());
        return ExitCode::FAILURE;
    };
    match notify::post(&relay, message).await {
        Ok(()) => {
            println!("published");
            ExitCode::SUCCESS
        }
        Err(err) => {
            report_error(&err);
            if matches!(err, notify::Error::Refused { status: 401 | 403 })
                && std::env::var_os(notify::RELAY_TOKEN).is_none()
            {
                eprintln!("{}", token_note());
            }
            ExitCode::FAILURE
        }
    }
}

/// The write half of the relay, and the dashboard's `/settings` on a keyboard
/// ([ADR-0021](../../../docs/adr/0021-the-relay-is-written-to-an-environment-file.md)).
///
/// **It sends after it writes**, because a relay written down and never reached
/// is the failure this box has no screen to show. Both halves are reported: a
/// message that did not arrive does not un-write the file.
///
/// The URL and the token are arguments, so `ps` and the shell's history see
/// them — ADR-0021 names that as the cost of a verb, and the browser's form is
/// the way that avoids it.
async fn relay(url: &str, token: Option<&str>) -> ExitCode {
    let path = std::path::Path::new(notify::RELAY_FILE);
    if let Err(err) = notify::write_relay(path, url, token) {
        report_error(&err);
        return ExitCode::FAILURE;
    }
    println!("wrote the relay to {}", notify::RELAY_FILE);
    println!("  note: yantrad reads that file when systemd starts it —");
    println!("        `sudo systemctl restart yantrad` for this to reach the daemon.");

    match notify::post(
        &notify::Relay::new(url.to_owned(), token.map(str::to_owned)),
        notify::test_message(),
    )
    .await
    {
        Ok(()) => {
            println!("published a test message");
            ExitCode::SUCCESS
        }
        Err(err) => {
            report_error(&err);
            if matches!(err, notify::Error::Refused { status: 401 | 403 }) && token.is_none() {
                eprintln!(
                    "\x20 note: that topic wants credentials — pass --token to write one down."
                );
            }
            ExitCode::FAILURE
        }
    }
}

fn relay_note() -> String {
    format!(
        "\x20 note: the topic is the address, so publishing needs one:\n\
         \x20         {}=https://ntfy.sh/<topic> yantra notify 'hello'\n\
         \x20       on the public server that topic is the only password there is,\n\
         \x20       so make it one nobody guesses — or point this at your own ntfy.",
        notify::RELAY_URL
    )
}

/// A protected topic answers the same way a wrong one does, and the difference
/// between them is a variable that is not set.
fn token_note() -> String {
    format!(
        "\x20 note: that topic wants credentials and {} is not set.\n\
         \x20       it is read from the environment and nowhere else — yantra never\n\
         \x20       writes it to a file, a log or the API.",
        notify::RELAY_TOKEN
    )
}

async fn fix_terminfo(machine: &str) -> ExitCode {
    let term = local_term();
    match terminfo::install_on(machine, &term).await {
        Ok(installed) => {
            println!("installed {} on {machine}", installed.term);
            // `tic` accepts entries it is unhappy about, and the machines here
            // are ten ncurses releases apart, so what it said is worth showing.
            if !installed.warnings.is_empty() {
                println!("  tic said: {}", installed.warnings);
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            report_error(&err);
            ExitCode::FAILURE
        }
    }
}

/// Y-621: the fix the dashboard names for a changed host key. Only a person
/// can tell a reinstall from an attack, so the dashboard never runs it.
async fn forget_host_key(machine: &str) -> ExitCode {
    let Some(target) = yantra_core::ssh::machine_at(machine) else {
        eprintln!("yantra: could not determine a directory for ssh state");
        return ExitCode::FAILURE;
    };
    match target.forget_host_key().await {
        Ok(true) => {
            println!(
                "forgot the host key recorded for {machine}; the next check records the new one"
            );
            ExitCode::SUCCESS
        }
        Ok(false) => {
            println!("no host key was recorded for {machine}, so nothing changed");
            ExitCode::SUCCESS
        }
        Err(err) => {
            report_error(&err);
            ExitCode::FAILURE
        }
    }
}

/// `POST /api/join`'s half, for a machine whose account is typed rather than
/// reported (ADR-0029). The daemon names the machine from the caller; here the
/// person at this terminal names it.
fn ssh_join(machine: &str, user: &str) -> ExitCode {
    match identity::join(machine, user) {
        Ok(joined) => {
            if joined.generated {
                println!("key:    {}, generated", joined.key.display());
            }
            let config = joined.config.display();
            if joined.kept {
                println!("config: {config} already names {machine}, left as it is");
            } else {
                println!("config: {config}, a Host block added for {machine} as {user}");
            }
            println!(
                "\nplace this in ~/.ssh/authorized_keys for {user} on {machine}:\n\n  {}\n",
                joined.public_key
            );
            // ssh takes the first value it finds, so a block above this one wins.
            match joined.logs_in_as.as_deref() {
                Some(account) if account == user => ExitCode::SUCCESS,
                Some(account) => {
                    eprintln!(
                        "yantra: ssh logs in to {machine} as {account}, not {user}. A block in {config} \
                         decides that, and Yantra does not rewrite it (ADR-0009)."
                    );
                    ExitCode::FAILURE
                }
                None => {
                    eprintln!(
                        "yantra: `ssh -G {machine}` could not say which account ssh logs in as"
                    );
                    ExitCode::FAILURE
                }
            }
        }
        Err(err) => {
            report_error(&err);
            ExitCode::FAILURE
        }
    }
}

/// Said after the script, on stderr, so `> join.sh` still holds only the script.
const JOIN_SCRIPT_NO_KEY: &str = "\
yantra: this account has no ~/.ssh/id_yantra, so the script holds no key and stops when it runs.
        Run `yantra ssh-identity`, then `yantra join-script` again.";

/// `GET /join`'s bytes, made from this account's key and this machine's tailnet
/// address. Only the script goes to stdout, so `> join.sh` is the script.
async fn join_script() -> ExitCode {
    use yantra_core::inventory::{Inventory as _, Tailscale};

    let addresses = match Tailscale.addresses().await {
        Ok(addresses) => addresses,
        Err(err) => {
            report_error(&err);
            return ExitCode::FAILURE;
        }
    };
    match identity::dir()
        .map_err(Into::into)
        .and_then(|dir| join_script_in(&dir, &addresses))
    {
        Ok((script, has_key)) => {
            print!("{script}");
            if !has_key {
                eprintln!("{JOIN_SCRIPT_NO_KEY}");
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            report_error(err.as_ref());
            ExitCode::FAILURE
        }
    }
}

/// The script for the key in `dir`, and whether a key is there. It reads the
/// key and writes nothing (Y-852); only `yantra ssh-identity` makes one.
fn join_script_in(
    dir: &Path,
    addresses: &[std::net::IpAddr],
) -> Result<(String, bool), Box<dyn std::error::Error>> {
    use yantra_core::join;

    let daemon = join::daemon_address(addresses)?;
    Ok(match identity::describe_in(dir)? {
        Some(identity) => (
            join::script(daemon, &identity.public_key, None, None)?,
            true,
        ),
        None => (join::script_without_key(daemon), false),
    })
}

/// D2 §2's ssh row, the *Yantra prepares it, you finish* column, for every
/// machine a workspace names. Since ADR-0029 the first join makes the same key
/// without this verb.
fn ssh_identity() -> ExitCode {
    match identity::prepare().and_then(|prepared| Ok((identity::describe()?, prepared))) {
        Ok((described, prepared)) => {
            let key = prepared.key.display();
            if prepared.generated {
                println!("key:    {key}, generated");
            } else {
                println!("key:    {key}, already here and left alone");
            }
            // The same four fields `GET /api/ssh-identity` serves (Y-343).
            if let Some(identity) = described {
                println!("kind:   {}", identity.kind);
                println!("fpr:    {}", identity.fingerprint);
            }
            let config = prepared.config.display();
            if prepared.configured.is_empty() {
                println!("config: {config}, unchanged");
            } else {
                println!(
                    "config: {config}, a Host block added for {}",
                    prepared.configured.join(", ")
                );
            }
            if !prepared.left_alone.is_empty() {
                println!(
                    "        {} already named there, left as it is",
                    prepared.left_alone.join(", ")
                );
            }
            println!(
                "\nplace this in ~/.ssh/authorized_keys on each machine, which is your half:\n"
            );
            println!("  {}\n", prepared.public_key);
            println!("{IDENTITY_NOTE}");
            ExitCode::SUCCESS
        }
        Err(err) => {
            report_error(&err);
            ExitCode::FAILURE
        }
    }
}

/// `GET /api/about`'s three build facts. The other three — uptime, where it
/// listens, the tailnet — are a running daemon's, and this process is not one.
fn about() -> ExitCode {
    print!("{}", render_about());
    ExitCode::SUCCESS
}

fn render_about() -> String {
    format!(
        "version: {}\ntarget:  {}\nbuilt:   {}\n\nuptime, listening addresses and tailnet are the daemon's: GET /api/about\n",
        yantra_core::about::VERSION,
        yantra_core::about::TARGET,
        yantra_core::about::BUILT
    )
}

/// ADR-0027 §2's check, in-process like every other verb (ADR-0012). `main`
/// passes the grant from this shell when there is one; `None` asks anonymously.
async fn update_check_with(
    github: &Github,
    channel: update::Channel,
    token: Option<&github::Token>,
) -> ExitCode {
    match github.latest_release(channel, token).await {
        Ok(release) => {
            print!("{}", render_update(channel, &release));
            ExitCode::SUCCESS
        }
        Err(err) => {
            report_error(&err);
            ExitCode::FAILURE
        }
    }
}

/// ADR-0027 §3: the same unit the daemon's trigger starts, waited for. While
/// it runs, the unit's own progress file says how far it got (Y-612). A
/// channel is written first, because the unit takes no argument (Y-662).
async fn update_apply(channel: Option<update::Channel>) -> ExitCode {
    if let Some(channel) = channel {
        if let Err(err) = update::set_channel(Path::new(update::CHANNEL), channel) {
            report_error(&err);
            eprint!("{}", update_next(&err));
            return ExitCode::FAILURE;
        }
        eprintln!("channel: {channel}, in {}", update::CHANNEL);
    }
    let dir = Path::new(update::PROGRESS);
    let applying = update::apply();
    tokio::pin!(applying);
    let mut tick = tokio::time::interval(std::time::Duration::from_secs(1));
    let mut shown = None;
    let applied = loop {
        tokio::select! {
            applied = &mut applying => break applied,
            _ = tick.tick() => {
                // A progress file this build cannot read only costs the progress lines.
                let Ok(Some(now)) = update::progress(dir) else { continue };
                if let Some(line) = progress_line(shown.as_ref(), &now) {
                    eprintln!("{line}");
                }
                shown = Some(now);
            }
        }
    };
    match applied {
        Ok(()) => {
            println!(
                "installed the current release; yantrad and yantra-agent restarted if they were running"
            );
            ExitCode::SUCCESS
        }
        Err(err) => {
            report_error(&err);
            if let (update::Error::Failed { .. }, Ok(Some(update::Progress::Failed { said }))) =
                (&err, update::progress(dir))
            {
                eprint!("{}", render_said(&said));
            }
            eprint!("{}", update_next(&err));
            ExitCode::FAILURE
        }
    }
}

/// A line when the step changed or more bytes arrived, and none for a failure:
/// that is printed once the unit has ended.
fn progress_line(before: Option<&update::Progress>, now: &update::Progress) -> Option<String> {
    use update::Progress;
    if before == Some(now) {
        return None;
    }
    let mb = |bytes: u64| format!("{:.1}", bytes as f64 / 1_000_000.0);
    Some(match now {
        Progress::Resolving => "resolving the current release".to_owned(),
        Progress::Downloading {
            version,
            received,
            total,
        } => match total {
            Some(total) => format!(
                "downloading v{version}: {} of {} MB",
                mb(*received),
                mb(*total)
            ),
            None => format!("downloading v{version}: {} MB", mb(*received)),
        },
        Progress::Verifying => "checking the archive against SHA256SUMS".to_owned(),
        Progress::Installing => "installing".to_owned(),
        Progress::Failed { .. } => return None,
    })
}

fn render_said(said: &str) -> String {
    if said.is_empty() {
        return String::new();
    }
    said.lines()
        .fold("  the unit said:\n".to_owned(), |out, line| {
            out + "    " + line + "\n"
        })
}

/// The next command, where there is one. `NotInstalled` names `install.sh`
/// in its own words.
fn update_next(err: &update::Error) -> &'static str {
    match err {
        update::Error::NoPrivilege { .. } => {
            "  run it as root: sudo systemctl start yantra-update.service\n"
        }
        update::Error::Failed { .. } => "  read why: journalctl -u yantra-update --no-pager\n",
        update::Error::ChannelUnwritable { .. } | update::Error::NotAChannel { .. } => {
            "  as root it can be written: sudo yantra update --channel stable\n"
        }
        // Its sentence already names the command.
        update::Error::ChannelMissing { .. }
        | update::Error::NotInstalled { .. }
        | update::Error::Io(_)
        | update::Error::Unreadable { .. }
        | update::Error::UnknownStep { .. }
        | update::Error::ArchivePath { .. } => "",
    }
}

fn render_update(channel: update::Channel, published: &github::Release) -> String {
    let verdict = if yantra_core::about::newer(published) {
        "newer"
    } else {
        "current"
    };
    format!(
        "channel:   {channel}\nrunning:   {}\npublished: {}\n{verdict}\n",
        yantra_core::about::VERSION,
        published.version
    )
}

/// ADR-0025's list is the daemon's memory, and this process runs in-process
/// with no daemon between it and the fleet (ADR-0012) — so it has nothing to
/// list and says where the list is rather than pretending an empty one.
async fn ls_notifications() -> ExitCode {
    let address = Tailscale
        .addresses()
        .await
        .ok()
        .and_then(|addresses| addresses.into_iter().find(|a| a.is_ipv4()))
        .map_or("<this machine's tailnet address>".to_owned(), |a| {
            a.to_string()
        });
    eprintln!(
        "yantra: notifications are the daemon's memory (ADR-0025), and yantra runs in-process \
         with none —\n  read them at http://{address}:7717/api/notifications"
    );
    ExitCode::FAILURE
}

/// Answers as soon as the session is open: the clone runs there, and
/// `yantra probe` says when it has landed. A session already running is the
/// state asked for (I-30), and it says which happened.
async fn clone_repo(url: &str, machine: &str, into: &str) -> ExitCode {
    let plan = match clone::plan(url, into) {
        Ok(plan) => plan,
        Err(err) => {
            report_error(&err);
            return ExitCode::FAILURE;
        }
    };
    match clone::clone(machine, &plan).await {
        Ok(cloning) => {
            print!("{}", render_cloning(&cloning, &plan));
            ExitCode::SUCCESS
        }
        Err(err) => {
            report_error(&err);
            ExitCode::FAILURE
        }
    }
}

fn render_cloning(cloning: &clone::Cloning, plan: &clone::Plan) -> String {
    let verb = if cloning.opened.was_created() {
        "cloning"
    } else {
        "already cloning"
    };
    // Quoted, or this shell completes the `~` with its own home (#930).
    format!(
        "{verb} {} into {} on {}, in tmux session {}\n  watch it:  ssh -t {} tmux attach -t ={}\n  landed?    yantra probe {} '{}'\n",
        plan.url,
        plan.path,
        cloning.machine,
        cloning.session,
        cloning.machine,
        cloning.session,
        cloning.machine,
        plan.path
    )
}

/// ADR-0028: installs what is missing of tmux, git and claude, and says what it
/// could not with the command a person runs there. Exit 0 only when every basic
/// is there afterwards, which is `doctor`'s rule.
async fn install_basics(machine: &str, mic: bool) -> ExitCode {
    match install::install(machine, mic).await {
        Ok(report) => {
            print!("{}", render_install(&report));
            if report.complete() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Err(err) => {
            report_error(&err);
            ExitCode::FAILURE
        }
    }
}

/// ADR-0031 §7. Ctrl-C is how it ends, so that is the one 0.
async fn mic_stream(machine: &str) -> ExitCode {
    use tokio::signal::unix::{SignalKind, signal};
    // Before anything starts, so a Ctrl-C during the connect still drains.
    let mut interrupt = match signal(SignalKind::interrupt()) {
        Ok(interrupt) => interrupt,
        Err(err) => {
            eprintln!("yantra: could not listen for Ctrl-C: {err}");
            return ExitCode::FAILURE;
        }
    };
    let (recorder, audio) = match mic::record() {
        Ok(recorder) => recorder,
        Err(err) => {
            report_error(&err);
            return ExitCode::FAILURE;
        }
    };
    let mut stream = match mic::open_at(machine) {
        Ok(stream) => stream,
        Err(err) => {
            report_error(&err);
            let _ = recorder.end().await;
            return ExitCode::FAILURE;
        }
    };
    eprintln!(
        "streaming the microphone to {machine}; Ctrl-C stops. The microphone stays open until then"
    );
    let ended = mic::relay(audio, &mut stream, interrupt.recv()).await;
    let said = recorder.end().await;
    // Dropping the close drops `ssh`, which `kill_on_drop` ends.
    let closed = tokio::select! {
        closed = stream.close() => closed,
        _ = interrupt.recv() => {
            eprintln!(
                "yantra: a second Ctrl-C cut the close short; \
                 the machine may not have played the last of the audio"
            );
            return ExitCode::FAILURE;
        }
    };
    match (ended, closed) {
        (Ok(mic::Ended::Stopped), Ok(())) => ExitCode::SUCCESS,
        (Ok(mic::Ended::Recorder), _) => {
            eprintln!("yantra: the microphone's recorder on this laptop ended on its own");
            if !said.is_empty() {
                eprintln!("  it said: {said}");
            }
            ExitCode::FAILURE
        }
        // The writer's own exit says more than the copy that noticed it.
        (_, Err(err)) | (Err(err), Ok(())) => {
            report_error(&err);
            if let Some(note) = mic_note(&err, machine) {
                eprintln!("{note}");
            }
            ExitCode::FAILURE
        }
    }
}

/// A writer that ran and exited usually means the machine has no virtual mic.
/// 255 is `ssh`'s own failure, where that advice would be wrong.
fn mic_note(err: &mic::Error, machine: &str) -> Option<String> {
    match err {
        mic::Error::Exited {
            status: Some(255), ..
        } => None,
        mic::Error::Exited { .. } | mic::Error::Ended => Some(format!(
            "\x20 note: the machine needs the virtual microphone. set it up with:\n\
             \x20         yantra install {machine} --mic"
        )),
        _ => None,
    }
}

fn render_install(report: &install::Report) -> String {
    let mut out = format!("{}:\n", report.machine);
    let mut commands: Vec<&str> = Vec::new();
    let mut shown: Vec<&str> = Vec::new();
    for step in &report.steps {
        let said = match &step.outcome {
            Outcome::Present => "already there".to_owned(),
            Outcome::Installed => "installed".to_owned(),
            Outcome::ForYou { because, command } => {
                if let Some(command) = command.as_deref()
                    && !commands.contains(&command)
                {
                    commands.push(command);
                }
                format!("not installed: {because}")
            }
            // Two tools from one package run share one output.
            Outcome::Failed { output } if shown.contains(&output.as_str()) => {
                "did not install; the output is above".to_owned()
            }
            Outcome::Failed { output } => {
                shown.push(output);
                let indented: Vec<String> =
                    output.lines().map(|line| format!("      {line}")).collect();
                format!("did not install:\n{}", indented.join("\n"))
            }
        };
        out.push_str(&format!("  {:<7} {said}\n", step.tool.name()));
    }
    let again = if report
        .steps
        .iter()
        .any(|step| step.tool == install::Tool::Mic)
    {
        format!("{} --mic", report.machine)
    } else {
        report.machine.clone()
    };
    for command in commands {
        out.push_str(&format!(
            "\nrun this on {}, then `yantra install {again}` again:\n  {command}\n",
            report.machine
        ));
    }
    out
}

const IDENTITY_NOTE: &str = "\
The key has no passphrase: `BatchMode=yes` has nowhere to type one, and the alternative is
an agent, which is a login session an appliance nobody logs into does not have.
Add `User` to a block whose account name over there differs from this one's — `HostName`,
`Port` and `ProxyJump` live in the same file and Yantra writes none of them (ADR-0009).
`known_hosts` wants nothing: Yantra keeps its own beside its control sockets, and it fills
on first contact.";

/// D2 §3.2: this verb is a **read**, so there is no `--fix` and nothing here
/// asks for one. Exit 0 means every check answered *present* — an `unknown` is
/// not a yes, which is what lets an installer loop on this command.
async fn doctor(machine: Option<&str>, json: bool) -> ExitCode {
    let term = local_term();
    let reports = match machine {
        Some(machine) => vec![doctor::machine(machine, &term).await],
        None => match doctor::fleet(&term).await {
            Ok(reports) => reports,
            Err(err) => {
                report_error(&err);
                return ExitCode::FAILURE;
            }
        },
    };

    if json {
        match render_doctor_json(&reports) {
            Ok(rendered) => print!("{rendered}"),
            Err(err) => {
                report_error(&err);
                return ExitCode::FAILURE;
            }
        }
    } else {
        print!("{}", render_doctor(&reports));
    }

    // An empty fleet is not a clean one: nothing was asked, so nothing is known.
    if !reports.is_empty() && reports.iter().all(Report::ready) {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// One pass of ADR-0032's redaction job. Exit 0 only when every transcript
/// has a current staging copy: `doctor`'s rule, so a timer's failure shows.
fn history_stage() -> ExitCode {
    match history::stage() {
        Ok(report) => {
            print!("{}", render_history(&report));
            for failure in &report.failed {
                eprintln!(
                    "yantra: not staged: {}: {}",
                    failure.live.display(),
                    failure.reason
                );
            }
            if report.failed.is_empty() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Err(err) => {
            report_error(&err);
            ExitCode::FAILURE
        }
    }
}

fn render_history(report: &history::Report) -> String {
    format!(
        "written:    {}\nunchanged:  {}\nremoved:    {}\nfailed:     {}\nredactions: {}\n",
        report.written.len(),
        report.unchanged,
        report.removed.len(),
        report.failed.len(),
        report.redactions
    )
}

/// Exit 0 once the rows are written, unless a transcript could not be read:
/// `history stage`'s rule, so a partial answer shows.
fn history_extract(folder: &Path, out: &Path) -> ExitCode {
    match extract::extract(folder, out) {
        Ok(report) => {
            print!("{}", render_extract(&report));
            for path in &report.dropped_by_gitleaks {
                eprintln!(
                    "yantra: dropped a row with a secret from {}: a bug against Y-430, \
                     because the staging copy is old or a rule changed",
                    path.display()
                );
            }
            for (path, err) in &report.unreadable {
                eprintln!("yantra: not read: {}: {err}", path.display());
            }
            if report.unreadable.is_empty() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Err(err) => {
            report_error(&err);
            ExitCode::FAILURE
        }
    }
}

fn render_extract(report: &extract::Report) -> String {
    format!(
        "rows:               {}\n  ask_user_question: {}\n  judge:             {}\n\
         skipped (blocked):  {}\ndropped (gitleaks): {}\nunparsed lines:     {}\n\
         unreadable files:   {}\n",
        report.rows(),
        report.ask_user_question,
        report.judge,
        report.skipped_blocked,
        report.dropped_by_gitleaks.len(),
        report.unparsed_lines,
        report.unreadable.len()
    )
}

/// The shape an installer and an agent read (D2.2), and a test pins it.
/// `machines` is an object rather than a bare array so a later reading can be
/// added beside it without moving what is already there.
fn render_doctor_json(reports: &[Report]) -> Result<String, serde_json::Error> {
    let mut document = serde_json::Map::new();
    document.insert("machines".to_owned(), serde_json::to_value(reports)?);
    Ok(format!("{}\n", serde_json::to_string_pretty(&document)?))
}

/// The state is a **word** rather than a symbol, and that is the whole reason
/// this column exists: `unknown` must never be readable as `absent` (R-23).
fn render_doctor(reports: &[Report]) -> String {
    if reports.is_empty() {
        return "no workspace names a machine, so nothing was checked\n  \
                to check one anyway: yantra doctor <machine>\n"
            .to_owned();
    }

    let rows: Vec<Vec<String>> = reports
        .iter()
        .flat_map(|report| {
            report.checks.iter().map(move |check| {
                vec![
                    report.machine.clone(),
                    check.check.to_owned(),
                    state(check.state).to_owned(),
                    took(check.took_ms),
                    check.detail.clone(),
                ]
            })
        })
        .collect();

    let mut out = table(&["MACHINE", "CHECK", "STATE", "TOOK", "DETAIL"], &rows);
    let count = |wanted: State| {
        reports
            .iter()
            .flat_map(|report| &report.checks)
            .filter(|check| check.state == wanted)
            .count()
    };
    out.push_str(&format!(
        "\n{} check{} on {} machine{}: {} present, {} absent, {} unknown\n",
        rows.len(),
        if rows.len() == 1 { "" } else { "s" },
        reports.len(),
        if reports.len() == 1 { "" } else { "s" },
        count(State::Present),
        count(State::Absent),
        count(State::Unknown),
    ));
    out
}

/// A dash where no step ran: a zero would say it did (R-23).
fn took(ms: Option<u64>) -> String {
    match ms {
        None => "-".to_owned(),
        Some(ms) if ms < 1_000 => format!("{ms}ms"),
        Some(ms) => format!("{}.{}s", ms / 1_000, ms % 1_000 / 100),
    }
}

fn state(state: State) -> &'static str {
    match state {
        State::Present => "present",
        State::Absent => "absent",
        State::Unknown => "unknown",
    }
}

async fn ls_machines() -> ExitCode {
    match Tailscale.machines().await {
        Ok(machines) => {
            print!("{}", render_machines(&machines));
            ExitCode::SUCCESS
        }
        Err(err) => {
            report_error(&err);
            ExitCode::FAILURE
        }
    }
}

/// One level and no recursion — D4 §2 measured what a sweep costs. An empty
/// directory exits **0**: the machine answered, and *nothing here* is what it
/// said. A path that is not there exits 1, which is `probe`'s rule, since the
/// two are different answers and only one of them is a reason to stop.
async fn ls_dirs(machine: &str, path: Option<&str>, make: Option<&str>) -> ExitCode {
    let listed = match make {
        Some(name) => dirs::make(machine, path, name).await,
        None => dirs::list(machine, path).await,
    };
    match listed {
        Ok(listing) => {
            print!("{}", render_dirs(&listing));
            ExitCode::SUCCESS
        }
        Err(err) => {
            report_error(&err);
            ExitCode::FAILURE
        }
    }
}

async fn ls_sessions() -> ExitCode {
    match sessions::list().await {
        Ok(machines) => {
            print!("{}", render_sessions(&machines));
            // Non-zero on a partial answer: the table is still printed, but a
            // caller must be able to tell it is incomplete.
            let complete = machines.iter().all(|m| m.sessions.is_ok());
            if complete {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Err(err) => {
            report_error(&err);
            ExitCode::FAILURE
        }
    }
}

/// The same `workspace::list()` the daemon's `/api/workspaces` serves, called
/// in-process — ADR-0012 keeps the CLI a caller of the library rather than a
/// client of the daemon, so this works with no `yantrad` running.
fn ls_workspaces() -> ExitCode {
    match workspace::list() {
        Ok(listing) => {
            print!("{}", render_workspaces(&listing));
            // Non-zero on a partial answer, exactly as `ls sessions`: the table
            // is still printed, but a caller must be able to tell it is
            // incomplete.
            if listing.unusable.is_empty() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Err(err) => {
            report_error(&err);
            ExitCode::FAILURE
        }
    }
}

/// Exit **0** only when the directory is there, so `yantra probe m /p && yantra
/// new …` reads the way it looks — `status`'s rule. A machine that could not be
/// asked exits 1 as well, and the difference is on stderr: the shell gets one
/// bit and the operator gets the reason (R-23).
async fn probe(machine: &str, path: &str) -> ExitCode {
    match probe::probe(machine, path).await {
        Ok(found) if found.exists => {
            match &found.origin {
                Some(origin) => println!("{} exists on {machine}, origin {origin}", found.path),
                None => println!("{} exists on {machine}, no git origin", found.path),
            }
            ExitCode::SUCCESS
        }
        Ok(found) => {
            println!("{} is not a directory on {machine}", found.path);
            ExitCode::FAILURE
        }
        Err(err) => {
            report_error(&err);
            ExitCode::FAILURE
        }
    }
}

/// Stopping something already stopped exits **0** — `down`'s rule again, and
/// the reason this prints which of the two happened rather than one sentence
/// that would be true either way.
async fn kill(machine: &str, session: &str) -> ExitCode {
    match sessions::kill(machine, session).await {
        Ok(report) if report.killed => {
            println!("killed `{}` on {}", report.session, report.machine);
            ExitCode::SUCCESS
        }
        Ok(report) => {
            println!("no session `{}` on {}", report.session, report.machine);
            ExitCode::SUCCESS
        }
        Err(err) => {
            report_error(&err);
            ExitCode::FAILURE
        }
    }
}

/// Deleting something already gone exits **0**, which is `down`'s rule (I-30,
/// root §B4): absence is the state asked for. It costs a typo going unreported,
/// and that is the same price `down` already pays.
async fn rm(name: &str, force: bool) -> ExitCode {
    match remove::remove(name, force).await {
        Ok(removed) => {
            match removed.workspace {
                Some(workspace) => println!(
                    "removed `{}` ({} on {})",
                    removed.name,
                    workspace.repo.display(),
                    workspace.machine
                ),
                // The file was deleted but never parsed, so there is nothing
                // true to say about where it pointed.
                None => println!("removed `{}`, which did not parse", removed.name),
            }
            ExitCode::SUCCESS
        }
        Err(remove::Error::Workspace(workspace::Error::NotFound { name, .. })) => {
            println!("`{name}` is already gone");
            ExitCode::SUCCESS
        }
        Err(err) => {
            report_error(&err);
            ExitCode::FAILURE
        }
    }
}

/// The grant this shell holds, read from the environment and nowhere else —
/// `yantra github login` writes the daemon's file and cannot read it back for
/// a terminal, so each refusal names the variable that would change it.
fn grant() -> Option<github::Token> {
    let token = github::from_env();
    if token.is_none() {
        eprintln!(
            "yantra: no GitHub grant in this shell — {} is not set",
            github::TOKEN
        );
        eprintln!("{}", grant_note());
    }
    token
}

/// The grant for `chat new --issue` alone (Y-850): the environment first, and
/// `gh auth token` only when the variable is unset. The token reads one issue
/// and stays in this process.
async fn issue_grant() -> Option<github::Token> {
    if let Some(token) = github::from_env() {
        return Some(token);
    }
    let token = gh_token("gh").await;
    if token.is_some() {
        eprintln!(
            "yantra: {} is not set; reading the issue with the token from `gh auth token`",
            github::TOKEN
        );
    } else {
        eprintln!("{}", no_issue_grant());
    }
    token
}

/// What `<gh> auth token` printed. No `gh`, a `gh` that is not logged in, an
/// empty answer and a `gh` that does not answer are each `None`.
async fn gh_token(gh: impl AsRef<std::ffi::OsStr>) -> Option<github::Token> {
    let asked = tokio::process::Command::new(gh)
        .args(["auth", "token"])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .output();
    // A locked keyring can leave `gh` waiting for a prompt nobody sees.
    let answer = tokio::time::timeout(std::time::Duration::from_secs(10), asked)
        .await
        .ok()?
        .ok()?;
    let value = String::from_utf8(answer.stdout).ok()?;
    let value = value.trim();
    (answer.status.success() && !value.is_empty()).then(|| github::Token::new(value.to_owned()))
}

fn no_issue_grant() -> String {
    format!(
        "yantra: no GitHub grant to read the issue with — {token} is not set, \
         and `gh auth token` gave no token\n\
         \x20 fix: set {token} to a grant, or run `gh auth login`",
        token = github::TOKEN
    )
}

/// The draft goes to stdout after a blank line, so `| tail -n +5` or a
/// script can take it alone.
async fn chat_new(workspace: &str, issue: &github::IssueRef) -> ExitCode {
    let Some(token) = issue_grant().await else {
        return ExitCode::FAILURE;
    };
    match thread::start(workspace, issue, &Github::default(), &token).await {
        Ok(opened) => {
            print!("{}", render_opened(&opened));
            ExitCode::SUCCESS
        }
        Err(err) => {
            report_error(&err);
            ExitCode::FAILURE
        }
    }
}

/// Through the daemon, because only it keeps the thread store (ADR-0046
/// decision 1.4).
async fn chat_new_home(daemon: String, machine: String, prompt: String) -> ExitCode {
    let opened =
        tokio::task::spawn_blocking(move || mcp::new_home(&daemon, &machine, &prompt)).await;
    match opened {
        Ok(Ok(opened)) => {
            print!("thread:  {}\nmachine: {}\n", opened.thread, opened.machine);
            ExitCode::SUCCESS
        }
        Ok(Err(said)) => {
            eprintln!("yantra: {said}");
            ExitCode::FAILURE
        }
        Err(error) => {
            eprintln!("yantra: chat new did not finish: {error}");
            ExitCode::FAILURE
        }
    }
}

fn render_opened(opened: &thread::Opened) -> String {
    format!(
        "thread:   {}\nbranch:   {}\nworktree: {}\n\n{}\n",
        opened.thread, opened.branch, opened.worktree, opened.draft
    )
}

/// Lists without a grant too: each PR it could not read says so.
async fn chat_ls(workspace: &str) -> ExitCode {
    let token = github::from_env();
    let github = Github::default();
    match thread::threads(workspace, token.as_ref().map(|token| (&github, token))).await {
        Ok(threads) => {
            print!("{}", render_threads(&threads));
            ExitCode::SUCCESS
        }
        Err(err) => {
            report_error(&err);
            ExitCode::FAILURE
        }
    }
}

async fn chat_rm(workspace: &str, thread: &str, yes: bool, daemon: Option<String>) -> ExitCode {
    let answer = || {
        print!("{}", remove_question(workspace, thread));
        let _ = std::io::Write::flush(&mut std::io::stdout());
        let mut line = String::new();
        std::io::stdin().read_line(&mut line).map(|_| line).ok()
    };
    match confirmed(yes, std::io::stdin().is_terminal(), answer) {
        Confirmed::Yes => {}
        Confirmed::No => {
            eprintln!("yantra: nothing removed");
            return ExitCode::FAILURE;
        }
        Confirmed::NoTerminal => {
            eprintln!(
                "yantra: chat rm asks first, and stdin is not a terminal; pass --yes to remove"
            );
            return ExitCode::FAILURE;
        }
    }
    if let Some(daemon) = daemon {
        let (name, id) = (workspace.to_owned(), thread.to_owned());
        let removed =
            tokio::task::spawn_blocking(move || mcp::remove_thread(&daemon, &name, &id)).await;
        return match removed {
            Ok(Ok(_)) => {
                println!("removed thread {thread}");
                ExitCode::SUCCESS
            }
            Ok(Err(said)) => {
                eprintln!("yantra: {said}");
                ExitCode::FAILURE
            }
            Err(error) => {
                eprintln!("yantra: chat rm did not finish: {error}");
                ExitCode::FAILURE
            }
        };
    }
    match commit::remove_for(workspace, thread).await {
        Ok(()) => {
            println!("removed thread {thread}");
            ExitCode::SUCCESS
        }
        Err(err) => {
            report_error(&err);
            if matches!(err, commit::Failed::NoThread { .. }) {
                eprintln!(
                    "yantra: yantrad may still list it as gone; pass --daemon to forget it there"
                );
            }
            ExitCode::FAILURE
        }
    }
}

fn remove_question(workspace: &str, thread: &str) -> String {
    format!(
        "Remove thread {thread} of {workspace}: its worktree, its branch and every uncommitted change? [y/N] "
    )
}

fn render_threads(threads: &[thread::Thread]) -> String {
    if threads.is_empty() {
        return "no threads\n".to_owned();
    }
    let rows: Vec<Vec<String>> = threads
        .iter()
        .map(|t| {
            let pr = match &t.pr {
                thread::Pr::None => "-".to_owned(),
                thread::Pr::Open { number, .. } => format!("#{number} open"),
                thread::Pr::Closed { number, .. } => format!("#{number} closed"),
                thread::Pr::Merged { number, .. } => format!("#{number} merged"),
                thread::Pr::Unknown { said } => format!("unknown: {said}"),
            };
            vec![
                t.id.clone(),
                t.branch.clone(),
                t.issue.clone().unwrap_or_else(|| "-".to_owned()),
                pr,
            ]
        })
        .collect();
    table(&["THREAD", "BRANCH", "ISSUE", "PR"], &rows)
}

/// `--draft` prints the message alone, so it can be edited and passed back
/// with `-m`.
async fn commit_thread(
    workspace: &str,
    thread: &str,
    message: Option<&str>,
    draft: bool,
) -> ExitCode {
    let done = if draft {
        commit::draft_for(workspace, thread)
            .await
            .map(|message| format!("{message}\n"))
    } else {
        commit::commit_for(workspace, thread, message)
            .await
            .map(|committed| render_committed(&committed))
    };
    match done {
        Ok(text) => {
            print!("{text}");
            ExitCode::SUCCESS
        }
        Err(err) => {
            report_error(&err);
            ExitCode::FAILURE
        }
    }
}

fn render_committed(committed: &commit::Committed) -> String {
    let short = committed.commit.get(..12).unwrap_or(&committed.commit);
    format!("committed {short} {}\n", committed.subject)
}

async fn push_thread(workspace: &str, thread: &str) -> ExitCode {
    match commit::push_for(workspace, thread).await {
        Ok(pushed) => {
            print!("{}", render_pushed(&pushed));
            ExitCode::SUCCESS
        }
        Err(err) => {
            report_error(&err);
            ExitCode::FAILURE
        }
    }
}

fn render_pushed(pushed: &commit::Pushed) -> String {
    format!("pushed to {} {}\n", pushed.remote, pushed.branch)
}

async fn pr_open(
    workspace: &str,
    thread: &str,
    title: Option<&str>,
    body: Option<&str>,
) -> ExitCode {
    let Some(token) = grant() else {
        return ExitCode::FAILURE;
    };
    match commit::open_pr_for(workspace, thread, &Github::default(), &token, title, body).await {
        Ok(opened) => {
            print!("{}", render_pr(&opened));
            ExitCode::SUCCESS
        }
        Err(err) => {
            report_error(&err);
            ExitCode::FAILURE
        }
    }
}

fn render_pr(opened: &commit::Opened) -> String {
    if opened.created {
        format!("opened {}\n", opened.url)
    } else {
        format!("already open {}\n", opened.url)
    }
}

async fn pr_merge(workspace: &str, thread: &str, yes: bool) -> ExitCode {
    let Some(token) = grant() else {
        return ExitCode::FAILURE;
    };
    let github = Github::default();
    let pending = match commit::pending_pr_for(workspace, thread, &github, &token).await {
        Ok(pending) => pending,
        Err(err) => {
            report_error(&err);
            return ExitCode::FAILURE;
        }
    };
    let answer = || {
        print!("{}", merge_question(&pending));
        let _ = std::io::Write::flush(&mut std::io::stdout());
        let mut line = String::new();
        std::io::stdin().read_line(&mut line).map(|_| line).ok()
    };
    match confirmed(yes, std::io::stdin().is_terminal(), answer) {
        Confirmed::Yes => {}
        Confirmed::No => {
            eprintln!("yantra: nothing merged");
            return ExitCode::FAILURE;
        }
        Confirmed::NoTerminal => {
            eprintln!(
                "yantra: pr merge asks first, and stdin is not a terminal; pass --yes to merge"
            );
            return ExitCode::FAILURE;
        }
    }
    match commit::merge_pr_for(
        workspace,
        thread,
        &github,
        &token,
        pending.number,
        &pending.head_sha,
    )
    .await
    {
        Ok(merged) => {
            print!("{}", render_merged(&merged));
            ExitCode::SUCCESS
        }
        Err(err) => {
            report_error(&err);
            ExitCode::FAILURE
        }
    }
}

fn merge_question(pending: &commit::Pending) -> String {
    format!(
        "Squash-merge PR #{} {}, {} commit{} at head {}, and delete branch {}? [y/N] ",
        pending.number,
        pending.url,
        pending.commits,
        if pending.commits == 1 { "" } else { "s" },
        pending.head_sha.get(..7).unwrap_or(&pending.head_sha),
        pending.branch
    )
}

#[derive(Debug, PartialEq, Eq)]
enum Confirmed {
    Yes,
    No,
    NoTerminal,
}

/// `--yes`, or a `y` typed at a terminal. A pipe is never asked: what it holds was not typed
/// after the PR was shown.
fn confirmed(yes: bool, terminal: bool, answer: impl FnOnce() -> Option<String>) -> Confirmed {
    if yes {
        return Confirmed::Yes;
    }
    if !terminal {
        return Confirmed::NoTerminal;
    }
    match answer().as_deref().map(str::trim) {
        Some("y" | "Y" | "yes") => Confirmed::Yes,
        _ => Confirmed::No,
    }
}

fn render_merged(merged: &commit::MergedPr) -> String {
    let branch = match &merged.kept {
        None => format!("branch {} deleted", merged.branch),
        Some(why) => format!("branch {} kept: {why}", merged.branch),
    };
    format!("merged {}\n{branch}\n", merged.url)
}

fn grant_note() -> String {
    format!(
        "\x20 note: `yantra github login` writes the grant to {} for yantrad;\n\
         \x20       a terminal reads it from {} and nowhere else.",
        notify::RELAY_FILE,
        github::TOKEN
    )
}

/// An empty inbox exits 0. Nothing waiting is the answer, not a partial one —
/// the same reading that makes `down` succeed on something already stopped.
async fn ls_attention() -> ExitCode {
    let Some(token) = grant() else {
        return ExitCode::FAILURE;
    };
    let api = github::Api {
        github: Github::default(),
        token,
    };
    match api.attention().await {
        Ok(attention) => {
            print!("{}", render_attention(&attention));
            ExitCode::SUCCESS
        }
        Err(err) => {
            report_error(&err);
            ExitCode::FAILURE
        }
    }
}

/// The list the dashboard's New session searches, filtered here for the same
/// reason it is filtered in the browser: the whole list is one read, and a
/// typed box is many.
async fn ls_repos(search: Option<&str>) -> ExitCode {
    let Some(token) = grant() else {
        return ExitCode::FAILURE;
    };
    match Github::default().repos(&token).await {
        Ok(repos) => {
            print!("{}", render_repos(&repos, search));
            ExitCode::SUCCESS
        }
        Err(err) => {
            report_error(&err);
            ExitCode::FAILURE
        }
    }
}

fn render_repos(repos: &[github::Repo], search: Option<&str>) -> String {
    let wanted = search.map(str::to_lowercase);
    let rows: Vec<Vec<String>> = repos
        .iter()
        .filter(|repo| {
            wanted
                .as_ref()
                .is_none_or(|q| repo.full_name.to_lowercase().contains(q.as_str()))
        })
        .map(|repo| {
            vec![
                repo.full_name.clone(),
                if repo.private { "private" } else { "public" }.to_owned(),
                repo.language.clone().unwrap_or_else(|| "-".to_owned()),
                repo.pushed_at.clone().unwrap_or_else(|| "never".to_owned()),
                repo.default_branch.clone(),
            ]
        })
        .collect();
    let mut out = if rows.is_empty() {
        String::new()
    } else {
        table(
            &["REPO", "VISIBILITY", "LANGUAGE", "PUSHED", "BRANCH"],
            &rows,
        )
    };
    out.push_str(&format!(
        "\n{} of {} repositor{}\n",
        rows.len(),
        repos.len(),
        if repos.len() == 1 { "y" } else { "ies" }
    ));
    out
}

/// The device flow from a keyboard
/// ([ADR-0023](../../../docs/adr/0023-the-github-grant-lives-beside-the-relay.md)
/// §5): print the code, wait, write the file, say who signed in. **The token is
/// never printed.** It is written where the daemon reads it, and the daemon
/// takes it at its next start — the route is what makes it live at once.
async fn github_login() -> ExitCode {
    let Some(client_id) = github::client_id() else {
        report_error(&github::Error::NoClientId);
        eprintln!(
            "\x20 note: register an OAuth App at github.com/settings/developers with the device\n\
             \x20       flow enabled, and put its client id in {}.",
            github::CLIENT_ID
        );
        return ExitCode::FAILURE;
    };
    let api = Github::default();
    let device = match api.begin(&client_id).await {
        Ok(device) => device,
        Err(err) => {
            report_error(&err);
            return ExitCode::FAILURE;
        }
    };
    println!(
        "open {} and enter the code {}",
        device.verification_uri, device.user_code
    );
    println!(
        "  waiting — the code is good for {} minutes",
        device.expires_in / 60
    );

    let grant = match api.wait(&client_id, &device).await {
        Ok(grant) => grant,
        Err(err) => {
            report_error(&err);
            if matches!(err, github::Error::Expiring) {
                eprintln!("{}", expiring_note());
            }
            return ExitCode::FAILURE;
        }
    };
    let login = match api.account(&grant.token).await {
        Ok(account) => account.login,
        Err(err) => {
            report_error(&err);
            return ExitCode::FAILURE;
        }
    };
    let path = std::path::Path::new(notify::RELAY_FILE);
    if let Err(err) = notify::write_github(path, Some(&grant.token)) {
        report_error(&err);
        eprintln!(
            "  GitHub granted the sign-in as {login}, and nothing holds it now — run this again where {} is writable",
            notify::RELAY_FILE
        );
        return ExitCode::FAILURE;
    }
    println!(
        "signed in as {login}; wrote the grant to {}",
        notify::RELAY_FILE
    );
    println!("  note: yantrad reads that file when systemd starts it —");
    println!(
        "        `sudo systemctl restart yantrad`, or sign in from the dashboard to skip the restart."
    );
    ExitCode::SUCCESS
}

/// Where the opt-out is, because GitHub's settings page does not say which
/// switch issued the expiring token (Y-695).
fn expiring_note() -> &'static str {
    "\x20 note: open github.com/settings/developers, pick the app, and under Optional features\n\
     \x20       opt out of user-to-server token expiration. Nothing was written."
}

/// The line leaves the file and nothing else in it moves. Exit 0 whether or
/// not it was there: absence is the state asked for (I-30's rule).
fn github_logout() -> ExitCode {
    let path = std::path::Path::new(notify::RELAY_FILE);
    match notify::write_github(path, None) {
        Ok(()) => {
            println!("removed the grant from {}", notify::RELAY_FILE);
            println!(
                "  note: yantrad holds what it read at start until it restarts, or until the dashboard signs out."
            );
            println!("        revoke the token itself under github.com/settings/applications.");
            ExitCode::SUCCESS
        }
        Err(err) => {
            report_error(&err);
            ExitCode::FAILURE
        }
    }
}

/// Exit 1 unless GitHub accepts the grant this shell holds, so an installer
/// can loop on it — `doctor`'s rule, on the one check that is about here.
async fn github_status() -> ExitCode {
    let Some(token) = grant() else {
        return ExitCode::FAILURE;
    };
    match Github::default().account(&token).await {
        Ok(account) => {
            println!("signed in as {}", account.login);
            ExitCode::SUCCESS
        }
        Err(err) => {
            report_error(&err);
            ExitCode::FAILURE
        }
    }
}

/// `yantra github client-id <id>` and `--clear`, `/settings`' own field
/// on a keyboard (Y-393). The id is not a secret (ADR-0023), so unlike
/// `relay` and `github login` it is safe to print back. **This takes effect
/// at yantrad's next start**, exactly like the relay: `client_id()` rereads
/// the process environment, and nothing holds an override live in between.
fn github_client_id(id: Option<&str>, clear: bool) -> ExitCode {
    let path = std::path::Path::new(notify::RELAY_FILE);
    let write = if clear { None } else { id };
    match notify::write_client_id(path, write) {
        Ok(()) => {
            if clear {
                println!("removed the client id from {}", notify::RELAY_FILE);
                println!("  note: yantrad falls back to its own build's id at its next start —");
            } else {
                println!(
                    "wrote the client id {} to {}",
                    write.unwrap_or_default(),
                    notify::RELAY_FILE
                );
                println!("  note: yantrad reads that file when systemd starts it —");
            }
            println!("        `sudo systemctl restart yantrad` for this to reach the daemon.");
            ExitCode::SUCCESS
        }
        Err(err) => {
            report_error(&err);
            ExitCode::FAILURE
        }
    }
}

/// An issue title runs to any length, and `table` sizes a column to its widest
/// cell — so one long title pushes `UPDATED` off an 80-column terminal for
/// every row. This is the width that keeps the table readable, not a claim
/// about the terminal, which nothing here measures.
const TITLE_WIDTH: usize = 60;

/// Truncation counts **characters**, not bytes: these titles carry em dashes
/// and arrows, and slicing a `String` mid-codepoint panics.
fn ellipsise(text: &str, width: usize) -> String {
    if text.chars().count() <= width {
        return text.to_string();
    }
    text.chars().take(width - 1).collect::<String>() + "…"
}

/// Reviews and issues share one table because they are one queue to a reader —
/// `KIND` is what separates them, and sorting by anything else would break the
/// order GitHub already returned them in.
fn render_attention(attention: &Attention) -> String {
    let row = |kind: &str, item: &attention::Item| {
        vec![
            kind.to_string(),
            item.repo.clone(),
            item.number.to_string(),
            ellipsise(&item.title, TITLE_WIDTH),
            item.updated_at.clone(),
        ]
    };
    let rows: Vec<Vec<String>> = attention
        .reviews
        .iter()
        .map(|item| row("review", item))
        .chain(attention.issues.iter().map(|item| row("issue", item)))
        .collect();

    let mut out = if rows.is_empty() {
        String::new()
    } else {
        table(&["KIND", "REPO", "#", "TITLE", "UPDATED"], &rows)
    };

    // Under the table rather than in it: a count is not something to open, and
    // every column above is. Always printed, because zero unread is a reading.
    out.push_str(&format!(
        "\n{} unread notification{}\n",
        attention.notifications,
        if attention.notifications == 1 {
            ""
        } else {
            "s"
        }
    ));
    out
}

/// A file that did not load is named **under** the table rather than given a
/// row in it, which is `render_sessions`'s shape for an unreachable machine.
/// Every column here is something to act on and a broken file has none of them:
/// no machine, nothing to attach to, and nothing `yantra edit` can repair, since
/// `update` loads before it writes. `yantra repair` is the verb for that
/// (ADR-0020), and the reason printed here already names the file it reads.
fn render_workspaces(listing: &Listing) -> String {
    let workspaces = &listing.workspaces;
    if workspaces.is_empty() && listing.unusable.is_empty() {
        return format!(
            "no workspaces yet — make one at {}/<name>.toml\n",
            workspace::workspaces_dir()
                .map(|dir| dir.display().to_string())
                .unwrap_or_else(|_| "~/.config/yantra/workspaces".to_owned())
        );
    }

    let rows: Vec<Vec<String>> = workspaces
        .iter()
        .map(|workspace| {
            vec![
                workspace.name.clone(),
                workspace.machine.clone(),
                workspace.repo.display().to_string(),
                workspace.startup.clone().unwrap_or_default(),
            ]
        })
        .collect();

    let mut out = if rows.is_empty() {
        String::new()
    } else {
        table(&["WORKSPACE", "MACHINE", "REPO", "STARTUP"], &rows)
    };
    out.push_str(&format!(
        "\n{} workspace{}\n",
        workspaces.len(),
        if workspaces.len() == 1 { "" } else { "s" }
    ));

    for unusable in &listing.unusable {
        out.push_str(&format!(
            "  {} unusable: {}\n",
            unusable.name,
            chain(&unusable.error)
        ));
    }
    out
}

/// The chain `report_error` prints, on one line: a footer under a table has no
/// second line to give it, and the useful detail is a level or two down.
fn chain(err: &dyn std::error::Error) -> String {
    let mut out = err.to_string();
    let mut source = err.source();
    while let Some(cause) = source {
        out.push_str(&format!(": {cause}"));
        source = cause.source();
    }
    out
}

/// The count sits under the table and names the directory that was listed,
/// because `$HOME` was resolved on the far side and this is where the operator
/// reads which one it is.
fn render_dirs(listing: &dirs::Listing) -> String {
    let rows: Vec<Vec<String>> = listing
        .entries
        .iter()
        // The verb is `ls dirs`: files are in the listing for the dashboard's
        // picker (Y-414), and a directory is still the only thing to choose.
        .filter(|entry| entry.kind == dirs::Kind::Dir)
        .map(|entry| {
            vec![
                entry.name.clone(),
                if entry.repo { "repo" } else { "" }.to_owned(),
                // Empty for a directory that is not a repository *and* for one
                // whose repository has no origin — the two the library leaves
                // together, and neither is something to act on.
                entry.origin.clone().unwrap_or_default(),
            ]
        })
        .collect();

    let mut out = if rows.is_empty() {
        String::new()
    } else {
        table(&["NAME", "REPO", "ORIGIN"], &rows)
    };
    out.push_str(&format!(
        "\n{} director{} in {} on {}\n",
        rows.len(),
        if rows.len() == 1 { "y" } else { "ies" },
        listing.path,
        listing.machine
    ));
    if !listing.access {
        out.push_str("the login account cannot read this directory\n");
    }
    if listing.truncated {
        out.push_str(&format!(
            "the machine stopped at {} entries; name a path to reach the rest\n",
            dirs::CAP
        ));
    }
    out
}

fn render_sessions(machines: &[MachineSessions]) -> String {
    let rows: Vec<Vec<String>> = machines
        .iter()
        .filter_map(|machine| {
            machine
                .sessions
                .as_ref()
                .ok()
                .map(|s| (&machine.machine, s))
        })
        .flat_map(|(name, sessions)| {
            sessions.iter().map(move |session| {
                vec![
                    name.clone(),
                    session.name.clone(),
                    session.windows.to_string(),
                    session.attached.to_string(),
                    session.created.clone(),
                ]
            })
        })
        .collect();

    let mut out = if rows.is_empty() {
        String::new()
    } else {
        table(
            &["MACHINE", "SESSION", "WINDOWS", "ATTACHED", "CREATED"],
            &rows,
        )
    };

    let answered = machines.iter().filter(|m| m.sessions.is_ok()).count();
    out.push_str(&format!(
        "\n{} session{} on {answered} of {} machines\n",
        rows.len(),
        if rows.len() == 1 { "" } else { "s" },
        machines.len()
    ));

    for machine in machines.iter().filter(|m| m.sessions.is_err()) {
        if let Err(err) = &machine.sessions {
            out.push_str(&format!("  {} unreachable: {err}\n", machine.machine));
        }
    }
    out
}

/// The tailnet as a table. Advisory only — ADR-0009 keeps `~/.ssh/config`
/// authoritative over what a name means, so this reports and never gates.
fn render_machines(machines: &[MachineInfo]) -> String {
    let rows: Vec<Vec<String>> = machines.iter().map(row).collect();
    let mut out = table(&["MACHINE", "OS", "STATUS", "LAST SEEN"], &rows);

    // Counting *online* is what stops the dual boot reading as two, without
    // guessing which nodes share a box — `HostName` would pair the phones too.
    let online = machines.iter().filter(|m| m.online).count();
    out.push_str(&format!("\n{} machines, {online} online\n", machines.len()));
    out
}

fn row(machine: &MachineInfo) -> Vec<String> {
    vec![
        machine.name.clone(),
        machine.os.to_string(),
        status(machine),
        // I-39: on an online peer `LastSeen` is noise — it may hold a real
        // timestamp or the zero time, and neither reports reachability.
        if machine.online {
            String::new()
        } else {
            machine.last_seen.clone().unwrap_or_default()
        },
    ]
}

/// I-39: expired is a third state — the node cannot re-authenticate itself.
fn status(machine: &MachineInfo) -> String {
    let reachable = if machine.online { "online" } else { "offline" };
    if machine.expired {
        format!("{reachable}, key expired")
    } else {
        reachable.to_string()
    }
}

/// Column-aligned, no line ending in whitespace.
fn table(headings: &[&str], rows: &[Vec<String>]) -> String {
    let mut widths: Vec<usize> = headings.iter().map(|h| h.chars().count()).collect();
    for row in rows {
        for (width, cell) in widths.iter_mut().zip(row) {
            *width = (*width).max(cell.chars().count());
        }
    }

    let headings: Vec<String> = headings.iter().map(|h| (*h).to_owned()).collect();
    let mut out = String::new();
    for row in std::iter::once(&headings).chain(rows) {
        let padded: Vec<String> = row
            .iter()
            .zip(&widths)
            .map(|(cell, width)| format!("{cell:<width$}", width = *width))
            .collect();
        out.push_str(padded.join("  ").trim_end());
        out.push('\n');
    }
    out
}

/// Every part is load-bearing: the session is remote, the login shell cannot
/// find tmux (I-34), `-t` forwards a `TERM` the far side may lack (I-36), and
/// zsh eats an unquoted `=name` (I-35). `term` is already known to be one the
/// far side has, so setting it here is passing through rather than pinning.
///
/// The remote half comes from the library so that what a user copies and what
/// `yantra attach` runs cannot drift apart.
fn attach_hint(machine: &str, tmux: &str, session: &str, term: &str) -> String {
    format!(
        "ssh {machine} -t \"{}\"",
        attach::remote_command(tmux, session, term)
    )
}

/// **This command does not return.** `exec` replaces the process with `ssh`, so
/// from here on the exit code, the signals and the terminal are `ssh`'s and
/// tmux's — which is the whole point, and the reason `attach` is the one verb
/// outside the exit-code contract in this crate's notes.
///
/// `exec` rather than spawn-and-wait deliberately: a supervising parent would
/// have to forward `SIGWINCH`, relay signals and reap a child, all to add
/// nothing. Replacing the image means there is no parent to get any of it wrong.
#[cfg(unix)]
fn hand_over(machine: &str, remote: &str) -> ExitCode {
    use std::os::unix::process::CommandExt as _;

    // `exec` only returns when it failed, so anything after it is the error path.
    // I-63: `--` keeps a name beginning with `-` from being read as an option.
    let err = std::process::Command::new("ssh")
        .arg("-t")
        .arg("--")
        .arg(machine)
        .arg(remote)
        .exec();
    eprintln!("yantra: could not run ssh: {err}");
    ExitCode::FAILURE
}

/// Windows has no `exec`, and Q4 is deliberately open — but it also has no tmux
/// to attach to (R-7), so refusing here forecloses nothing that works today.
#[cfg(not(unix))]
fn hand_over(machine: &str, remote: &str) -> ExitCode {
    eprintln!(
        "yantra: attach needs a unix host; run it yourself:\n  ssh {machine} -t \"{remote}\""
    );
    ExitCode::FAILURE
}

async fn attach(name: &str) -> ExitCode {
    let plan = match attach::plan(name, &local_term()).await {
        Ok(plan) => plan,
        Err(err) => {
            report_error(&err);
            return ExitCode::FAILURE;
        }
    };

    // Asked before handing over, because `ssh -t` without one degrades into a
    // non-interactive session that attaches to nothing and says why in a way
    // nobody reads.
    if !std::io::stdin().is_terminal() {
        eprintln!("yantra: attach needs a terminal — nothing is reading this session");
        return ExitCode::FAILURE;
    }

    let machine = &plan.machine;
    if let Chosen::Substituted { wanted } = &plan.term {
        println!("{}", downgrade_notice(machine, wanted));
    }
    hand_over(
        machine,
        &attach::remote_command(&plan.tmux.command(), &plan.session, plan.term.term()),
    )
}

/// `attach`'s path for a thread's terminal session (Y-498). Asked first, so no
/// session is opened for a caller with no terminal.
async fn chat_terminal(workspace: &str, thread: &str) -> ExitCode {
    if !std::io::stdin().is_terminal() {
        eprintln!("yantra: chat terminal needs a terminal — nothing would read the shell");
        return ExitCode::FAILURE;
    }
    let opened = match thread::terminal_for(workspace, thread).await {
        Ok(opened) => opened,
        Err(err) => {
            report_error(&err);
            return ExitCode::FAILURE;
        }
    };
    let plan = match attach::plan_on(&opened.machine, &opened.session, &local_term()).await {
        Ok(plan) => plan,
        Err(err) => {
            report_error(&err);
            return ExitCode::FAILURE;
        }
    };
    if let Chosen::Substituted { wanted } = &plan.term {
        println!("{}", downgrade_notice(&plan.machine, wanted));
    }
    hand_over(
        &plan.machine,
        &attach::remote_command(plan.tmux.path(), &plan.session, plan.term.term()),
    )
}

/// The library never prints (ADR-0005), so rendering the chain is the CLI's job.
/// `source` matters here: the useful detail is usually a level or two down.
fn report_error(err: &dyn std::error::Error) {
    eprintln!("yantra: {err}");
    let mut source = err.source();
    while let Some(cause) = source {
        eprintln!("  caused by: {cause}");
        source = cause.source();
    }
}

#[cfg(test)]
// `expect` in a test is a deliberate abort with a message; the workspace lint
// targets code that ships, where the same call would take the process down.
#[allow(clippy::expect_used)]
mod tests {
    use super::*;
    use yantra_core::inventory::Os;
    use yantra_core::tmux::Summary;
    use yantra_core::workspace::Workspace;

    /// clap's own check: conflicting flags, duplicate names, bad defaults.
    #[test]
    fn the_command_tree_is_well_formed() {
        Cli::command().debug_assert();
    }

    #[test]
    fn the_expiring_note_names_the_opt_out() {
        let note = expiring_note();
        assert!(note.contains("github.com/settings/developers"), "{note}");
        assert!(note.contains("Optional features"), "{note}");
        assert!(
            note.contains("opt out of user-to-server token expiration"),
            "{note}"
        );
    }

    #[test]
    fn forget_host_key_needs_a_machine() {
        let parsed = Cli::try_parse_from(["yantra", "forget-host-key", "pi"])
            .expect("`forget-host-key <machine>` parses");
        assert!(matches!(
            parsed.command,
            Some(Command::ForgetHostKey { machine }) if machine == "pi"
        ));
        assert!(Cli::try_parse_from(["yantra", "forget-host-key"]).is_err());
    }

    /// Y-713: these are the commands whose version is checked against yantrad.
    #[test]
    fn a_command_that_names_a_daemon_says_which() {
        let daemon = |args: &[&str]| {
            let parsed = Cli::try_parse_from(args).expect("the command parses");
            parsed
                .command
                .as_ref()
                .and_then(Command::daemon)
                .map(str::to_owned)
        };
        let at = Some("http://x:7717".to_owned());
        assert_eq!(daemon(&["yantra", "mcp", "--daemon", "http://x:7717"]), at);
        assert_eq!(daemon(&["yantra", "dash", "--daemon", "http://x:7717"]), at);
        assert_eq!(
            daemon(&["yantra", "room", "ls", "--daemon", "http://x:7717"]),
            at
        );
        assert_eq!(
            daemon(&[
                "yantra",
                "room",
                "post",
                "r",
                "hi",
                "--daemon",
                "http://x:7717"
            ]),
            at
        );
        assert_eq!(daemon(&["yantra", "about"]), None);
        assert_eq!(daemon(&["yantra", "chat", "rm", "w", "t"]), None);
    }

    #[test]
    fn mcp_needs_the_daemons_address() {
        assert!(matches!(
            Cli::try_parse_from(["yantra", "passkey", "code"]).map(|cli| cli.command),
            Ok(Some(Command::Passkey {
                action: PasskeyAction::Code
            }))
        ));
        assert!(matches!(
            Cli::try_parse_from(["yantra", "passkey", "list"]).map(|cli| cli.command),
            Ok(Some(Command::Passkey {
                action: PasskeyAction::List
            }))
        ));
        assert!(matches!(
            Cli::try_parse_from(["yantra", "passkey", "remove", "Biswa's iPhone"]).map(|cli| cli.command),
            Ok(Some(Command::Passkey { action: PasskeyAction::Remove { name } })) if name == "Biswa's iPhone"
        ));
        assert!(Cli::try_parse_from(["yantra", "passkey", "remove"]).is_err());
        assert!(matches!(
            Cli::try_parse_from(["yantra", "session", "revoke", "ab12"]).map(|cli| cli.command),
            Ok(Some(Command::Session { action: SessionAction::Revoke { id } })) if id == "ab12"
        ));
        assert!(Cli::try_parse_from(["yantra", "session", "revoke"]).is_err());
        assert!(matches!(
            Cli::try_parse_from(["yantra", "session", "read", "walk"]).map(|cli| cli.command),
            Ok(Some(Command::Session { action: SessionAction::Read { name } })) if name == "walk"
        ));
        assert!(Cli::try_parse_from(["yantra", "session", "read"]).is_err());
        let parsed = Cli::try_parse_from(["yantra", "mcp", "--daemon", "http://x:7717"])
            .expect("`mcp --daemon <url>` parses");
        assert!(matches!(
            parsed.command,
            Some(Command::Mcp { daemon: Some(daemon) }) if daemon == "http://x:7717"
        ));
        // ADR-0049 decision 11: with no daemon it uses the hub's socket.
        let parsed = Cli::try_parse_from(["yantra", "mcp"]).expect("`mcp` alone parses");
        assert!(matches!(
            parsed.command,
            Some(Command::Mcp { daemon: None })
        ));
    }

    /// ADR-0049 decisions 11 and 13: the verbs a delegate and the owner type
    /// on the hub.
    #[test]
    fn the_delegation_verbs_parse() {
        let parse = |args: &[&str]| {
            Cli::try_parse_from(["yantra"].iter().chain(args)).map(|parsed| parsed.command)
        };

        assert!(matches!(
            parse(&["chat", "new", "site", "--prompt", "fix it"]),
            Ok(Some(Command::Chat {
                action: ChatAction::New { workspace: Some(workspace), issue: None, home: None, daemon: None, prompt: Some(prompt) },
            })) if workspace == "site" && prompt == "fix it"
        ));
        assert!(matches!(
            parse(&["chat", "new", "site", "--issue", "o/r#7", "--prompt", "fix it"]),
            Ok(Some(Command::Chat {
                action: ChatAction::New { issue: Some(issue), prompt: Some(_), .. },
            })) if issue.to_string() == "o/r#7"
        ));
        assert!(matches!(
            parse(&["chat", "send", "0a1b", "--prompt", "and the docs"]),
            Ok(Some(Command::Chat { action: ChatAction::Send { thread, prompt } }))
                if thread == "0a1b" && prompt == "and the docs"
        ));
        assert!(
            parse(&["chat", "send", "0a1b"]).is_err(),
            "a prompt is needed"
        );
        assert!(matches!(
            parse(&["chat", "stop", "0a1b"]),
            Ok(Some(Command::Chat { action: ChatAction::Stop { thread } })) if thread == "0a1b"
        ));
        assert!(matches!(
            parse(&["delegation", "list"]),
            Ok(Some(Command::Delegation {
                action: DelegationAction::List
            }))
        ));
        assert!(matches!(
            parse(&["delegation", "revoke", "biswa"]),
            Ok(Some(Command::Delegation { action: DelegationAction::Revoke { account } }))
                if account == "biswa"
        ));
        assert!(parse(&["delegation", "revoke"]).is_err());
        // No CLI verb makes a delegation (decision 3).
        assert!(parse(&["delegation", "approve", "biswa"]).is_err());
        assert!(parse(&["delegation", "new", "biswa"]).is_err());
    }

    #[test]
    fn room_resume_needs_a_room_and_the_daemons_address() {
        let parsed = Cli::try_parse_from([
            "yantra",
            "room",
            "resume",
            "r2",
            "--daemon",
            "http://x:7717",
        ])
        .expect("`room resume <room> --daemon <url>` parses");
        assert!(matches!(
            parsed.command,
            Some(Command::Room { action: RoomAction::Resume { room, daemon } })
                if room == "r2" && daemon == "http://x:7717"
        ));
        assert!(Cli::try_parse_from(["yantra", "room", "resume", "r2"]).is_err());
        assert!(Cli::try_parse_from(["yantra", "room", "resume", "--daemon", "x"]).is_err());
    }

    #[test]
    fn room_post_needs_a_room_a_text_and_the_daemons_address() {
        let parsed = Cli::try_parse_from([
            "yantra",
            "room",
            "post",
            "r2",
            "carry on",
            "--daemon",
            "http://x:7717",
        ])
        .expect("`room post <room> <text> --daemon <url>` parses");
        assert!(matches!(
            parsed.command,
            Some(Command::Room { action: RoomAction::Post { room, text, daemon } })
                if room == "r2" && text == "carry on" && daemon == "http://x:7717"
        ));
        assert!(Cli::try_parse_from(["yantra", "room", "post", "r2", "--daemon", "x"]).is_err());
        assert!(Cli::try_parse_from(["yantra", "room", "post", "r2", "hi"]).is_err());
    }

    #[tokio::test]
    async fn room_post_refuses_a_bad_name_before_asking_the_daemon() {
        let code = room_post(
            "Bad Name".to_owned(),
            "hi".to_owned(),
            "http://127.0.0.1:9".to_owned(),
        )
        .await;
        assert_eq!(code, ExitCode::FAILURE);
    }

    #[test]
    fn the_room_definition_verbs_parse() {
        let parse = |args: &[&str]| {
            Cli::try_parse_from(["yantra", "room"].iter().chain(args).copied())
                .map(|cli| cli.command)
        };
        assert!(matches!(
            parse(&["new", "r2", "--workspace", "web", "--brief", "b", "--base", "main", "--daemon", "d"]),
            Ok(Some(Command::Room { action: RoomAction::New { room, workspace, brief, base, daemon } }))
                if room == "r2" && workspace == "web" && brief.as_deref() == Some("b")
                    && base.as_deref() == Some("main") && daemon == "d"
        ));
        assert!(matches!(
            parse(&["new", "r2", "--workspace", "web", "--daemon", "d"]),
            Ok(Some(Command::Room {
                action: RoomAction::New {
                    brief: None,
                    base: None,
                    ..
                }
            }))
        ));
        assert!(
            parse(&["new", "r2", "--daemon", "d"]).is_err(),
            "a room needs a workspace"
        );
        assert!(matches!(
            parse(&["ls", "--daemon", "d"]),
            Ok(Some(Command::Room {
                action: RoomAction::Ls { .. }
            }))
        ));
        assert!(matches!(
            parse(&["show", "r2", "--daemon", "d"]),
            Ok(Some(Command::Room { action: RoomAction::Show { room, .. } })) if room == "r2"
        ));
        assert!(matches!(
            parse(&["edit", "r2", "--brief", "", "--daemon", "d"]),
            Ok(Some(Command::Room { action: RoomAction::Edit { brief, .. } })) if brief.is_empty()
        ));
        assert!(
            parse(&["edit", "r2", "--daemon", "d"]).is_err(),
            "edit needs a brief"
        );
        assert!(matches!(
            parse(&["rm", "r2", "--daemon", "d"]),
            Ok(Some(Command::Room { action: RoomAction::Rm { room, .. } })) if room == "r2"
        ));
        for verb in [&["ls"][..], &["show", "r2"], &["rm", "r2"]] {
            assert!(parse(verb).is_err(), "{verb:?} needs the daemon");
        }
    }

    #[test]
    fn the_layout_verbs_parse() {
        let parse = |args: &[&str]| {
            Cli::try_parse_from(["yantra", "layout"].iter().chain(args).copied())
                .map(|cli| cli.command)
        };
        assert!(matches!(
            parse(&["show"]),
            Ok(Some(Command::Layout {
                action: LayoutAction::Show
            }))
        ));
        assert!(matches!(
            parse(&["set", "-"]),
            Ok(Some(Command::Layout { action: LayoutAction::Set { file } })) if file == Path::new("-")
        ));
        assert!(matches!(
            parse(&["set", "mine.json"]),
            Ok(Some(Command::Layout { action: LayoutAction::Set { file } })) if file == Path::new("mine.json")
        ));
        assert!(parse(&["set"]).is_err(), "set needs a file");
        assert!(parse(&["show", "x"]).is_err());
        assert!(parse(&[]).is_err());
    }

    #[test]
    fn layout_set_refuses_a_file_that_is_not_a_layout_before_writing() {
        let file = std::env::temp_dir().join(format!("yantra-layout-set-{}", std::process::id()));
        std::fs::write(&file, r#"{"v":2}"#).expect("written");
        assert_eq!(layout_set(&file), ExitCode::FAILURE);
        assert_eq!(
            layout_set(&file.with_extension("absent")),
            ExitCode::FAILURE
        );
    }

    #[tokio::test]
    async fn a_room_definition_verb_refuses_a_bad_name_before_asking_the_daemon() {
        let code = room_verb(
            "rm",
            Some("Bad Name"),
            || unreachable!("the daemon is not asked"),
            |_| {},
        )
        .await;
        assert_eq!(code, ExitCode::FAILURE);
    }

    #[test]
    fn a_room_view_names_its_home_and_keeps_escapes_out_of_the_terminal() {
        let view = room_view(&serde_json::json!({
            "name": "r2", "workspace": "web", "brief": "Ship it.", "base": null,
            "log": [{"seq": 1, "from": "yantrad", "text": "restarted"},
                    {"seq": 2, "from": "alpha", "text": "\u{1b}[2Jgone\nnext"}]
        }));
        assert_eq!(
            view,
            "room r2\nworkspace web\nbrief Ship it.\n   1 yantrad: restarted\n   2 alpha: \u{fffd}[2Jgone\nnext\n"
        );
        assert_eq!(room_table(&serde_json::json!([])), "no rooms\n");
        let table = room_table(&serde_json::json!([
            {"name": "r2", "workspace": null, "members": 1, "messages": 3, "spent": 3, "budget": 20, "paused": true}
        ]));
        assert!(
            table.contains("(made by an agent)") && table.ends_with("3/20  paused\n"),
            "{table}"
        );
    }

    #[test]
    fn why_needs_a_workspace_or_a_target_and_the_daemons_address() {
        let parsed = Cli::try_parse_from(["yantra", "why", "demo", "--daemon", "http://x:7717"])
            .expect("`why <workspace> --daemon <url>` parses");
        assert!(matches!(
            parsed.command,
            Some(Command::Why { workspace: Some(workspace), repo: None, path: None, daemon })
                if workspace == "demo" && daemon == "http://x:7717"
        ));
        let parsed =
            Cli::try_parse_from(["yantra", "why", "--repo", "o/n", "--daemon", "http://x"])
                .expect("`why --repo owner/name --daemon <url>` parses");
        assert!(matches!(
            parsed.command,
            Some(Command::Why { workspace: None, repo: Some(placement::Wanted::Repo(slug)), .. })
                if slug == "o/n"
        ));
        assert!(Cli::try_parse_from(["yantra", "why", "--path", "/srv", "--daemon", "x"]).is_ok());
        assert!(Cli::try_parse_from(["yantra", "why", "demo"]).is_err());
        assert!(Cli::try_parse_from(["yantra", "why", "--daemon", "http://x:7717"]).is_err());
        assert!(Cli::try_parse_from(["yantra", "why", "--repo", "n", "--daemon", "x"]).is_err());
        assert!(
            Cli::try_parse_from([
                "yantra", "why", "--repo", "o/n", "--path", "/s", "--daemon", "x"
            ])
            .is_err()
        );
    }

    #[test]
    fn history_stage_parses() {
        let cli = Cli::try_parse_from(["yantra", "history", "stage"]).expect("parses");
        assert!(matches!(
            cli.command,
            Some(Command::History {
                action: HistoryAction::Stage
            })
        ));
    }

    #[test]
    fn history_extract_parses() {
        let cli = Cli::try_parse_from([
            "yantra",
            "history",
            "extract",
            "--decision",
            "session-state",
            "--out",
            "d",
            "f",
        ])
        .expect("parses");
        assert!(matches!(
            cli.command,
            Some(Command::History {
                action: HistoryAction::Extract {
                    decision: Decision::SessionState,
                    out,
                    folder,
                }
            }) if out == Path::new("d") && folder == Path::new("f")
        ));
        assert!(
            Cli::try_parse_from(["yantra", "history", "extract", "--out", "d", "f"]).is_err(),
            "the decision is required"
        );
    }

    #[test]
    fn the_extract_summary_has_one_line_per_count() {
        let report = extract::Report {
            ask_user_question: 2,
            judge: 3,
            skipped_blocked: 1,
            dropped_by_gitleaks: vec![PathBuf::from("a")],
            unparsed_lines: 4,
            ..extract::Report::default()
        };
        assert_eq!(
            render_extract(&report),
            "rows:               5\n  ask_user_question: 2\n  judge:             3\n\
             skipped (blocked):  1\ndropped (gitleaks): 1\nunparsed lines:     4\n\
             unreadable files:   0\n"
        );
    }

    #[test]
    fn the_history_summary_has_one_line_per_class() {
        let report = history::Report {
            written: vec![PathBuf::from("a"), PathBuf::from("b")],
            unchanged: 7,
            redactions: 3,
            ..history::Report::default()
        };
        assert_eq!(
            render_history(&report),
            "written:    2\nunchanged:  7\nremoved:    0\nfailed:     0\nredactions: 3\n"
        );
    }

    /// `--agent` is a value enum rather than a flag, so the spelling users type
    /// is part of the contract and `debug_assert` does not check it.
    #[test]
    fn the_agent_flag_takes_a_named_agent_and_is_optional() {
        let with = Cli::try_parse_from(["yantra", "up", "demo", "--agent", "claude"])
            .expect("`--agent claude` parses");
        assert!(matches!(
            with.command,
            Some(Command::Up {
                agent: Some(AgentArg::Claude),
                ..
            })
        ));

        let without =
            Cli::try_parse_from(["yantra", "up", "demo"]).expect("no agent is the default");
        assert!(matches!(
            without.command,
            Some(Command::Up { agent: None, .. })
        ));

        assert!(
            Cli::try_parse_from(["yantra", "up", "demo", "--agent", "aider"]).is_err(),
            "an agent Yantra does not ship must be refused by name, not started"
        );
    }

    /// The message is the whole of what is required: a title and a priority are
    /// ntfy's headers, and 1–5 is the scale it documents, so a 9 is refused here
    /// rather than by a relay on a box nobody is looking at.
    #[test]
    fn notify_takes_a_message_and_bounds_the_priority() {
        let plain =
            Cli::try_parse_from(["yantra", "notify", "needs you"]).expect("a body is enough");
        assert!(matches!(
            plain.command,
            Some(Command::Notify {
                title: None,
                priority: None,
                ..
            })
        ));

        let dressed = Cli::try_parse_from([
            "yantra",
            "notify",
            "needs you",
            "--title",
            "api",
            "--priority",
            "5",
        ])
        .expect("a title and a priority parse");
        assert!(matches!(
            dressed.command,
            Some(Command::Notify {
                priority: Some(5),
                ..
            })
        ));

        assert!(
            Cli::try_parse_from(["yantra", "notify", "hi", "--priority", "9"]).is_err(),
            "a priority ntfy has no meaning for is refused by name"
        );
        assert!(Cli::try_parse_from(["yantra", "notify"]).is_err());
    }

    /// Y-851: a `~/…` reaches the library as typed, because only the machine
    /// knows its own home. `clone --into` has its own test below.
    #[test]
    fn a_path_under_home_is_left_for_the_machine_to_complete() {
        let parsed = |args: &[&str]| Cli::try_parse_from(args).expect("parses").command;

        assert!(matches!(
            parsed(&["yantra", "probe", "mac", "~/src/r"]),
            Some(Command::Probe { ref path, .. }) if path == "~/src/r"
        ));
        assert!(matches!(
            parsed(&["yantra", "ls", "dirs", "mac", "~/src"]),
            Some(Command::Ls {
                target: LsTarget::Dirs { path: Some(ref path), .. }
            }) if path == "~/src"
        ));
        assert!(matches!(
            parsed(&["yantra", "new", "w", "--machine", "mac", "--repo", "~/src/r"]),
            Some(Command::New { ref repo, .. }) if repo == Path::new("~/src/r")
        ));
        assert!(matches!(
            parsed(&["yantra", "edit", "w", "--repo", "~/src/r"]),
            Some(Command::Edit { repo: Some(ref repo), .. }) if repo == Path::new("~/src/r")
        ));
    }

    /// The fleet may be asleep when a workspace is written: only a `~/…` repo
    /// needs its machine, and this name resolves to none.
    #[tokio::test]
    async fn a_repo_that_is_not_under_home_asks_no_machine() {
        let repo = repo_on("no-such-machine.invalid", Path::new("/srv/x")).await;
        assert_eq!(repo.expect("unchanged"), Path::new("/srv/x"));
    }

    /// Every field is optional on its own and at least one is mandatory
    /// together, because `yantra edit demo` asks for nothing and a verb that
    /// silently did nothing would read as one that worked.
    #[test]
    fn edit_takes_any_field_but_needs_at_least_one() {
        let one = Cli::try_parse_from(["yantra", "edit", "demo", "--repo", "/srv/x"])
            .expect("one field is enough");
        assert!(matches!(
            one.command,
            Some(Command::Edit {
                machine: None,
                startup: None,
                no_startup: false,
                ..
            })
        ));

        Cli::try_parse_from([
            "yantra",
            "edit",
            "demo",
            "--machine",
            "mac",
            "--startup",
            "nvim",
        ])
        .expect("several fields at once");
        assert!(
            Cli::try_parse_from(["yantra", "edit", "demo"]).is_err(),
            "an edit that names no field has nothing to do"
        );
    }

    /// The two ways to spell a `startup` are mutually exclusive: `--startup ''`
    /// is refused by the library, so clearing one needs its own flag rather than
    /// an empty value, and asking for both at once is a contradiction.
    #[test]
    fn a_startup_can_be_set_or_dropped_but_not_both() {
        let dropped = Cli::try_parse_from(["yantra", "edit", "demo", "--no-startup"])
            .expect("`--no-startup` parses");
        assert!(matches!(
            dropped.command,
            Some(Command::Edit {
                no_startup: true,
                startup: None,
                ..
            })
        ));

        assert!(
            Cli::try_parse_from([
                "yantra",
                "edit",
                "demo",
                "--startup",
                "nvim",
                "--no-startup"
            ])
            .is_err(),
            "setting and dropping the same field is not an instruction"
        );
    }

    /// `resume` takes a workspace and nothing else — which agent to continue is
    /// the workspace's business, and *which conversation* is claude's.
    #[test]
    fn resume_takes_a_workspace_and_no_flags() {
        let parsed = Cli::try_parse_from(["yantra", "resume", "demo"]).expect("`resume` parses");
        assert!(matches!(
            parsed.command,
            Some(Command::Resume { workspace }) if workspace == "demo"
        ));
        assert!(
            Cli::try_parse_from(["yantra", "resume"]).is_err(),
            "a resume with no workspace must be an argument error, not a guess"
        );
        assert!(
            Cli::try_parse_from(["yantra", "resume", "demo", "--agent", "claude"]).is_err(),
            "there is no agent to choose when continuing one that already ran"
        );
    }

    /// The bytes come from stdin and from nowhere else. A `--file` or an
    /// inline argument would be a second way to say the same thing, and a
    /// workspace file with a newline in it is not an argument.
    #[test]
    fn repair_takes_a_workspace_and_reads_the_file_from_stdin() {
        let parsed = Cli::try_parse_from(["yantra", "repair", "demo"]).expect("`repair` parses");
        assert!(matches!(
            parsed.command,
            Some(Command::Repair { workspace }) if workspace == "demo"
        ));
        assert!(Cli::try_parse_from(["yantra", "repair"]).is_err());
        assert!(
            Cli::try_parse_from(["yantra", "repair", "demo", "--file", "x.toml"]).is_err(),
            "there is one way to hand it bytes"
        );
    }

    #[test]
    fn logs_defaults_to_a_window_rather_than_the_whole_transcript() {
        let default = Cli::try_parse_from(["yantra", "logs", "demo"]).expect("a bare logs parses");
        assert!(matches!(
            default.command,
            Some(Command::Logs { lines: 20, .. })
        ));
        let asked = Cli::try_parse_from(["yantra", "logs", "demo", "-n", "5"]).expect("-n parses");
        assert!(matches!(
            asked.command,
            Some(Command::Logs { lines: 5, .. })
        ));
    }

    /// A turn with no tool call must not print an empty `tool:` line, and a
    /// multi-line answer must stay one turn.
    #[test]
    fn a_turn_renders_as_one_block_whether_or_not_it_used_tools() {
        let rendered = render_logs(&logs::Transcript {
            path: "/h/.claude/projects/-srv-repo/an-id.jsonl".to_owned(),
            modified: 1_000,
            now: 1_004,
            total: 8,
            entries: vec![
                logs::Entry {
                    who: logs::Who::User,
                    at: Some("2026-07-28T18:20:30.543Z".to_owned()),
                    text: "fix the test".to_owned(),
                    tools: Vec::new(),
                },
                logs::Entry {
                    who: logs::Who::Assistant,
                    at: Some("2026-07-28T18:20:34.000Z".to_owned()),
                    text: "Looking at it.\nTwo lines.".to_owned(),
                    tools: vec![
                        logs::Call {
                            name: "Read".to_owned(),
                            target: Some("/srv/repo/src/api.ts".to_owned()),
                        },
                        logs::Call {
                            name: "SendUserFile".to_owned(),
                            target: None,
                        },
                    ],
                },
            ],
        });
        assert!(rendered.contains("last write: 4s ago"), "{rendered}");
        // The zone is part of the contract: the instant is the agent machine's
        // UTC, not the reader's local time.
        assert!(
            rendered.contains("18:20:30Z  you     fix the test"),
            "{rendered}"
        );
        assert!(
            rendered.contains("tool: Read /srv/repo/src/api.ts\n"),
            "{rendered}"
        );
        assert!(
            rendered.contains("tool: SendUserFile\n"),
            "a call with no target is its name alone: {rendered}"
        );
        assert_eq!(
            rendered.matches("tool:").count(),
            2,
            "a turn with no tools gets no tool line: {rendered}"
        );
        assert!(
            rendered.contains("\n                   Two lines."),
            "a wrapped answer stays one turn: {rendered}"
        );
    }

    /// The transcript exists and has nothing in it — the state right after
    /// `up --agent claude`, and not an error.
    #[test]
    fn an_empty_transcript_says_so_rather_than_printing_a_bare_header() {
        let rendered = render_logs(&logs::Transcript {
            path: "/h/x.jsonl".to_owned(),
            modified: 1_000,
            now: 1_000,
            total: 0,
            entries: Vec::new(),
        });
        assert!(rendered.contains("nothing has been said"), "{rendered}");
    }

    /// A workspace and nothing else: which session is the pane's business, and
    /// there is no window to choose because the answer is the whole session.
    #[test]
    fn tokens_takes_a_workspace_and_no_window() {
        let parsed = Cli::try_parse_from(["yantra", "tokens", "demo"]).expect("`tokens` parses");
        assert!(matches!(
            parsed.command,
            Some(Command::Tokens { workspace }) if workspace == "demo"
        ));
        assert!(
            Cli::try_parse_from(["yantra", "tokens", "demo", "-n", "5"]).is_err(),
            "a window would be a different question from what the session spent"
        );
    }

    fn one_model(model: &str, counts: tokens::Counts) -> tokens::Spend {
        tokens::Spend {
            path: "/h/.claude/projects/-srv-repo/s.jsonl".to_owned(),
            by_model: [(model.to_owned(), counts)].into_iter().collect(),
            fast: 0,
        }
    }

    /// The four counts as Claude Code recorded them, and the one figure that is
    /// derived — which never appears without the day it was priced at (Y-182).
    #[test]
    fn the_counts_are_reported_and_the_cost_carries_the_date_it_was_priced_at() {
        let rendered = render_tokens(&one_model(
            "claude-opus-5",
            tokens::Counts {
                responses: 66,
                input: 1_434,
                output: 49_118,
                cache_write: 239_765,
                cache_write_1h: 0,
                cache_read: 7_492_711,
            },
        ));
        assert!(rendered.contains("transcript: /h/.claude"), "{rendered}");
        assert!(rendered.contains("input             1,434"), "{rendered}");
        assert!(rendered.contains("cache read    7,492,711"), "{rendered}");
        assert!(
            rendered.contains("claude-opus-5    66 responses"),
            "{rendered}"
        );
        // 1,434 * $5 + 49,118 * $25 + 239,765 * $6.25 + 7,492,711 * $0.50, all
        // per million.
        assert!(rendered.contains("$6.48"), "{rendered}");
        assert!(
            rendered.ends_with(&format!("$6.48 at prices of {}\n", price::AS_OF)),
            "a figure with no date beside it is the failure this row exists to \
             prevent: {rendered}"
        );
        for line in rendered.lines() {
            assert_eq!(line, line.trim_end(), "trailing space in {line:?}");
        }
    }

    /// Models do not share a rate, so a transcript with two of them is priced
    /// twice and added — never at whichever rate came first.
    #[test]
    fn two_models_are_priced_separately_and_summed() {
        let spend = tokens::Spend {
            path: "/x".to_owned(),
            by_model: [
                (
                    "claude-opus-5".to_owned(),
                    tokens::Counts {
                        responses: 1,
                        output: 1_000_000,
                        ..tokens::Counts::default()
                    },
                ),
                (
                    "claude-haiku-4-5-20251001".to_owned(),
                    tokens::Counts {
                        responses: 1,
                        output: 1_000_000,
                        ..tokens::Counts::default()
                    },
                ),
            ]
            .into_iter()
            .collect(),
            fast: 0,
        };
        let rendered = render_tokens(&spend);
        assert!(rendered.contains("$25.00"), "opus output: {rendered}");
        assert!(rendered.contains("$5.00"), "haiku output: {rendered}");
        assert!(rendered.contains("$30.00 at prices of"), "{rendered}");
    }

    /// A model the table does not carry is shown as unpriced and left out of
    /// the figure, with a line saying so — the difference between *we do not
    /// know what this cost* and *this cost nothing*.
    #[test]
    fn an_unpriced_model_is_named_rather_than_counted_as_free() {
        let rendered = render_tokens(&one_model(
            "claude-opus-9",
            tokens::Counts {
                responses: 2,
                output: 1_000_000,
                ..tokens::Counts::default()
            },
        ));
        assert!(rendered.contains('—'), "{rendered}");
        // Y-199: this asserted `$0.00 at prices of`, which is what the test's
        // own name says it must not do. A sum over nothing is zero, and a zero
        // beside a date reads as a session that cost nothing.
        assert!(
            rendered.contains("carries none of the models above"),
            "{rendered}"
        );
        assert!(!rendered.contains("$0.00"), "{rendered}");
    }

    /// One priced model beside one that is not: the figure is real, it is the
    /// priced model's alone, and the line beneath says what is missing from it.
    #[test]
    fn a_partly_priced_session_gives_the_figure_and_names_what_is_outside_it() {
        let spend = tokens::Spend {
            path: "/x".to_owned(),
            by_model: [
                (
                    "claude-opus-5".to_owned(),
                    tokens::Counts {
                        responses: 1,
                        output: 1_000_000,
                        ..tokens::Counts::default()
                    },
                ),
                (
                    "claude-opus-9".to_owned(),
                    tokens::Counts {
                        responses: 1,
                        output: 1_000_000,
                        ..tokens::Counts::default()
                    },
                ),
            ]
            .into_iter()
            .collect(),
            fast: 0,
        };
        let rendered = render_tokens(&spend);

        assert!(rendered.contains("at prices of"), "{rendered}");
        assert!(
            rendered.contains("claude-opus-9 is not in that table"),
            "{rendered}"
        );
        assert!(
            !rendered.contains("carries none of the models above"),
            "{rendered}"
        );
    }

    /// Fast mode doubles both prices, and the table carries neither — so the
    /// tokens stand and the money is withheld rather than under-reported.
    #[test]
    fn a_fast_mode_session_reports_tokens_and_no_money() {
        let mut spend = one_model(
            "claude-opus-5",
            tokens::Counts {
                responses: 3,
                output: 1_000_000,
                ..tokens::Counts::default()
            },
        );
        spend.fast = 1;
        let rendered = render_tokens(&spend);
        assert!(rendered.contains("output        1,000,000"), "{rendered}");
        assert!(rendered.contains("ran in fast mode"), "{rendered}");
        assert!(
            !rendered.contains('$'),
            "a rate this table does not carry must not produce a figure, per \
             model or in total: {rendered}"
        );
    }

    /// A tenth of a cent is not nothing, and `$0.00` would say it was.
    #[test]
    fn a_charge_under_a_cent_is_not_rounded_to_nothing() {
        assert_eq!(money(0.0), "$0.00");
        assert_eq!(money(0.001), "<$0.01");
        assert_eq!(money(0.006), "$0.01");
        assert_eq!(money(11.234), "$11.23");
    }

    /// A session that has said nothing has spent nothing, and that is a reading
    /// rather than a failure — the state right after `up --agent claude`.
    #[test]
    fn a_session_that_has_spent_nothing_says_so() {
        let rendered = render_tokens(&tokens::Spend {
            path: "/h/x.jsonl".to_owned(),
            ..tokens::Spend::default()
        });
        assert!(rendered.contains("spent nothing yet"), "{rendered}");
        assert!(rendered.contains("input         0"), "{rendered}");
        assert!(
            !rendered.contains('$'),
            "nothing spent is not a price: {rendered}"
        );
    }

    #[test]
    fn a_seven_digit_count_is_grouped_and_a_small_one_is_left_alone() {
        assert_eq!(thousands(7_492_711), "7,492,711");
        assert_eq!(thousands(1_434), "1,434");
        assert_eq!(thousands(0), "0");
    }

    /// Every verdict must read as a sentence a person can act on — and the two
    /// that are not plain exits must say *why*, since those are the ones nobody
    /// can guess from a number.
    #[test]
    fn every_verdict_says_what_happened() {
        assert_eq!(describe(&Verdict::Finished), "finished (exit 0)");
        assert_eq!(
            describe(&Verdict::Crashed { status: 1 }),
            "crashed (exit 1)"
        );
        let killed = Verdict::Killed {
            signal: "KILL".to_owned(),
        };
        assert!(describe(&killed).contains("SIGKILL"));
        assert!(
            describe(&killed).contains("no shutdown"),
            "a signal kill means the agent ran none of its own shutdown"
        );
        assert!(
            describe(&Verdict::Unclear {
                because: "the sources disagree"
            })
            .contains("the sources disagree"),
            "an unclear verdict is useless without its reason"
        );
        let waiting = describe(&Verdict::AwaitingTrust);
        assert!(waiting.contains("trust prompt"), "{waiting}");
        assert!(
            waiting.contains("done nothing"),
            "the point of the state is that no work has happened: {waiting}"
        );
    }

    /// I-49: naming the state is half of it — the other half is who answers the
    /// dialog, which ADR-0011 says is never Yantra.
    #[test]
    fn the_trust_note_names_the_answer_and_who_has_to_give_it() {
        let note = trust_note("demo");
        // The answer quoted verbatim as 2.1.220 draws it, so it is the thing a
        // person is looking at rather than a paraphrase of it.
        assert!(note.contains("Yes, I trust this folder"), "{note}");
        assert!(note.contains("yantra up demo"), "{note}");
        assert!(
            note.contains("yantra never"),
            "a user must not be left expecting Yantra to answer it: {note}"
        );
    }

    /// An absent transcript is two states — never launched, and launched but
    /// still at the dialog — so the note has to send the reader somewhere that
    /// can tell them apart rather than guess for them.
    #[test]
    fn the_missing_transcript_note_points_at_the_command_that_can_tell_which() {
        let note = transcript_note("demo");
        assert!(note.contains("trust prompt"), "{note}");
        assert!(note.contains("yantra status demo"), "{note}");
    }

    /// `\` eats the leading whitespace of a continued line, so an indented one
    /// needs `\x20`. That was shipped wrong once already.
    #[test]
    fn the_notes_keep_their_indentation() {
        for note in [trust_note("demo"), transcript_note("demo")] {
            for line in note.lines() {
                assert!(line.starts_with(' '), "unindented note line: {line:?}");
            }
        }
    }

    fn machine(name: &str, os: Os, online: bool, expired: bool, seen: Option<&str>) -> MachineInfo {
        MachineInfo {
            ownership: yantra_core::inventory::Ownership::Yours,
            id: format!("n{name}"),
            name: name.to_string(),
            dns_name: format!("{name}.example.ts.net."),
            os,
            online,
            control_lost: false,
            last_seen: seen.map(str::to_string),
            expired,
            key_expires: None,
            addresses: Vec::new(),
        }
    }

    /// One laptop, two node IDs; the Linux side's key expired while down.
    fn dual_boot() -> Vec<MachineInfo> {
        vec![
            machine(
                "laptop-9ml3d644",
                Os::Linux,
                false,
                true,
                Some("2026-07-07T09:00:00Z"),
            ),
            machine(
                "laptop-9ml3d644-1",
                Os::Windows,
                false,
                false,
                Some("2026-07-28T18:30:00Z"),
            ),
        ]
    }

    #[test]
    fn the_dual_boot_is_never_two_online_machines() {
        let mut fleet = dual_boot();
        fleet.push(machine("cachyos-g14", Os::Linux, true, false, None));
        assert!(render_machines(&fleet).ends_with("3 machines, 1 online\n"));

        // And when the laptop is up, it is up on exactly one side.
        fleet[0].online = true;
        assert!(render_machines(&fleet).ends_with("3 machines, 2 online\n"));
    }

    /// I-39: `LastSeen` on an online peer says nothing, so the column is blank.
    #[test]
    fn an_online_machine_reports_no_last_seen_however_tailscale_fills_it() {
        let noisy = machine(
            "bishwajeets-macbook-pro",
            Os::MacOs,
            true,
            false,
            Some("2026-07-29T22:10:00.1Z"),
        );
        assert!(!render_machines(&[noisy]).contains("2026-07-29"));
    }

    #[test]
    fn an_expired_key_is_reported_as_more_than_offline() {
        let rendered = render_machines(&dual_boot());
        assert!(rendered.contains("offline, key expired"), "{rendered}");
        // The Windows side is merely down, and must not borrow the label.
        assert_eq!(rendered.matches("key expired").count(), 1, "{rendered}");
    }

    #[test]
    fn the_columns_are_padded_but_no_line_ends_in_whitespace() {
        let fleet = dual_boot();
        let rendered = render_machines(&fleet);
        for line in rendered.lines() {
            assert_eq!(line, line.trim_end(), "trailing space in {line:?}");
        }
        // A short name is still padded out to meet the next column.
        assert!(rendered.contains("laptop-9ml3d644    linux"), "{rendered}");
    }

    /// Verified against the MacBook; each missing part breaks it there.
    #[test]
    fn the_attach_hint_survives_a_remote_machine() {
        let hint = attach_hint(
            "mac",
            "'/opt/homebrew/bin/tmux' -L yantra -N",
            "demo",
            "xterm-256color",
        );
        assert_eq!(
            hint,
            "ssh mac -t \"TERM=xterm-256color '/opt/homebrew/bin/tmux' -L yantra -N -u attach -t '=demo'\""
        );
    }

    /// I-35: unquoted, zsh expands `=demo` and the attach silently misses.
    #[test]
    fn the_session_target_is_quoted_against_zsh() {
        assert!(attach_hint("mac", "/usr/bin/tmux", "demo", "xterm-256color").contains("'=demo'"));
    }

    /// Y-058: a terminal the far side knows reaches the hint unchanged, rather
    /// than everyone getting the floor.
    #[test]
    fn a_terminal_the_machine_knows_is_passed_through() {
        let hint = attach_hint("g14", "/usr/bin/tmux", "demo", "xterm-ghostty");
        assert!(hint.contains("TERM=xterm-ghostty"), "{hint}");
    }

    /// A downgrade has to say what was lost and how to end it, or it is the
    /// silent degradation Y-058 exists to remove.
    #[test]
    fn the_downgrade_notice_names_the_cost_and_the_cure() {
        let notice = downgrade_notice("mac", "xterm-ghostty");
        assert!(notice.contains("no `xterm-ghostty`"), "{notice}");
        assert!(notice.contains("xterm-256color"), "{notice}");
        assert!(notice.contains("yantra fix-terminfo mac"), "{notice}");
    }

    fn summary(name: &str, windows: u32, attached: u32) -> Summary {
        Summary {
            name: name.to_owned(),
            windows,
            attached,
            created: "Thu Jul 30 13:02:31 2026".to_owned(),
            created_at: 1_785_502_951,
        }
    }

    /// One unreachable machine must not erase the machines that answered.
    #[test]
    fn an_unreachable_machine_is_reported_beside_the_ones_that_answered() {
        let listed = vec![
            MachineSessions {
                machine: "cachyos-g14".to_owned(),
                sessions: Ok(vec![summary("demo", 2, 1)]),
                keepers: Vec::new(),
            },
            MachineSessions {
                machine: "pi".to_owned(),
                sessions: Err(sessions::Error::Interrupted {
                    machine: "pi".to_owned(),
                    reason: "timed out".to_owned(),
                }),
                keepers: Vec::new(),
            },
        ];

        let rendered = render_sessions(&listed);
        assert!(rendered.contains("cachyos-g14  demo"), "{rendered}");
        assert!(
            rendered.contains("1 session on 1 of 2 machines"),
            "{rendered}"
        );
        assert!(rendered.contains("pi unreachable"), "{rendered}");
    }

    /// A machine with a running tmux and no sessions is not an error, and must
    /// not be confused with a machine that could not be reached.
    #[test]
    fn no_sessions_anywhere_still_says_which_machines_answered() {
        let listed = vec![MachineSessions {
            machine: "mac".to_owned(),
            sessions: Ok(Vec::new()),
            keepers: Vec::new(),
        }];
        let rendered = render_sessions(&listed);
        assert!(
            rendered.contains("0 sessions on 1 of 1 machines"),
            "{rendered}"
        );
        assert!(!rendered.contains("unreachable"), "{rendered}");
    }

    #[test]
    fn jobs_takes_a_json_flag() {
        let plain = Cli::try_parse_from(["yantra", "jobs"]).expect("a bare jobs parses");
        assert!(matches!(plain.command, Some(Command::Jobs { json: false })));
        let json = Cli::try_parse_from(["yantra", "jobs", "--json"]).expect("jobs --json parses");
        assert!(matches!(json.command, Some(Command::Jobs { json: true })));
    }

    /// The machine is optional because a box being installed has no workspace
    /// yet, and there is deliberately no `--fix` to parse (D2 §3.2).
    #[test]
    fn doctor_takes_an_optional_machine_and_a_json_flag() {
        let fleet = Cli::try_parse_from(["yantra", "doctor"]).expect("a bare doctor parses");
        assert!(matches!(
            fleet.command,
            Some(Command::Doctor {
                machine: None,
                json: false
            })
        ));

        let one = Cli::try_parse_from(["yantra", "doctor", "pi", "--json"])
            .expect("a machine and --json parse");
        assert!(matches!(
            one.command,
            Some(Command::Doctor {
                machine: Some(machine),
                json: true
            }) if machine == "pi"
        ));

        assert!(
            Cli::try_parse_from(["yantra", "doctor", "--fix"]).is_err(),
            "doctor is a read, and a flag that changes a machine must not be silently accepted"
        );
    }

    fn check(name: &'static str, state: State, detail: &str) -> doctor::Check {
        doctor::Check {
            check: name,
            state,
            detail: detail.to_owned(),
            took_ms: None,
        }
    }

    /// **D2.2's pin.** An installer and an agent read these bytes, so the field
    /// names, the three state spellings and the envelope are a contract — this
    /// test failing means a consumer somewhere breaks, not that it needs
    /// updating. (Keys are alphabetical because that is what `serde_json`'s map
    /// does; the check *order* is `doctor`'s and is asserted in its own tests.)
    #[test]
    fn the_json_shape_is_pinned() {
        let rendered = render_doctor_json(&[Report {
            machine: "pi".to_owned(),
            checks: vec![
                check("reachable", State::Present, "a command ran there"),
                check("sshd", State::Absent, "nothing is listening"),
                check("heartbeat", State::Unknown, "nothing to read"),
            ],
        }])
        .expect("a report serialises");

        assert_eq!(
            rendered,
            r#"{
  "machines": [
    {
      "checks": [
        {
          "check": "reachable",
          "detail": "a command ran there",
          "state": "present"
        },
        {
          "check": "sshd",
          "detail": "nothing is listening",
          "state": "absent"
        },
        {
          "check": "heartbeat",
          "detail": "nothing to read",
          "state": "unknown"
        }
      ],
      "machine": "pi"
    }
  ]
}
"#
        );
    }

    /// R-23 at the surface a person reads: the two failure states are different
    /// words in a column of their own, and the footer counts them apart.
    #[test]
    fn an_unknown_check_never_renders_as_an_absent_one() {
        let rendered = render_doctor(&[Report {
            machine: "pi".to_owned(),
            checks: vec![
                check("reachable", State::Absent, "the connection was refused"),
                check("tmux", State::Unknown, "nothing behind ssh could be asked"),
            ],
        }]);

        assert!(rendered.contains("reachable  absent "), "{rendered}");
        assert!(rendered.contains("tmux       unknown"), "{rendered}");
        assert!(
            rendered.ends_with("2 checks on 1 machine: 0 present, 1 absent, 1 unknown\n"),
            "{rendered}"
        );
        for line in rendered.lines() {
            assert_eq!(line, line.trim_end(), "trailing space in {line:?}");
        }
    }

    /// Y-585: a step that ran says how long, and one that did not says so with
    /// a dash, because a zero would read as *asked*. `--json` carries the same
    /// number and leaves the key out where there is none.
    #[test]
    fn the_time_each_step_took_has_a_column_and_a_step_not_asked_has_none() {
        let reports = [Report {
            machine: "pi".to_owned(),
            checks: vec![
                doctor::Check {
                    took_ms: Some(1_240),
                    ..check("reachable", State::Present, "a command ran there")
                },
                doctor::Check {
                    took_ms: Some(85),
                    ..check("tmux", State::Present, "found at /usr/bin/tmux")
                },
                check("heartbeat", State::Unknown, "nothing to read"),
            ],
        }];

        let rendered = render_doctor(&reports);
        let lines: Vec<&str> = rendered.lines().collect();
        assert!(lines[0].contains("STATE    TOOK  DETAIL"), "{rendered}");
        assert!(lines[1].contains("present  1.2s  a command"), "{rendered}");
        assert!(lines[2].contains("present  85ms  found"), "{rendered}");
        assert!(lines[3].contains("unknown  -     nothing"), "{rendered}");

        let json = render_doctor_json(&reports).expect("a report serialises");
        assert!(json.contains("\"took_ms\": 1240"), "{json}");
        assert_eq!(json.matches("took_ms").count(), 2, "{json}");
    }

    /// A fleet with nothing in it is not a clean one — nothing was asked, so the
    /// output must not look like eleven passes, and `doctor` exits non-zero.
    #[test]
    fn no_machines_says_nothing_was_checked_and_names_the_way_to_check_one() {
        let rendered = render_doctor(&[]);
        assert!(rendered.contains("nothing was checked"), "{rendered}");
        assert!(rendered.contains("yantra doctor <machine>"), "{rendered}");
    }

    fn workspace(name: &str, machine: &str, startup: Option<&str>) -> Workspace {
        Workspace {
            name: name.to_owned(),
            machine: machine.to_owned(),
            repo: std::path::PathBuf::from(format!("/srv/{name}")),
            startup: startup.map(str::to_owned),
        }
    }

    fn listing(workspaces: Vec<Workspace>, unusable: Vec<workspace::Unusable>) -> Listing {
        Listing {
            workspaces,
            unusable,
        }
    }

    /// A workspace with no `startup` is just a shell, which is a real state and
    /// not a missing one — so the cell is blank rather than saying `none`.
    #[test]
    fn a_workspace_with_no_startup_leaves_the_column_empty() {
        let rendered = render_workspaces(&listing(
            vec![
                workspace("yantra", "cachyos-g14", Some("claude")),
                workspace("scratch", "pi", None),
            ],
            Vec::new(),
        ));
        assert!(
            rendered.contains("yantra     cachyos-g14  /srv/yantra   claude"),
            "{rendered}"
        );
        for line in rendered.lines() {
            assert_eq!(line, line.trim_end(), "trailing space in {line:?}");
        }
        assert!(rendered.ends_with("2 workspaces\n"), "{rendered}");
    }

    /// Absence is emptiness (`workspace::list` returns an empty listing for a
    /// directory nobody has made), so this exits 0 — and a bare header row
    /// would tell a first-time user nothing about where to put a file.
    #[test]
    fn no_workspaces_names_where_one_goes_rather_than_printing_a_header() {
        let rendered = render_workspaces(&listing(Vec::new(), Vec::new()));
        assert!(rendered.contains("no workspaces yet"), "{rendered}");
        assert!(rendered.contains("<name>.toml"), "{rendered}");
    }

    /// Y-141's rule at the terminal: the file that did not load is named under
    /// the table with its reason, and it takes none of the others with it.
    #[test]
    fn an_unusable_file_is_named_below_the_table_and_the_rest_still_print() {
        let rendered = render_workspaces(&listing(
            vec![workspace("yantra", "cachyos-g14", Some("claude"))],
            vec![workspace::Unusable {
                name: "site".to_owned(),
                error: workspace::Error::Blank {
                    name: "site".to_owned(),
                    path: std::path::PathBuf::from("/srv/workspaces/site.toml"),
                    field: "machine",
                },
            }],
        ));

        assert!(rendered.contains("yantra     cachyos-g14"), "{rendered}");
        assert!(rendered.contains("1 workspace\n"), "{rendered}");
        assert!(rendered.contains("site unusable:"), "{rendered}");
        // The reason and the file, or the note sends nobody anywhere.
        assert!(rendered.contains("empty `machine`"), "{rendered}");
        assert!(rendered.contains("/srv/workspaces/site.toml"), "{rendered}");
        // It is a note, not a row — the columns are all things to act on.
        assert!(
            !rendered.contains("site  \n") && !rendered.contains("\nsite "),
            "an unusable file must not be drawn as a row: {rendered}"
        );
    }

    /// A directory whose every file is broken is not an empty directory, so it
    /// must not print the invitation to make a first workspace.
    #[test]
    fn a_directory_where_nothing_loads_says_so_rather_than_saying_it_is_empty() {
        let rendered = render_workspaces(&listing(
            Vec::new(),
            vec![workspace::Unusable {
                name: "site".to_owned(),
                error: workspace::Error::InvalidName {
                    name: "site".to_owned(),
                    path: std::path::PathBuf::from("/srv/workspaces/site.toml"),
                },
            }],
        ));

        assert!(!rendered.contains("no workspaces yet"), "{rendered}");
        assert!(rendered.contains("0 workspaces"), "{rendered}");
        assert!(rendered.contains("site unusable:"), "{rendered}");
    }

    /// `report_error` walks the chain because the detail is a level down, and a
    /// one-line footer that dropped it would name a fault nobody can act on.
    #[test]
    fn the_footer_carries_the_cause_and_not_only_the_headline() {
        let error = workspace::Error::Unreadable {
            name: "site".to_owned(),
            path: std::path::PathBuf::from("/srv/workspaces/site.toml"),
            source: std::io::Error::from(std::io::ErrorKind::PermissionDenied),
        };
        assert!(
            chain(&error).contains("permission denied"),
            "{}",
            chain(&error)
        );
    }

    #[test]
    fn an_unrecognised_os_reaches_the_table_verbatim() {
        let odd = machine("nas", Os::Other("freebsd".to_string()), true, false, None);
        assert!(render_machines(&[odd]).contains("freebsd"));
    }

    #[test]
    fn kill_takes_a_machine_and_a_session() {
        let cli = Cli::try_parse_from(["yantra", "kill", "mac", "work"])
            .expect("`kill <machine> <session>` parses");
        assert!(matches!(
            cli.command,
            Some(Command::Kill { ref machine, ref session }) if machine == "mac" && session == "work"
        ));
        assert!(
            Cli::try_parse_from(["yantra", "kill", "mac"]).is_err(),
            "a session name is required: killing every session on a machine is not this verb"
        );
    }

    /// `--force` is the difference between refusing and stranding a session, so
    /// its spelling and its default are both part of the contract.
    #[test]
    fn rm_takes_a_workspace_and_force_defaults_off() {
        let bare = Cli::try_parse_from(["yantra", "rm", "demo"]).expect("`rm demo` parses");
        assert!(matches!(
            bare.command,
            Some(Command::Rm { force: false, .. })
        ));

        let forced =
            Cli::try_parse_from(["yantra", "rm", "demo", "--force"]).expect("`--force` parses");
        assert!(matches!(
            forced.command,
            Some(Command::Rm { force: true, .. })
        ));
    }

    /// `ls dirs` is the same question `ls machines` and `ls sessions` ask of a
    /// third thing, and the path is optional because the daemon composes none.
    #[test]
    fn ls_dirs_takes_a_machine_and_an_optional_path() {
        let walked = Cli::try_parse_from(["yantra", "ls", "dirs", "mac", "/code"])
            .expect("`ls dirs mac /code` parses");
        assert!(matches!(
            walked.command,
            Some(Command::Ls {
                target: LsTarget::Dirs { ref machine, path: Some(ref path), .. }
            }) if machine == "mac" && path == "/code"
        ));

        let home =
            Cli::try_parse_from(["yantra", "ls", "dirs", "mac"]).expect("`$HOME` by default");
        assert!(matches!(
            home.command,
            Some(Command::Ls {
                target: LsTarget::Dirs {
                    path: None,
                    make: None,
                    ..
                }
            })
        ));

        let made = Cli::try_parse_from(["yantra", "ls", "dirs", "mac", "/code", "--make", "new"])
            .expect("`--make` parses");
        assert!(matches!(
            made.command,
            Some(Command::Ls {
                target: LsTarget::Dirs { make: Some(ref name), .. }
            }) if name == "new"
        ));

        assert!(
            Cli::try_parse_from(["yantra", "ls", "dirs"]).is_err(),
            "a path belongs to one machine, so there is no listing without one"
        );
    }

    /// Y-344: both flags are required, because a clone has one machine and
    /// one destination and neither has a default this side could compose.
    #[test]
    fn clone_takes_a_url_a_machine_and_a_destination() {
        let cli = Cli::try_parse_from([
            "yantra",
            "clone",
            "https://github.com/o/r.git",
            "--machine",
            "mac",
            "--into",
            "~/src/r",
        ])
        .expect("`clone` parses");
        assert!(matches!(
            cli.command,
            Some(Command::Clone { ref url, ref machine, ref into })
                if url == "https://github.com/o/r.git" && machine == "mac" && into == "~/src/r"
        ));
        assert!(
            Cli::try_parse_from([
                "yantra",
                "clone",
                "https://github.com/o/r.git",
                "--machine",
                "mac"
            ])
            .is_err(),
            "no destination is composed here"
        );
    }

    /// Y-386: one machine and nothing else — there is no fleet-wide install
    /// (ADR-0028 §3).
    #[test]
    fn install_takes_one_machine() {
        let cli = Cli::try_parse_from(["yantra", "install", "pi"]).expect("`install` parses");
        assert!(matches!(
            cli.command,
            Some(Command::Install { ref machine, mic: false }) if machine == "pi"
        ));
        assert!(Cli::try_parse_from(["yantra", "install"]).is_err());
        let cli =
            Cli::try_parse_from(["yantra", "install", "pi", "--mic"]).expect("`--mic` parses");
        assert!(matches!(
            cli.command,
            Some(Command::Install { mic: true, .. })
        ));
    }

    /// Y-419: one machine, as `install` takes it.
    #[test]
    fn mic_takes_one_machine() {
        let cli = Cli::try_parse_from(["yantra", "mic", "pi"]).expect("`mic` parses");
        assert!(matches!(
            cli.command,
            Some(Command::Mic { ref machine }) if machine == "pi"
        ));
        assert!(Cli::try_parse_from(["yantra", "mic"]).is_err());
    }

    #[test]
    fn a_writer_that_exited_names_the_install_and_ssh_failing_does_not() {
        let exited = mic::Error::Exited {
            status: Some(1),
            stderr: "target not found".to_owned(),
        };
        let note = mic_note(&exited, "pi").expect("a note");
        assert!(note.contains("yantra install pi --mic"), "{note}");
        assert!(mic_note(&mic::Error::Ended, "pi").is_some());

        let unreachable = mic::Error::Exited {
            status: Some(255),
            stderr: "Connection refused".to_owned(),
        };
        assert_eq!(mic_note(&unreachable, "pi"), None);
        assert_eq!(mic_note(&mic::Error::NoRecorder, "pi"), None);
    }

    /// ADR-0031 §2: the microphone's row, and the linger command it left,
    /// with the run to repeat afterwards.
    #[test]
    fn an_install_with_the_microphone_shows_its_row() {
        let report = install::Report {
            machine: "pi".to_owned(),
            steps: vec![
                install::Step {
                    tool: install::Tool::Tmux,
                    outcome: Outcome::Present,
                },
                install::Step {
                    tool: install::Tool::Mic,
                    outcome: Outcome::ForYou {
                        because: install::Because::SudoAsks,
                        command: Some("sudo loginctl enable-linger biswa".to_owned()),
                    },
                },
            ],
        };
        let rendered = render_install(&report);
        assert!(
            rendered.contains("  mic     not installed: it needs root"),
            "{rendered}"
        );
        assert!(
            rendered.contains(
                "then `yantra install pi --mic` again:\n  sudo loginctl enable-linger biswa"
            ),
            "{rendered}"
        );
    }

    /// Two tools left for one reason share one command, and it is printed
    /// once, after the lines, where a person copies it from.
    #[test]
    fn an_install_names_the_command_it_left_once() {
        let left = Outcome::ForYou {
            because: install::Because::SudoAsks,
            command: Some("sudo apt-get update; sudo apt-get install -y tmux git".to_owned()),
        };
        let report = install::Report {
            machine: "pi".to_owned(),
            steps: vec![
                install::Step {
                    tool: install::Tool::Tmux,
                    outcome: left.clone(),
                },
                install::Step {
                    tool: install::Tool::Git,
                    outcome: left,
                },
                install::Step {
                    tool: install::Tool::Claude,
                    outcome: Outcome::Installed,
                },
            ],
        };
        let rendered = render_install(&report);
        assert_eq!(
            rendered
                .matches("sudo apt-get update; sudo apt-get install -y tmux git")
                .count(),
            1,
            "{rendered}"
        );
        assert!(rendered.contains("claude  installed"), "{rendered}");
        assert!(
            rendered.contains("then `yantra install pi` again"),
            "{rendered}"
        );
    }

    #[test]
    fn about_and_ls_notifications_are_spellings_users_type() {
        assert!(matches!(
            Cli::try_parse_from(["yantra", "about"])
                .expect("`about` parses")
                .command,
            Some(Command::About)
        ));
        assert!(matches!(
            Cli::try_parse_from(["yantra", "ls", "notifications"])
                .expect("`ls notifications` parses")
                .command,
            Some(Command::Ls {
                target: LsTarget::Notifications
            })
        ));
    }

    /// Y-387: a block names a machine and an account together or not at all,
    /// because a `Host` block with no `User` is the bug the join command fixes.
    #[test]
    fn ssh_identity_takes_a_machine_and_an_account_together_and_join_script_parses() {
        let one = Cli::try_parse_from([
            "yantra",
            "ssh-identity",
            "--machine",
            "laptop",
            "--user",
            "biswa",
        ])
        .expect("both flags parse");
        assert!(matches!(
            one.command,
            Some(Command::SshIdentity {
                machine: Some(ref m),
                user: Some(ref u),
            }) if m == "laptop" && u == "biswa"
        ));
        assert!(matches!(
            Cli::try_parse_from(["yantra", "ssh-identity"])
                .expect("the bare verb still parses")
                .command,
            Some(Command::SshIdentity {
                machine: None,
                user: None
            })
        ));
        assert!(Cli::try_parse_from(["yantra", "ssh-identity", "--machine", "laptop"]).is_err());
        assert!(Cli::try_parse_from(["yantra", "ssh-identity", "--user", "biswa"]).is_err());
        assert!(matches!(
            Cli::try_parse_from(["yantra", "join-script"])
                .expect("`join-script` parses")
                .command,
            Some(Command::JoinScript)
        ));
    }

    fn join_scratch(label: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("yantra-join-script-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    /// Y-852: the done condition of #931.
    #[test]
    fn join_script_with_no_key_prints_the_script_and_writes_nothing() {
        let dir = join_scratch("no-key");
        let addresses = [std::net::IpAddr::from([100, 64, 0, 1])];

        let (script, has_key) = join_script_in(&dir, &addresses).expect("a script");

        assert!(!has_key);
        assert!(script.contains("KEY=''"), "{script}");
        assert!(script.contains("DAEMON='100.64.0.1:7717'"), "{script}");
        assert!(!dir.exists(), "the read made {}", dir.display());
        assert!(JOIN_SCRIPT_NO_KEY.contains("yantra ssh-identity"));
        assert!(JOIN_SCRIPT_NO_KEY.contains("~/.ssh/id_yantra"));
    }

    #[test]
    fn join_script_with_a_key_carries_it_and_leaves_ssh_as_it_is() {
        fn files(dir: &Path) -> Vec<(std::ffi::OsString, Vec<u8>)> {
            let mut files: Vec<_> = std::fs::read_dir(dir)
                .expect("the scratch ~/.ssh")
                .map(|entry| {
                    let entry = entry.expect("an entry");
                    let bytes = std::fs::read(entry.path()).expect("a file");
                    (entry.file_name(), bytes)
                })
                .collect();
            files.sort();
            files
        }
        let dir = join_scratch("key");
        let prepared = identity::prepare_in(&dir, &[]).expect("ssh-keygen makes a key");
        let before = files(&dir);

        let (script, has_key) =
            join_script_in(&dir, &[std::net::IpAddr::from([100, 64, 0, 1])]).expect("a script");

        assert!(has_key);
        assert!(
            script.contains(&format!("KEY='{}'", prepared.public_key)),
            "{script}"
        );
        assert_eq!(files(&dir), before);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The three facts are the build's own, and the line under them names
    /// where the other three live.
    #[test]
    fn about_prints_the_build_and_names_the_daemon_for_the_rest() {
        let out = render_about();
        assert!(out.starts_with(&format!("version: {}\n", env!("CARGO_PKG_VERSION"))));
        assert!(out.contains("target:  "), "{out}");
        assert!(out.contains("built:   20"), "{out}");
        assert!(out.trim_end().ends_with("GET /api/about"), "{out}");
    }

    /// ADR-0027 §2's spelling: a bare `update` applies, and `--check` only
    /// reads.
    #[test]
    fn update_applies_and_update_check_only_reads() {
        assert!(matches!(
            Cli::try_parse_from(["yantra", "update", "--check"])
                .expect("`update --check` parses")
                .command,
            Some(Command::Update {
                check: true,
                channel: None
            })
        ));
        assert!(matches!(
            Cli::try_parse_from(["yantra", "update"])
                .expect("`update` parses")
                .command,
            Some(Command::Update {
                check: false,
                channel: None
            })
        ));
    }

    /// Y-662: `--channel` takes the two words and nothing else.
    #[test]
    fn update_takes_a_channel_by_name() {
        assert!(matches!(
            Cli::try_parse_from(["yantra", "update", "--channel", "nightly"])
                .expect("`update --channel nightly` parses")
                .command,
            Some(Command::Update {
                check: false,
                channel: Some(update::Channel::Nightly)
            })
        ));
        assert!(matches!(
            Cli::try_parse_from(["yantra", "update", "--check", "--channel", "stable"])
                .expect("`update --check --channel stable` parses")
                .command,
            Some(Command::Update {
                check: true,
                channel: Some(update::Channel::Stable)
            })
        ));
        assert!(Cli::try_parse_from(["yantra", "update", "--channel", "beta"]).is_err());
    }

    /// Each refusal names the next command: root for a caller without it,
    /// the journal for a unit that failed.
    #[test]
    fn an_update_that_did_not_run_names_what_to_do_next() {
        let denied = update_next(&update::Error::NoPrivilege {
            said: "Access denied".to_owned(),
        });
        assert!(
            denied.contains("sudo systemctl start yantra-update.service"),
            "{denied}"
        );
        let failed = update_next(&update::Error::Failed {
            said: "the control process exited with error code".to_owned(),
        });
        assert!(failed.contains("journalctl -u yantra-update"), "{failed}");
    }

    /// Y-612: a line per step and per change in bytes, and none twice.
    #[test]
    fn update_progress_prints_each_step_and_the_bytes() {
        use update::Progress;
        let downloading = |received, total| Progress::Downloading {
            version: "0.10.0".into(),
            received,
            total,
        };
        assert_eq!(
            progress_line(None, &Progress::Resolving).as_deref(),
            Some("resolving the current release")
        );
        assert_eq!(
            progress_line(Some(&Progress::Resolving), &Progress::Resolving),
            None
        );
        let first = downloading(3_100_000, Some(9_800_000));
        assert_eq!(
            progress_line(Some(&Progress::Resolving), &first).as_deref(),
            Some("downloading v0.10.0: 3.1 of 9.8 MB")
        );
        assert_eq!(progress_line(Some(&first), &first), None);
        assert_eq!(
            progress_line(Some(&first), &downloading(4_000_000, None)).as_deref(),
            Some("downloading v0.10.0: 4.0 MB")
        );
        assert_eq!(
            progress_line(Some(&first), &Progress::Verifying).as_deref(),
            Some("checking the archive against SHA256SUMS")
        );
        assert_eq!(
            progress_line(Some(&Progress::Verifying), &Progress::Installing).as_deref(),
            Some("installing")
        );
        assert_eq!(
            progress_line(
                Some(&Progress::Installing),
                &Progress::Failed { said: "x".into() }
            ),
            None
        );
    }

    #[test]
    fn a_failed_update_prints_what_the_unit_said_above_the_journal_hint() {
        let said = render_said(
            "install: yantra-0.10.0.tar.gz does not match SHA256SUMS — nothing was installed",
        );
        assert_eq!(
            said,
            "  the unit said:\n    install: yantra-0.10.0.tar.gz does not match SHA256SUMS — nothing was installed\n"
        );
        assert_eq!(render_said(""), "");
    }

    #[test]
    fn update_check_names_both_versions_and_the_verdict() {
        let newer = render_update(
            update::Channel::Stable,
            &github::Release::parse("999.0.0").expect("a version"),
        );
        assert_eq!(
            newer,
            format!(
                "channel:   stable\nrunning:   {}\npublished: 999.0.0\nnewer\n",
                env!("CARGO_PKG_VERSION")
            )
        );
        let current = render_update(
            update::Channel::Nightly,
            &github::Release::parse(env!("CARGO_PKG_VERSION")).expect("a version"),
        );
        assert!(current.starts_with("channel:   nightly\n"), "{current}");
        assert!(current.ends_with("\ncurrent\n"), "{current}");
    }

    #[tokio::test]
    async fn an_update_check_that_cannot_read_the_release_exits_1() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a loopback port");
        let address = listener.local_addr().expect("an address");
        drop(listener);
        let github = Github::at(&format!("http://{address}"), &format!("http://{address}"));

        assert_eq!(
            update_check_with(&github, update::Channel::Stable, None).await,
            ExitCode::FAILURE
        );
    }

    /// Which of the two happened is the sentence, and both name the session
    /// to watch and the probe that says when it has landed.
    #[test]
    fn a_clone_says_whether_it_started_or_was_already_running() {
        use yantra_core::tmux::{Opened, Session};
        let plan = clone::plan("https://github.com/o/r.git", "~/src/r").expect("planned");
        let session = Session {
            name: "clone-r".to_owned(),
            session_id: "$1".to_owned(),
            window_id: "@1".to_owned(),
            pane_id: "%1".to_owned(),
        };
        let cloning = |opened| clone::Cloning {
            machine: "mac".to_owned(),
            session: "clone-r".to_owned(),
            opened,
        };

        let started = render_cloning(&cloning(Opened::Created(session.clone())), &plan);
        assert!(started.starts_with("cloning https://github.com/o/r.git into ~/src/r on mac"));
        assert!(started.contains("tmux attach -t =clone-r"), "{started}");
        assert!(
            started.contains("yantra probe mac '~/src/r'\n"),
            "{started}"
        );

        let again = render_cloning(&cloning(Opened::Attached(session)), &plan);
        assert!(again.starts_with("already cloning"), "{again}");
    }

    /// A repository with no origin and a plain directory both leave the column
    /// empty, and the line under the table says which directory was listed —
    /// which is the only place `$HOME` is resolved.
    #[test]
    fn a_listing_marks_the_repositories_and_names_where_it_looked() {
        let entry = |name: &str, repo, origin: Option<&str>| dirs::Entry {
            path: format!("/home/u/{name}"),
            name: name.to_owned(),
            kind: dirs::Kind::Dir,
            access: true,
            repo,
            origin: origin.map(str::to_owned),
        };
        let file = dirs::Entry {
            kind: dirs::Kind::File,
            ..entry("notes.md", false, None)
        };
        let out = render_dirs(&dirs::Listing {
            machine: "mac".to_owned(),
            path: "/home/u".to_owned(),
            access: true,
            entries: vec![
                entry("yantra", true, Some("https://github.com/o/r.git")),
                entry("local", true, None),
                entry("scratch", false, None),
                file,
            ],
            truncated: false,
        });

        assert!(
            !out.contains("notes.md"),
            "a file is not a directory: {out}"
        );

        assert!(out.contains("https://github.com/o/r.git"), "{out}");
        assert_eq!(out.matches("repo").count(), 2, "{out}");
        assert!(
            out.trim_end().ends_with("3 directories in /home/u on mac"),
            "{out}"
        );
    }

    /// An empty directory is an answer, so the line still prints with no table
    /// above it — and it is singular at one.
    #[test]
    fn an_empty_directory_says_so_without_a_table() {
        let empty = render_dirs(&dirs::Listing {
            machine: "mac".to_owned(),
            path: "/home/u/nothing".to_owned(),
            access: true,
            entries: Vec::new(),
            truncated: false,
        });
        assert_eq!(empty.trim(), "0 directories in /home/u/nothing on mac");

        let one = render_dirs(&dirs::Listing {
            machine: "mac".to_owned(),
            path: "/home/u".to_owned(),
            access: true,
            entries: vec![dirs::Entry {
                path: "/home/u/only".to_owned(),
                name: "only".to_owned(),
                kind: dirs::Kind::Dir,
                access: true,
                repo: false,
                origin: None,
            }],
            truncated: false,
        });
        assert!(
            one.trim_end().ends_with("1 directory in /home/u on mac"),
            "{one}"
        );
    }

    #[test]
    fn ls_attention_is_a_spelling_users_type() {
        let cli =
            Cli::try_parse_from(["yantra", "ls", "attention"]).expect("`ls attention` parses");
        assert!(matches!(
            cli.command,
            Some(Command::Ls {
                target: LsTarget::Attention
            })
        ));
    }

    /// The verbs ADR-0023 §5 names, spelled as a person types them.
    #[test]
    fn github_login_logout_status_and_ls_repos_are_spellings_users_type() {
        for (action, wanted) in [
            ("login", GithubAction::Login),
            ("logout", GithubAction::Logout),
            ("status", GithubAction::Status),
        ] {
            let cli = Cli::try_parse_from(["yantra", "github", action]).expect(action);
            assert!(
                matches!(
                    cli.command,
                    Some(Command::Github { action: ref parsed })
                        if std::mem::discriminant(parsed) == std::mem::discriminant(&wanted)
                ),
                "{action}: {:?}",
                cli.command
            );
        }

        let cli = Cli::try_parse_from(["yantra", "ls", "repos", "--search", "yan"])
            .expect("`ls repos --search` parses");
        assert!(matches!(
            cli.command,
            Some(Command::Ls {
                target: LsTarget::Repos { search: Some(ref q) }
            }) if q == "yan"
        ));
        assert!(Cli::try_parse_from(["yantra", "ls", "repos"]).is_ok());
    }

    /// Y-393: one of `<id>` or `--clear` is required, and never both.
    #[test]
    fn github_client_id_takes_an_id_or_clear_and_never_neither_or_both() {
        let cli = Cli::try_parse_from(["yantra", "github", "client-id", "Iv1.abc"])
            .expect("an id parses");
        assert!(matches!(
            cli.command,
            Some(Command::Github {
                action: GithubAction::ClientId { id: Some(ref id), clear: false }
            }) if id == "Iv1.abc"
        ));

        let cli = Cli::try_parse_from(["yantra", "github", "client-id", "--clear"])
            .expect("--clear parses");
        assert!(matches!(
            cli.command,
            Some(Command::Github {
                action: GithubAction::ClientId {
                    id: None,
                    clear: true
                }
            })
        ));

        assert!(Cli::try_parse_from(["yantra", "github", "client-id"]).is_err());
        assert!(
            Cli::try_parse_from(["yantra", "github", "client-id", "Iv1.abc", "--clear"]).is_err()
        );
    }

    fn repo(full_name: &str, private: bool) -> github::Repo {
        github::Repo {
            full_name: full_name.to_owned(),
            private,
            language: Some("Rust".to_owned()),
            pushed_at: None,
            clone_url: format!("https://github.com/{full_name}.git"),
            default_branch: "main".to_owned(),
        }
    }

    /// The filter is on `owner/name`, case-insensitive, and the count under
    /// the table says how many of the whole list it kept — so an empty match
    /// is not mistaken for an empty account.
    #[test]
    fn ls_repos_filters_on_the_full_name_and_counts_what_it_kept() {
        let repos = [
            repo("2002Bishwajeet/yantra", false),
            repo("o/scratch", true),
        ];

        let all = render_repos(&repos, None);
        assert!(all.contains("2002Bishwajeet/yantra"), "{all}");
        assert!(all.contains("private"), "{all}");
        assert!(all.contains("never"), "a repository never pushed to: {all}");
        assert!(all.trim_end().ends_with("2 of 2 repositories"), "{all}");

        let some = render_repos(&repos, Some("YANTRA"));
        assert!(!some.contains("o/scratch"), "{some}");
        assert!(some.trim_end().ends_with("1 of 2 repositories"), "{some}");

        let none = render_repos(&repos, Some("nothing"));
        assert!(!none.contains("REPO"), "no table without rows: {none}");
        assert_eq!(none.trim(), "0 of 2 repositories");
    }

    fn item(repo: &str, number: u64, title: &str) -> attention::Item {
        attention::Item {
            repo: repo.to_string(),
            number,
            title: title.to_string(),
            url: format!("https://github.com/{repo}/issues/{number}"),
            updated_at: "2026-08-09T18:46:24Z".to_string(),
        }
    }

    #[test]
    fn both_kinds_share_one_table_and_the_count_sits_under_it() {
        let out = render_attention(&Attention {
            reviews: vec![item("o/a", 7, "a review")],
            issues: vec![item("o/b", 9, "an issue")],
            notifications: 27,
        });
        assert!(out.contains("review"), "{out}");
        assert!(out.contains("issue"), "{out}");
        // Under the table: the count is the last line, never a row.
        assert!(out.trim_end().ends_with("27 unread notifications"), "{out}");
    }

    /// An empty inbox is a reading, so the count still prints with no table
    /// above it — and it is singular at one.
    #[test]
    fn nothing_waiting_still_says_so() {
        let out = render_attention(&Attention::default());
        assert!(!out.contains("KIND"), "no table without rows: {out}");
        assert_eq!(out.trim(), "0 unread notifications");

        let one = render_attention(&Attention {
            notifications: 1,
            ..Attention::default()
        });
        assert!(one.contains("1 unread notification\n"), "{one}");
    }

    /// The titles this reads carry em dashes and arrows, so truncation that
    /// counted bytes would panic on a boundary rather than shorten a string.
    #[test]
    fn a_title_is_cut_by_character_and_never_mid_codepoint() {
        let wide = "→ ".repeat(80);
        let cut = ellipsise(&wide, 10);
        assert_eq!(cut.chars().count(), 10);
        assert!(cut.ends_with('…'));
        assert_eq!(
            ellipsise("short", 10),
            "short",
            "under the width is untouched"
        );
    }

    #[test]
    fn chat_new_takes_a_workspace_and_an_issue_and_refuses_a_bad_one() {
        let parsed = Cli::try_parse_from(["yantra", "chat", "new", "site", "--issue", "o/r#7"])
            .expect("parses");
        assert!(
            matches!(
                &parsed.command,
                Some(Command::Chat {
                    action: ChatAction::New { workspace: Some(workspace), issue: Some(issue), home: None, .. },
                }) if workspace == "site" && issue.to_string() == "o/r#7"
            ),
            "{parsed:?}"
        );
        assert!(Cli::try_parse_from(["yantra", "chat", "new", "site"]).is_err());
        let bad = Cli::try_parse_from(["yantra", "chat", "new", "site", "--issue", "o/r"])
            .expect_err("no number");
        assert!(bad.to_string().contains("owner/repo#number"), "{bad}");

        let ls = Cli::try_parse_from(["yantra", "chat", "ls", "site"]).expect("parses");
        assert!(matches!(
            ls.command,
            Some(Command::Chat { action: ChatAction::Ls { workspace } }) if workspace == "site"
        ));
    }

    /// ADR-0046 decision 1.1: `--home` takes a machine, the daemon and a
    /// prompt, and no workspace and no issue.
    #[test]
    fn chat_new_home_takes_a_machine_a_daemon_and_a_prompt() {
        let home = [
            "yantra",
            "chat",
            "new",
            "--home",
            "box",
            "--daemon",
            "http://hub:7717",
        ];
        let parsed = Cli::try_parse_from(home.iter().chain(&["--prompt", "hi"])).expect("parses");
        assert!(
            matches!(
                &parsed.command,
                Some(Command::Chat {
                    action: ChatAction::New { workspace: None, issue: None, home: Some(machine), daemon: Some(daemon), prompt: Some(prompt) },
                }) if machine == "box" && daemon == "http://hub:7717" && prompt == "hi"
            ),
            "{parsed:?}"
        );
        for refused in [
            &["site", "--prompt", "hi"][..],
            &["--issue", "o/r#7", "--prompt", "hi"],
            &[],
        ] {
            assert!(
                Cli::try_parse_from(home.iter().chain(refused)).is_err(),
                "{refused:?}"
            );
        }
        assert!(
            Cli::try_parse_from(["yantra", "chat", "new", "--home", "box", "--prompt", "hi"])
                .is_err(),
            "no daemon"
        );
    }

    /// Y-496: `chat rm` is the CLI verb behind the daemon's `DELETE …/threads/{thread}`.
    #[test]
    fn chat_rm_takes_a_workspace_a_thread_and_yes() {
        let parsed =
            Cli::try_parse_from(["yantra", "chat", "rm", "site", "0a1b", "--yes"]).expect("parses");
        assert!(matches!(
            parsed.command,
            Some(Command::Chat { action: ChatAction::Rm { workspace, thread, yes: true, daemon: None } })
                if workspace == "site" && thread == "0a1b"
        ));
        let through = Cli::try_parse_from([
            "yantra",
            "chat",
            "rm",
            "site",
            "0a1b",
            "--daemon",
            "http://hub:7717",
        ])
        .expect("parses");
        assert!(matches!(
            through.command,
            Some(Command::Chat { action: ChatAction::Rm { daemon: Some(daemon), yes: false, .. } })
                if daemon == "http://hub:7717"
        ));
        assert!(Cli::try_parse_from(["yantra", "chat", "rm", "site"]).is_err());
        assert_eq!(
            remove_question("site", "0a1b"),
            "Remove thread 0a1b of site: its worktree, its branch and every uncommitted change? [y/N] "
        );
    }

    #[test]
    fn chat_terminal_takes_a_workspace_and_a_thread() {
        let parsed =
            Cli::try_parse_from(["yantra", "chat", "terminal", "site", "0a1b"]).expect("parses");
        assert!(
            matches!(
                &parsed.command,
                Some(Command::Chat {
                    action: ChatAction::Terminal { workspace, thread },
                }) if workspace == "site" && thread == "0a1b"
            ),
            "{parsed:?}"
        );
        assert!(Cli::try_parse_from(["yantra", "chat", "terminal", "site"]).is_err());
    }

    #[test]
    fn a_new_thread_prints_where_it_is_then_the_draft_after_a_blank_line() {
        let opened = thread::Opened {
            thread: "0a1b".to_owned(),
            branch: "yantra/chat/site/0a1b".to_owned(),
            worktree: "/w/0a1b".to_owned(),
            issue: "o/r#7".to_owned(),
            draft: "Work on o/r#7: Fix\n\nBody".to_owned(),
        };
        assert_eq!(
            render_opened(&opened),
            "thread:   0a1b\nbranch:   yantra/chat/site/0a1b\nworktree: /w/0a1b\n\n\
             Work on o/r#7: Fix\n\nBody\n"
        );
    }

    #[test]
    fn the_thread_list_shows_each_issue_and_pr_state() {
        let thread = |id: &str, issue: Option<&str>, pr| thread::Thread {
            id: id.to_owned(),
            branch: format!("yantra/chat/site/{id}"),
            worktree: format!("/w/{id}"),
            issue: issue.map(str::to_owned),
            title: None,
            from: None,
            pr,
            kept: thread::Kept::default(),
        };
        let url = || "https://github.com/o/r/pull/1".to_owned();
        let rendered = render_threads(&[
            thread(
                "a",
                Some("o/r#7"),
                thread::Pr::Open {
                    number: 12,
                    url: url(),
                },
            ),
            thread("b", None, thread::Pr::None),
            thread(
                "c",
                None,
                thread::Pr::Merged {
                    number: 3,
                    url: url(),
                },
            ),
            thread(
                "d",
                None,
                thread::Pr::Closed {
                    number: 4,
                    url: url(),
                },
            ),
            thread(
                "e",
                None,
                thread::Pr::Unknown {
                    said: "no GitHub grant".to_owned(),
                },
            ),
        ]);
        assert_eq!(
            rendered,
            "THREAD  BRANCH              ISSUE  PR\n\
             a       yantra/chat/site/a  o/r#7  #12 open\n\
             b       yantra/chat/site/b  -      -\n\
             c       yantra/chat/site/c  -      #3 merged\n\
             d       yantra/chat/site/d  -      #4 closed\n\
             e       yantra/chat/site/e  -      unknown: no GitHub grant\n"
        );
        assert_eq!(render_threads(&[]), "no threads\n");
    }

    #[test]
    fn commit_takes_a_message_or_a_draft_but_not_both() {
        let parsed = Cli::try_parse_from(["yantra", "commit", "site", "0a1b", "-m", "Add x"])
            .expect("parses");
        assert!(
            matches!(
                &parsed.command,
                Some(Command::Commit { workspace, thread, message: Some(message), draft: false })
                    if workspace == "site" && thread == "0a1b" && message == "Add x"
            ),
            "{parsed:?}"
        );
        let drafted =
            Cli::try_parse_from(["yantra", "commit", "site", "0a1b", "--draft"]).expect("parses");
        assert!(matches!(
            drafted.command,
            Some(Command::Commit {
                message: None,
                draft: true,
                ..
            })
        ));
        let bare = Cli::try_parse_from(["yantra", "commit", "site", "0a1b"]).expect("parses");
        assert!(matches!(
            bare.command,
            Some(Command::Commit {
                message: None,
                draft: false,
                ..
            })
        ));
        assert!(
            Cli::try_parse_from(["yantra", "commit", "site", "0a1b", "-m", "x", "--draft"])
                .is_err()
        );
        assert!(Cli::try_parse_from(["yantra", "commit", "site"]).is_err());
    }

    #[test]
    fn push_takes_a_workspace_and_a_thread() {
        let parsed = Cli::try_parse_from(["yantra", "push", "site", "0a1b"]).expect("parses");
        assert!(matches!(
            parsed.command,
            Some(Command::Push { workspace, thread }) if workspace == "site" && thread == "0a1b"
        ));
        assert!(Cli::try_parse_from(["yantra", "push", "site"]).is_err());
    }

    #[test]
    fn a_commit_and_a_push_each_print_one_line() {
        let committed = commit::Committed {
            commit: "89abcdef0123456789abcdef0123456789abcdef".to_owned(),
            subject: "Add x".to_owned(),
        };
        assert_eq!(
            render_committed(&committed),
            "committed 89abcdef0123 Add x\n"
        );
        let pushed = commit::Pushed {
            remote: "origin".to_owned(),
            branch: "yantra/7-0a1b".to_owned(),
        };
        assert_eq!(render_pushed(&pushed), "pushed to origin yantra/7-0a1b\n");
    }

    #[test]
    fn pr_open_takes_a_workspace_a_thread_and_optional_text() {
        let parsed =
            Cli::try_parse_from(["yantra", "pr", "open", "site", "0a1b", "--title", "Fix it"])
                .expect("parses");
        assert!(matches!(
            parsed.command,
            Some(Command::Pr { action: PrAction::Open { workspace, thread, title: Some(title), body: None } })
                if workspace == "site" && thread == "0a1b" && title == "Fix it"
        ));
        assert!(Cli::try_parse_from(["yantra", "pr", "open", "site"]).is_err());
    }

    #[test]
    fn pr_merge_takes_a_workspace_a_thread_and_yes() {
        let parsed = Cli::try_parse_from(["yantra", "pr", "merge", "site", "0a1b", "--yes"])
            .expect("parses");
        assert!(matches!(
            parsed.command,
            Some(Command::Pr { action: PrAction::Merge { workspace, thread, yes: true } })
                if workspace == "site" && thread == "0a1b"
        ));
        let asks = Cli::try_parse_from(["yantra", "pr", "merge", "site", "0a1b"]).expect("parses");
        assert!(matches!(
            asks.command,
            Some(Command::Pr {
                action: PrAction::Merge { yes: false, .. }
            })
        ));
        assert!(Cli::try_parse_from(["yantra", "pr", "merge", "site"]).is_err());
    }

    /// Y-496: no `--yes` and no terminal refuses without reading stdin.
    #[test]
    fn pr_merge_refuses_without_a_confirmation() {
        let read = std::cell::Cell::new(false);
        let unread = || {
            read.set(true);
            None
        };
        assert_eq!(confirmed(false, false, unread), Confirmed::NoTerminal);
        assert_eq!(confirmed(true, false, unread), Confirmed::Yes);
        assert!(!read.get(), "a pipe is never read");
        for (typed, want) in [
            ("y\n", Confirmed::Yes),
            ("yes\n", Confirmed::Yes),
            ("\n", Confirmed::No),
            ("n\n", Confirmed::No),
        ] {
            assert_eq!(
                confirmed(false, true, || Some(typed.to_owned())),
                want,
                "{typed:?}"
            );
        }
        assert_eq!(confirmed(false, true, || None), Confirmed::No);
    }

    #[test]
    fn pr_merge_asks_then_prints_the_merge_and_the_branch() {
        let pending = commit::Pending {
            owner: "o".to_owned(),
            repo: "r".to_owned(),
            number: 21,
            url: "https://github.com/o/r/pull/21".to_owned(),
            branch: "yantra/7-0a1b".to_owned(),
            head_sha: "aaa111bbb222ccc333".to_owned(),
            commits: 3,
        };
        assert_eq!(
            merge_question(&pending),
            "Squash-merge PR #21 https://github.com/o/r/pull/21, 3 commits at head aaa111b, and delete branch yantra/7-0a1b? [y/N] "
        );
        let mut merged = commit::MergedPr {
            number: 21,
            url: "https://github.com/o/r/pull/21".to_owned(),
            branch: "yantra/7-0a1b".to_owned(),
            kept: None,
        };
        assert_eq!(
            render_merged(&merged),
            "merged https://github.com/o/r/pull/21\nbranch yantra/7-0a1b deleted\n"
        );
        merged.kept = Some("GitHub answered 403 to the branch delete".to_owned());
        assert_eq!(
            render_merged(&merged),
            "merged https://github.com/o/r/pull/21\nbranch yantra/7-0a1b kept: GitHub answered 403 to the branch delete\n"
        );
    }

    fn stand_in_gh(label: &str, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt as _;
        let path = std::env::temp_dir().join(format!("yantra-gh-{label}-{}", std::process::id()));
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("a script");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
            .expect("executable");
        path
    }

    #[tokio::test]
    async fn gh_token_is_what_gh_printed_without_the_newline() {
        let gh = stand_in_gh("prints", "echo gho_notarealtoken");
        assert_eq!(
            gh_token(&gh).await,
            Some(github::Token::new("gho_notarealtoken".to_owned()))
        );
        let _ = std::fs::remove_file(gh);
    }

    #[tokio::test]
    async fn gh_token_is_none_when_gh_gives_no_token() {
        let refused = stand_in_gh("refused", "echo gho_notarealtoken\nexit 1");
        assert_eq!(gh_token(&refused).await, None);
        let silent = stand_in_gh("silent", "exit 0");
        assert_eq!(gh_token(&silent).await, None);
        let absent = silent.with_extension("absent");
        assert_eq!(gh_token(&absent).await, None);
        for gh in [refused, silent] {
            let _ = std::fs::remove_file(gh);
        }
    }

    #[test]
    fn the_issue_grant_refusal_names_both_fixes() {
        let said = no_issue_grant();
        assert!(said.contains("YANTRA_GITHUB_TOKEN"), "{said}");
        assert!(said.contains("gh auth token"), "{said}");
        assert!(said.contains("gh auth login"), "{said}");
    }

    #[test]
    fn pr_open_prints_opened_or_already_open() {
        let mut opened = commit::Opened {
            owner: "o".to_owned(),
            repo: "r".to_owned(),
            number: 21,
            url: "https://github.com/o/r/pull/21".to_owned(),
            created: true,
        };
        assert_eq!(
            render_pr(&opened),
            "opened https://github.com/o/r/pull/21\n"
        );
        opened.created = false;
        assert_eq!(
            render_pr(&opened),
            "already open https://github.com/o/r/pull/21\n"
        );
    }
}
