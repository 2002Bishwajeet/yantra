//! Launching Claude Code in a session a human can attach to.
//!
//! [ADR-0011] settles the shape: the agent is an ordinary interactive TUI in the
//! tmux session `up` already opens, and **Yantra sends it no input**. That last
//! part is why I-23's trust dialog needs no handling here — the dialog swallows
//! *automated* keystrokes, and there are none. Whoever attaches answers it. The
//! hazard returns the day Yantra drives the agent, and not before.
//!
//! Not handling it is still not the same as not *naming* it: an agent holding at
//! that dialog is inert and looks like a failed launch (I-49), which is what
//! [`TRUST_PROMPT`] is for. Reading the screen is not answering it.
//!
//! Claude Code only, per the one-agent-first guardrail. The interface to extract
//! comes from a second working implementation, never from guessing ahead of one.
//!
//! [ADR-0011]: ../../../docs/adr/0011-claude-code-runs-as-a-tui-in-tmux.md

use crate::ssh::{Exec, Os};
use crate::tmux::{Tmux, sq};

/// Searched in order when `PATH` fails.
///
/// **`$HOME` is in this list, and in [`crate::tmux`]'s deliberately is not.**
/// tmux's reasoning — a `$HOME` install is on `PATH` by construction — is simply
/// false here: Claude Code's installer puts the binary in `~/.local/bin` and
/// puts that directory on `PATH` by editing a shell rc file, which a
/// non-interactive ssh session never reads (**I-34**). Measured on both machines
/// in this fleet: the binary is at `~/.local/bin/claude` on each, and
/// `ssh <mac> 'command -v claude'` answers nothing at all.
///
/// Public because `yantra-agent`'s label probe hits the same wall for `docker`
/// and `tmux` — a LaunchAgent's `PATH` is `/usr/bin:/bin:/usr/sbin:/sbin` — and
/// a second list that drifted from this one is the bug I-34 names. A `const` is
/// inlined at its use site, so sharing it links none of this module.
pub const CANDIDATES: [&str; 6] = [
    "$HOME/.local/bin",    // the official install script
    "$HOME/.claude/local", // `claude migrate-installer` leaves it here
    "/opt/homebrew/bin",   // npm global under Homebrew node, Apple Silicon
    "/usr/local/bin",      // npm global, Intel macOS and generic
    "/opt/local/bin",      // MacPorts
    "/usr/bin",            // distro package
];

/// A fragment of the trust dialog, and the only evidence that separates I-49's
/// inert agent from a pane that merely outlived its agent.
///
/// Measured on 2.1.220 in a detached 80-column pane, which draws
/// `❯ 1. Yes, I trust this folder`; the sentence above that line is wrapped by
/// tmux and this one is not. When a later version rewords it the match stops
/// hitting and the caller keeps the verdict it already had — a name that is
/// missed, never one that is wrong.
pub const TRUST_PROMPT: &str = "trust this folder";

/// The session id Yantra gave the agent in a pane, read back out of the command
/// tmux was asked to run — `None` when that command launched no agent.
///
/// This is the session store Y-044 was going to build: every launch carries
/// `--session-id <uuid>` and [`crate::tmux::Pane::start_command`] keeps it
/// current across a respawn, so tmux already holds the one fact that mattered.
/// Reading it back beats remembering it, because the pane and the record cannot
/// then disagree.
///
/// Both quote characters are trimmed: tmux stores a multi-word start command
/// re-quoted with `"`, so the id arrives as `'…'"` and the launch's own `'` is
/// not the last character (measured on 3.5a and 3.7b).
pub fn session_id_in(start_command: &str) -> Option<&str> {
    start_command
        .split_once("--session-id ")
        .and_then(|(_, rest)| rest.split_whitespace().next())
        .map(|id| id.trim_matches(['\'', '"']))
        .filter(|id| !id.is_empty())
}

/// A located `claude` binary and the operations that use it. Holding the path
/// *is* the cache, exactly as in [`crate::tmux::Tmux`] and for the same reason:
/// it lives as long as the connection it was found through.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Claude {
    path: String,
}

/// What the far side will run, and the id it will run under.
///
/// The id is chosen here rather than discovered afterwards, which is what makes
/// the transcript path predictable — `claude` writes to
/// `~/.claude/projects/<repo, non-alphanumerics → ->/<session_id>.jsonl`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launch {
    pub session_id: String,
    pub command: String,
}

/// One entry from `claude agents --json`.
///
/// Named narrowly for the same reason as [`Status`]: the command also reports
/// `kind`, `startedAt` and a `name`, and what is not named here cannot end up
/// in a Yantra error or log.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct Running {
    pub pid: u32,
    /// The directory the agent was started in — the only field that ties an
    /// entry back to a workspace, since Yantra's session name means nothing
    /// to `claude`.
    pub cwd: String,
    #[serde(rename = "sessionId", default)]
    pub session_id: String,
    #[serde(default)]
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Auth {
    pub logged_in: bool,
    pub method: String,
}

/// Only the two fields Yantra acts on.
///
/// Unknown fields are tolerated because this is someone else's output format,
/// as in [`crate::inventory`] — and here that tolerance is also a privacy
/// boundary. `claude auth status` prints the account's email, org id and org
/// name alongside these two; naming only two fields is how the rest never
/// enters Yantra's memory, its errors, or a log line.
#[derive(Debug, serde::Deserialize)]
struct Status {
    #[serde(rename = "loggedIn")]
    logged_in: bool,
    #[serde(rename = "authMethod", default)]
    auth_method: String,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("claude was not found on PATH or in any of: {searched}")]
    NotFound { searched: String },

    #[error("`claude auth status` on that machine printed something other than its own JSON")]
    Unreadable,

    #[error("claude on that machine is not logged in (auth method: `{method}`)")]
    NotLoggedIn { method: String },

    #[error("could not generate a session id")]
    Random(#[source] std::io::Error),

    #[error(transparent)]
    Ssh(#[from] crate::ssh::Error),
}

/// Finds `binary` on the far side in one round trip, searching [`CANDIDATES`]
/// when the non-interactive `PATH` fails (**I-34**).
///
/// `&'static str` rather than `&str`: the name is interpolated into a remote
/// shell command, so nothing that came out of a config file or a request may
/// reach it. Yantra's own binary names are the only callers there can be.
pub async fn locate<E: Exec>(exec: &E, binary: &'static str) -> Result<Option<String>, Error> {
    let out = exec.exec(&probe(binary)).await?;
    let path = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    Ok((out.success() && path.starts_with('/')).then_some(path))
}

pub(crate) fn probe(binary: &'static str) -> String {
    // `$HOME` is left unquoted in the loop so the remote shell expands it;
    // every path here is a constant, so there is nothing to inject.
    // `(/*)`, not `/*)`: callers embed this in `c=$(…)`, and macOS's bash 3.2
    // ends the substitution at a pattern's unpaired `)` (Y-634).
    format!(
        "p=$(command -v {binary} 2>/dev/null)\n\
         case \"$p\" in (/*) printf '%s\\n' \"$p\"; exit 0 ;; esac\n\
         for d in {dirs}; do\n\
         \x20 [ -x \"$d/{binary}\" ] && {{ printf '%s\\n' \"$d/{binary}\"; exit 0; }}\n\
         done\n\
         exit 1\n",
        dirs = CANDIDATES.join(" "),
    )
}

/// A [`CANDIDATES`] entry for `binary` that this account cannot run, asked only
/// after [`locate`] found none it can. On the hub `/usr/local/bin/claude` links
/// into another account's closed home, and *not found* sent the owner to install
/// what was there (Y-740). A link to nothing is not one: nothing is installed.
pub async fn unrunnable<E: Exec>(exec: &E, binary: &'static str) -> Result<Option<String>, Error> {
    let out = exec.exec(&unrunnable_probe(binary, &CANDIDATES)).await?;
    let path = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    Ok((out.success() && path.starts_with('/')).then_some(path))
}

/// `-e` fails on a link to nothing and on a link into a closed directory alike.
/// Only the kernel's error tells them apart, and `ls -L` is how a shell reads it.
fn unrunnable_probe(binary: &'static str, dirs: &[&str]) -> String {
    format!(
        "for d in {dirs}; do\n\
         \x20 c=\"$d/{binary}\"\n\
         \x20 if [ -e \"$c\" ]; then printf '%s\\n' \"$c\"; exit 0; fi\n\
         \x20 if [ -L \"$c\" ]; then\n\
         \x20   case \"$(LC_ALL=C ls -Ld \"$c\" 2>&1)\" in (*'Permission denied'*) printf '%s\\n' \"$c\"; exit 0 ;; esac\n\
         \x20 fi\n\
         done\n\
         exit 1\n",
        dirs = dirs.join(" "),
    )
}

/// [`Claude::resolve`], and whether the machine's C library is musl, in the one
/// round trip the launch already made — the musl answer decides one variable
/// in the start command ([`launch_command`]).
async fn resolve_with_libc<E: Exec>(exec: &E) -> Result<(Claude, bool), Error> {
    let script = format!(
        "({})\ns=$?\nls /lib/ld-musl-* >/dev/null 2>&1 && echo musl\nexit $s\n",
        probe("claude")
    );
    let out = exec.exec(&script).await?;
    let said = String::from_utf8_lossy(&out.stdout);
    let musl = said.lines().any(|line| line.trim() == "musl");
    match said
        .lines()
        .map(str::trim)
        .find(|line| line.starts_with('/'))
    {
        Some(path) if out.success() => Ok((
            Claude {
                path: path.to_owned(),
            },
            musl,
        )),
        _ => Err(Error::NotFound {
            searched: CANDIDATES.join(", "),
        }),
    }
}

impl Claude {
    /// Finds `claude` on the far side in one round trip (I-34).
    pub async fn resolve<E: Exec>(exec: &E) -> Result<Self, Error> {
        match locate(exec, "claude").await? {
            Some(path) => Ok(Self { path }),
            None => Err(Error::NotFound {
                searched: CANDIDATES.join(", "),
            }),
        }
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    /// What Claude Code believes is running, from its own registry.
    ///
    /// The second of Y-063's two sources, and needs **no TTY** — which is what
    /// makes it usable over the ADR-0006 envelope at all. A machine whose
    /// `claude` is too old to know the subcommand answers nothing rather than
    /// failing: an unavailable second opinion is not the same as a contradiction,
    /// and the caller has to be able to tell those apart.
    pub async fn agents<E: Exec>(&self, exec: &E) -> Result<Vec<Running>, Error> {
        let out = exec
            .exec(&format!("{} agents --json", sq(&self.path)))
            .await?;
        if !out.success() {
            return Ok(Vec::new());
        }
        Ok(registry(&out.stdout))
    }

    /// Asks the agent which credential it can find — never whether it works
    /// (**I-53**).
    ///
    /// The JSON is on stdout whether or not it is logged in, and the exit status
    /// is 1 in the negative case — so the status is not what is read here.
    ///
    /// On macOS the question is asked **inside the tmux server** rather than over
    /// ssh, because the answer depends on which process asks: ssh lands in
    /// launchd's `Background` domain, where the login keychain is unreadable
    /// (**I-44**), while the pane the agent will run in is forked by that server
    /// ([ADR-0018] §5). Over ssh this would answer `false` on a Mac forever and
    /// refuse the one route that works.
    ///
    /// [ADR-0018]: ../../../docs/adr/0018-the-tmux-server-carries-the-macos-login-session.md
    pub async fn auth<E: Exec>(&self, exec: &E, tmux: &Tmux, os: Os) -> Result<Auth, Error> {
        let out = exec
            .exec(&auth_command(&self.path, &tmux.command(), os))
            .await?;
        let status: Status = serde_json::from_slice(&out.stdout).map_err(|_| Error::Unreadable)?;
        Ok(Auth {
            logged_in: status.logged_in,
            method: status.auth_method,
        })
    }
}

fn auth_command(claude: &str, tmux: &str, os: Os) -> String {
    let ask = format!("{} auth status", sq(claude));
    match os {
        Os::Other => ask,
        Os::MacOs => crate::tmux::run_shell(tmux, &ask),
    }
}

/// Whether the agent opens a new conversation or picks up the last one in
/// `repo`. See [`crate::resume`] for why resuming is spelled `--continue`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[doc(hidden)]
pub enum Mode {
    New,
    Resume,
}

/// Resolve, check, and produce the command the session will run.
///
/// The auth check is a gate rather than a diagnostic, and it earns that by
/// **I-44**: on macOS an agent launched over SSH cannot read the login keychain,
/// so it comes up unauthenticated while looking entirely healthy. Verified
/// against the machine that has the problem — `claude auth status` there answers
/// `loggedIn: false`. Refusing turns a silent useless session into a refusal
/// that names its reason.
///
/// `tmux` is where that check runs on macOS, and `os` is what decides — see
/// [`Claude::auth`]. What a pass means is bounded by **I-53**: a credential was
/// found where the agent will run, and nothing about whether it works.
pub async fn prepare<E: Exec>(exec: &E, repo: &str, tmux: &Tmux, os: Os) -> Result<Launch, Error> {
    ready(exec, repo, tmux, os, Mode::New).await
}

/// [`prepare`], for an agent that continues the last conversation in `repo`
/// rather than starting one. The id is still Yantra's, and still fresh.
pub async fn resume<E: Exec>(exec: &E, repo: &str, tmux: &Tmux, os: Os) -> Result<Launch, Error> {
    ready(exec, repo, tmux, os, Mode::Resume).await
}

async fn ready<E: Exec>(
    exec: &E,
    repo: &str,
    tmux: &Tmux,
    os: Os,
    mode: Mode,
) -> Result<Launch, Error> {
    let (claude, musl) = resolve_with_libc(exec).await?;
    let auth = claude.auth(exec, tmux, os).await?;
    if !auth.logged_in {
        return Err(Error::NotLoggedIn {
            method: auth.method,
        });
    }
    let session_id = new_session_id()?;
    Ok(Launch {
        command: launch_command(claude.path(), repo, &session_id, mode, musl),
        session_id,
    })
}

/// `cd` because `claude` has no cwd flag, and `exec` so the pane's process *is*
/// the agent — which is what lets I-4's `remain-on-exit` report how it ended.
///
/// The `cd` is not redundant with tmux's `-c`: `respawn-pane` without `-c` reuses
/// the pane's start directory, and the fleet runs two tmux versions (I-42), so
/// this does not rest on that behaviour being identical in both.
///
/// It is also what makes [`Mode::Resume`] work at all: `--continue` resolves the
/// conversation from the **cwd**, so the `cd` is the argument.
///
/// `musl` exports `USE_BUILTIN_RIPGREP=0` for the agent alone: the ripgrep it
/// bundles does not run there, and the vendor's docs name this variable
/// (ADR-0028 §5's note). Never on glibc, where no system `rg` may exist.
///
/// `PIPEWIRE_NODE=yantra-mic` on every launch makes ALSA's `default` record
/// from the virtual microphone for the agent alone (ADR-0031 §3). Where there
/// is no such node, nothing reads it.
// Public for `yantra`'s mic test, which must start the session the way Yantra does.
#[doc(hidden)]
pub fn launch_command(
    claude: &str,
    repo: &str,
    session_id: &str,
    mode: Mode,
    musl: bool,
) -> String {
    // Measured on 2.1.220: `--session-id` beside `--continue` is refused outright
    // unless `--fork-session` is there too.
    let resuming = match mode {
        Mode::New => "",
        Mode::Resume => " --continue --fork-session",
    };
    let ripgrep = if musl {
        "export USE_BUILTIN_RIPGREP=0 && "
    } else {
        ""
    };
    format!(
        "cd {} && export PIPEWIRE_NODE=yantra-mic && {ripgrep}exec {}{resuming} --session-id {}",
        sq(repo),
        sq(claude),
        sq(session_id)
    )
}

/// A version-4 UUID, because that is what `--session-id` takes.
fn new_session_id() -> Result<String, Error> {
    uuid().map_err(Error::Random)
}

/// A version-4 UUID.
pub(crate) fn uuid() -> std::io::Result<String> {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).map_err(std::io::Error::other)?;
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let hex = |r: &[u8]| -> String { r.iter().map(|x| format!("{x:02x}")).collect() };
    Ok(format!(
        "{}-{}-{}-{}-{}",
        hex(&b[0..4]),
        hex(&b[4..6]),
        hex(&b[6..8]),
        hex(&b[8..10]),
        hex(&b[10..16])
    ))
}

fn registry(stdout: &[u8]) -> Vec<Running> {
    let entries: Vec<serde_json::Value> = serde_json::from_slice(stdout).unwrap_or_default();
    // 2.1.318 lists background agents with no `pid`; they run in no pane, so
    // drop each one rather than let it empty the whole registry (Y-639).
    entries
        .into_iter()
        .filter_map(|e| serde_json::from_value(e).ok())
        .collect()
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    // macOS's bash 3.2 closes a `$(…)` at the first unpaired `)`, and three
    // callers embed the probe in `c=$(…)` (Y-634).
    #[test]
    fn the_probe_pairs_every_paren_so_it_survives_bash_3_2() {
        let probe = probe("claude");
        assert_eq!(probe.matches('(').count(), probe.matches(')').count());
    }

    /// Y-740: a link into a closed home and a file without `x` are there and do
    /// not run. A link to nothing is not there.
    #[test]
    fn a_binary_this_account_cannot_run_is_named_and_an_absent_one_is_not() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let root = std::env::temp_dir().join(format!("yantra-unrunnable-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (closed, linked, chained, dangling, plain, empty) = (
            root.join("closed"),
            root.join("linked"),
            root.join("chained"),
            root.join("dangling"),
            root.join("plain"),
            root.join("empty"),
        );
        for dir in [&closed, &linked, &chained, &dangling, &plain, &empty] {
            std::fs::create_dir_all(dir).expect("a directory");
        }
        std::fs::write(closed.join("claude"), "#!/bin/sh\n").expect("a file");
        std::fs::set_permissions(
            closed.join("claude"),
            std::fs::Permissions::from_mode(0o755),
        )
        .expect("chmod");
        std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o000)).expect("chmod");
        symlink(closed.join("claude"), linked.join("claude")).expect("a link");
        symlink("../linked/claude", chained.join("claude")).expect("a link");
        symlink(root.join("gone/claude"), dangling.join("claude")).expect("a link");
        std::fs::write(plain.join("claude"), "#!/bin/sh\n").expect("a file");

        let run = |first: &std::path::Path, second: &std::path::Path| {
            let dirs = [
                first.to_str().expect("utf-8"),
                second.to_str().expect("utf-8"),
            ];
            let out = std::process::Command::new("sh")
                .args(["-c", &unrunnable_probe("claude", &dirs)])
                .output()
                .expect("sh runs");
            (
                out.status.success(),
                String::from_utf8_lossy(&out.stdout).trim().to_owned(),
            )
        };
        for dir in [&linked, &chained, &plain] {
            let want = dir.join("claude").display().to_string();
            assert_eq!(run(&empty, dir), (true, want), "{}", dir.display());
        }
        for dir in [&dangling, &empty] {
            assert_eq!(
                run(&empty, dir),
                (false, String::new()),
                "{}",
                dir.display()
            );
        }
        // A link to nothing does not hide a closed one later in the list.
        let want = linked.join("claude").display().to_string();
        assert_eq!(run(&dangling, &linked), (true, want));

        std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        std::fs::remove_dir_all(&root).expect("cleanup");
    }

    #[test]
    fn a_session_id_is_a_v4_uuid() {
        let id = new_session_id().expect("the OS has entropy");
        assert_eq!(id.len(), 36);
        let parts: Vec<&str> = id.split('-').collect();
        assert_eq!(
            parts.iter().map(|p| p.len()).collect::<Vec<_>>(),
            [8, 4, 4, 4, 12]
        );
        assert!(id.chars().all(|c| c.is_ascii_hexdigit() || c == '-'));
        assert!(id[14..15].starts_with('4'), "version nibble: {id}");
        assert!(
            ['8', '9', 'a', 'b'].contains(&id[19..20].chars().next().unwrap_or('z')),
            "variant nibble: {id}"
        );
        assert_ne!(
            id,
            new_session_id().expect("the OS has entropy"),
            "two launches must not share a transcript"
        );
    }

    /// A repo path comes from a config file and reaches a remote shell, so this
    /// is the same trust boundary I-26 drew — not a tidiness check.
    #[test]
    fn a_hostile_repo_path_cannot_break_out_of_the_command() {
        // Asserted as an exact string rather than by hunting for the payload:
        // the correctly-escaped form still *contains* `; rm -rf ~; `, inside
        // quotes, so a substring search cannot tell safe from unsafe. Whether a
        // shell agrees is proved on a real one in `tests/agent.rs`.
        assert_eq!(
            launch_command(
                "/usr/bin/claude",
                "/tmp/x'; rm -rf ~; '",
                "an-id",
                Mode::New,
                false
            ),
            r"cd '/tmp/x'\''; rm -rf ~; '\''' && export PIPEWIRE_NODE=yantra-mic && exec '/usr/bin/claude' --session-id 'an-id'"
        );
        assert_eq!(
            launch_command(
                "/usr/bin/claude",
                "/tmp/x'; rm -rf ~; '",
                "an-id",
                Mode::Resume,
                false
            ),
            r"cd '/tmp/x'\''; rm -rf ~; '\''' && export PIPEWIRE_NODE=yantra-mic && exec '/usr/bin/claude' --continue --fork-session --session-id 'an-id'"
        );
    }

    #[test]
    fn the_launch_command_cds_and_execs() {
        let cmd = launch_command(
            "/home/u/.local/bin/claude",
            "/srv/repo",
            "abc",
            Mode::New,
            false,
        );
        assert!(cmd.starts_with("cd '/srv/repo' && "), "{cmd}");
        assert!(
            cmd.contains(" && exec '/home/u/.local/bin/claude' "),
            "{cmd}"
        );
        assert!(cmd.contains("--session-id 'abc'"), "{cmd}");
    }

    /// ADR-0028 §5's note, both halves: the variable is set at launch on musl,
    /// and never on glibc, where a machine with no system `rg` would lose
    /// search. The `exec` still makes the pane's process the agent.
    #[test]
    fn only_a_musl_launch_carries_the_ripgrep_variable() {
        let musl = launch_command("/usr/bin/claude", "/srv/repo", "abc", Mode::New, true);
        assert_eq!(
            musl,
            "cd '/srv/repo' && export PIPEWIRE_NODE=yantra-mic && export USE_BUILTIN_RIPGREP=0 \
             && exec '/usr/bin/claude' --session-id 'abc'"
        );
        let glibc = launch_command("/usr/bin/claude", "/srv/repo", "abc", Mode::New, false);
        assert!(!glibc.contains("USE_BUILTIN_RIPGREP"), "{glibc}");
    }

    /// ADR-0031 §3: every launch, on either C library, names the virtual
    /// microphone before it execs the agent.
    #[test]
    fn every_launch_carries_the_microphone_variable() {
        for musl in [false, true] {
            for mode in [Mode::New, Mode::Resume] {
                let cmd = launch_command("/usr/bin/claude", "/srv/repo", "abc", mode, musl);
                let at = cmd.find("export PIPEWIRE_NODE=yantra-mic && ");
                assert!(
                    at.is_some_and(|at| at < cmd.find("exec ").unwrap_or(0)),
                    "{cmd}"
                );
            }
        }
    }

    /// The three flags are one decision, and each is load-bearing: `--continue`
    /// because Yantra kept no id to pass `--resume`, `--fork-session` because
    /// 2.1.220 refuses `--session-id` beside `--continue` without it, and
    /// `--session-id` because that is what keeps the transcript path predictable.
    #[test]
    fn resuming_continues_the_last_conversation_under_an_id_yantra_chose() {
        assert_eq!(
            launch_command(
                "/home/u/.local/bin/claude",
                "/srv/repo",
                "abc",
                Mode::Resume,
                false
            ),
            "cd '/srv/repo' && export PIPEWIRE_NODE=yantra-mic && exec \
             '/home/u/.local/bin/claude' --continue --fork-session --session-id 'abc'"
        );
    }

    /// A launch that quietly carried the last conversation into a *new* session
    /// would be the same bug in the other direction.
    #[test]
    fn a_new_launch_carries_none_of_the_resume_flags() {
        let cmd = launch_command("/usr/bin/claude", "/srv/repo", "abc", Mode::New, false);
        assert!(!cmd.contains("--continue"), "{cmd}");
        assert!(!cmd.contains("--fork-session"), "{cmd}");
    }

    /// Exactly what tmux 3.7b returned for a pane respawned with
    /// [`launch_command`]'s output — the wrapping `"` is tmux's own, and every
    /// real launch has one, since it re-quotes anything with a space in it.
    /// `status` never saw this: it asks whether there is an id, not what it is.
    #[test]
    fn the_id_survives_the_quotes_tmux_puts_around_a_start_command() {
        let started = "\"cd '/srv/repo' && exec '/usr/bin/claude' --session-id 'd4c3b2a1-0000-4000-8000-000000000000'\"";
        assert_eq!(
            session_id_in(started),
            Some("d4c3b2a1-0000-4000-8000-000000000000"),
            "a trailing quote here becomes a transcript filename that cannot exist"
        );
        assert_eq!(session_id_in("sleep 300"), None);
    }

    /// The fields Yantra does not name must not arrive with the ones it does.
    #[test]
    fn only_the_two_fields_are_read_and_the_rest_are_dropped() {
        let raw = br#"{"loggedIn":true,"authMethod":"claude.ai","email":"someone@example.com","orgId":"an-org"}"#;
        let status: Status = serde_json::from_slice(raw).expect("real 2.1.220 output parses");
        assert!(status.logged_in);
        assert_eq!(status.auth_method, "claude.ai");
        assert!(
            !format!("{status:?}").contains("example.com"),
            "the account's email must not survive into anything Yantra can print"
        );
    }

    /// ADR-0018 §5, as an exact string because every part of it is load-bearing:
    /// the tmux path is absolute (I-34), the server is Yantra's, the whole ask is one `run-shell`
    /// argument, and the `exit 0` is what keeps tmux's own `'…' returned 1` off
    /// the stdout this JSON is parsed out of.
    #[test]
    fn the_macos_gate_asks_inside_the_tmux_server_and_linux_asks_directly() {
        assert_eq!(
            auth_command(
                "/Users/u/.local/bin/claude",
                "'/opt/homebrew/bin/tmux' -L yantra -N",
                Os::MacOs
            ),
            "'/opt/homebrew/bin/tmux' -L yantra -N run-shell \
             ''\\''/Users/u/.local/bin/claude'\\'' auth status; exit 0'"
        );
        assert_eq!(
            auth_command("/home/u/.local/bin/claude", "/usr/bin/tmux", Os::Other),
            "'/home/u/.local/bin/claude' auth status",
            "Linux reads the credential from a file, so the ssh session is the right process"
        );
    }

    /// The shape 2.1.318 printed on cachyos-g14, with the names scrubbed.
    #[test]
    fn a_background_agent_with_no_pid_does_not_empty_the_registry() {
        let raw = br#"[
          {"id":"b01412b5","cwd":"/srv/repo","kind":"background","startedAt":1789245229327,
           "sessionId":"b01412b5-0000-4000-8000-000000000000","name":"a task","state":"blocked"},
          {"pid":2956840,"cwd":"/srv/repo","kind":"interactive","startedAt":1793677761631,
           "sessionId":"a77f3df9-0000-4000-8000-000000000000","name":"a-session","status":"busy"}
        ]"#;
        assert_eq!(
            registry(raw),
            [Running {
                pid: 2_956_840,
                cwd: "/srv/repo".into(),
                session_id: "a77f3df9-0000-4000-8000-000000000000".into(),
                status: "busy".into(),
            }]
        );
    }

    /// Exactly what the MacBook printed over ssh while I-44 was in force.
    #[test]
    fn the_not_logged_in_shape_parses_rather_than_erroring() {
        let raw = br#"{"loggedIn":false,"authMethod":"none","apiProvider":"firstParty"}"#;
        let status: Status = serde_json::from_slice(raw).expect("the negative case parses too");
        assert!(!status.logged_in);
        assert_eq!(status.auth_method, "none");
    }
}
