//! Running one command on one machine, over the system `ssh` binary (I-20).
//!
//! Three things here look like over-engineering and are not. Each fixes a
//! defect in `ssh(1)` that is unrecoverable at the `ssh` layer — see ADR-0006:
//!
//! - **The sentinel.** `ssh` reports a signal-killed remote command as exit 255
//!   with empty stderr, indistinguishable from a dropped connection. The remote
//!   side reports its own status instead; presence of the sentinel is the
//!   transport verdict, its value is the command verdict.
//! - **The base64 payload.** `ssh` joins its arguments and hands them to the
//!   remote *login shell*, so a repo path containing `$(...)` is remote code
//!   execution. A quote-free wire format removes the quoting problem entirely.
//! - **`-E`.** Diverts `ssh`'s own diagnostics off stderr so stderr belongs to
//!   the command. A server's banner is the exception: `ssh` writes it to
//!   stderr, so the payload marks where the command's stderr starts.
//!
//! A stdin-EOF watchdog was tried and withdrawn — it killed every command that
//! took longer than a few hundred milliseconds. See ADR-0008.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::time::Instant;

/// The longest `ControlPath` that works. The master binds the path plus a
/// 17-character temporary suffix, so this is below `sun_path` (108 on Linux).
#[cfg(target_os = "macos")]
const CONTROL_PATH_LIMIT: usize = 86;
#[cfg(not(target_os = "macos"))]
const CONTROL_PATH_LIMIT: usize = 90;

/// How long an idle multiplexed connection is kept alive, in seconds.
const CONTROL_PERSIST: &str = "300";

/// How many commands of one machine may be past their limit before
/// [`Exec::exec_within`] sends that machine no more. Each one holds a session
/// on the shared connection, and sshd's default `MaxSessions` is 10 (R7).
/// `doctor` has at most 8 in flight, so with 2 late the connection holds 10.
const HELD: usize = 3;

/// What a Tailscale SSH `check` rule says in its banner before it holds the auth
/// stage. `join.sh` and `tests/fixture/listen.py` in yantrad read these words.
pub(crate) const BROWSER_CHECK: &str = "Tailscale SSH requires an additional check";

/// No link: the one Tailscale sent dies with this `ssh`, and it is not for a page.
pub(crate) const BROWSER_DIAGNOSIS: &str = "Tailscale SSH requires an additional check, which \
                                            needs a browser sign-in that Yantra cannot finish, so \
                                            ssh was stopped";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Machine {
    pub host: String,
    pub user: Option<String>,
    pub port: Option<u16>,
    pub identity: Option<PathBuf>,
    /// Directory holding multiplexing sockets and the known-hosts file.
    pub state_dir: PathBuf,
}

/// A machine reached by ssh destination alone, letting `~/.ssh/config` supply
/// user, port and identity (ADR-0009). `None` if no state directory exists.
///
/// Control sockets are runtime state, and the runtime directory is also the
/// shortest — which matters against I-28's 90-byte path budget.
pub fn machine_at(host: &str) -> Option<Machine> {
    Some(Machine {
        host: host.to_owned(),
        user: None,
        port: None,
        identity: None,
        state_dir: state_dir()?,
    })
}

/// The directory [`machine_at`] gives every machine.
pub fn state_dir() -> Option<PathBuf> {
    use etcetera::BaseStrategy as _;
    let base = etcetera::choose_base_strategy().ok()?;
    Some(
        base.runtime_dir()
            .unwrap_or_else(|| base.data_dir())
            .join("yantra"),
    )
}

impl Machine {
    /// I-63: `--` keeps a name beginning with `-` from being read as an option.
    /// It also ends option parsing for the command that follows.
    fn destination_args(&self) -> [String; 2] {
        let destination = match &self.user {
            Some(user) => format!("{user}@{}", self.host),
            None => self.host.clone(),
        };
        ["--".to_owned(), destination]
    }

    fn control_path(&self) -> PathBuf {
        self.state_dir.join("cm").join("%C")
    }

    fn known_hosts(&self) -> PathBuf {
        self.state_dir.join("known_hosts")
    }

    /// The connection every `ssh` Yantra runs shares: one multiplexed socket per
    /// machine (I-20) inside I-28's path budget, and this machine's own
    /// known-hosts rather than the caller's.
    fn connection_args(&self) -> Vec<String> {
        let mut options = vec![
            "BatchMode=yes".to_owned(),
            "StrictHostKeyChecking=accept-new".to_owned(),
            "ConnectTimeout=10".to_owned(),
            // The only defence against a host that freezes without closing TCP.
            "ServerAliveInterval=15".to_owned(),
            "ServerAliveCountMax=3".to_owned(),
            "ControlMaster=auto".to_owned(),
            format!("ControlPersist={CONTROL_PERSIST}"),
            format!("ControlPath={}", self.control_path().display()),
            format!("UserKnownHostsFile={}", self.known_hosts().display()),
        ];

        let mut args = Vec::new();
        if let Some(port) = self.port {
            args.push("-p".to_owned());
            args.push(port.to_string());
        }
        if let Some(identity) = &self.identity {
            args.push("-i".to_owned());
            args.push(identity.display().to_string());
            options.push("IdentitiesOnly=yes".to_owned());
        }
        for option in options {
            args.push("-o".to_owned());
            args.push(option);
        }
        args
    }

    /// Removes this machine's line from Yantra's known-hosts, so the next
    /// connection records the key it is offered (`accept-new`). Answers whether
    /// a line was there. `ssh -G` names the host the way `ssh` recorded it, and
    /// `ssh-keygen -R` also finds a hashed line (I-20: both are system binaries).
    pub async fn forget_host_key(&self) -> Result<bool, Error> {
        let file = self.known_hosts();
        if !file.exists() {
            return Ok(false);
        }
        let mut resolve = vec!["-G".to_owned()];
        resolve.extend(self.connection_args());
        resolve.extend(self.destination_args());
        let resolved = String::from_utf8_lossy(&forget_step("ssh", &resolve).await?).into_owned();
        let said = |key: &str| {
            resolved
                .lines()
                .find_map(|line| line.strip_prefix(key)?.strip_prefix(' '))
                .map(str::trim)
        };
        let (Some(host), Some(port)) = (said("hostname"), said("port")) else {
            return Err(Error::Forget {
                said: format!("`ssh -G` named no hostname and port for {}", self.host),
            });
        };
        let name = if port == "22" {
            host.to_owned()
        } else {
            format!("[{host}]:{port}")
        };
        let removed = forget_step(
            "ssh-keygen",
            &[
                "-R".to_owned(),
                name,
                "-f".to_owned(),
                file.display().to_string(),
            ],
        )
        .await?;
        Ok(String::from_utf8_lossy(&removed).contains(" found: line "))
    }

    /// The control sockets live here, and `ssh` will not create the directory.
    fn prepare_sockets(&self) -> Result<(), Error> {
        let sockets = self.state_dir.join("cm");
        std::fs::create_dir_all(&sockets).map_err(|source| Error::StateDir {
            path: sockets,
            source,
        })
    }
}

/// One step of [`Machine::forget_host_key`], answering its stdout.
async fn forget_step(program: &str, args: &[String]) -> Result<Vec<u8>, Error> {
    let out = tokio::process::Command::from(crate::scrubbed(program))
        .args(args)
        .stdin(Stdio::null())
        .output()
        .await
        .map_err(|e| Error::Forget {
            said: format!("could not run `{program}`: {e}"),
        })?;
    if !out.status.success() {
        return Err(Error::Forget {
            said: format!(
                "`{program}` failed ({}): {}",
                out.status,
                String::from_utf8_lossy(&out.stderr).trim()
            ),
        });
    }
    Ok(out.stdout)
}

/// Which operating system the far side answered with, to the resolution the two
/// macOS code paths need (ADR-0018 §1 and §5) and no finer.
///
/// Deliberately not [`crate::inventory::Os`]: that one is what *Tailscale* said
/// about a node, and ADR-0009 leaves no key joining a workspace's `machine` to
/// one of those. This is what the machine itself answered on this connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    MacOs,
    Other,
}

/// Asks the machine what it runs.
///
/// A `uname` that did not answer is an error rather than [`Os::Other`]: the
/// caller gates a refusal on this, and defaulting would silently disable it on
/// the one platform it exists for (R-23).
pub async fn os<E: Exec>(exec: &E) -> Result<Os, Error> {
    let out = exec.exec("uname -s").await?;
    let said = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if !out.success() || said.is_empty() {
        return Err(Error::Uname { said });
    }
    Ok(if said == "Darwin" {
        Os::MacOs
    } else {
        Os::Other
    })
}

/// What the remote command did. Only produced when the sentinel came back, so
/// `status` is always the command's own — never `ssh`'s.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Output {
    /// The remote exit status, or `128 + signal` if it was killed.
    pub status: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl Output {
    pub fn success(&self) -> bool {
        self.status == 0
    }
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// `%C` expands to 40 characters, so the parent directory must be short.
    #[error("control socket path would be {len} bytes, over the {limit}-byte limit: {}", path.display())]
    ControlPathTooLong {
        path: PathBuf,
        len: usize,
        limit: usize,
    },

    #[error("could not prepare the ssh state directory {}", path.display())]
    StateDir {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("could not spawn `ssh` — is OpenSSH installed and on PATH?")]
    Spawn(#[source] std::io::Error),

    /// The sentinel never came back, so the command's fate is unknown. This is
    /// deliberately distinct from a command that ran and failed.
    #[error("ssh to {host} failed before the command reported a status: {diagnosis}")]
    Transport { host: String, diagnosis: String },

    #[error("could not ask that machine which operating system it runs: `uname -s` said `{said}`")]
    Uname { said: String },

    #[error("could not forget the recorded host key: {said}")]
    Forget { said: String },

    /// The caller stopped waiting. The far command may still run (I-27).
    #[error("the command did not finish within {seconds}s")]
    TimedOut { seconds: u64 },

    /// [`Exec::exec_within`] sent nothing, because one more run would be one
    /// more process that machine keeps (I-27).
    #[error("the command was not sent: {why}")]
    NotSent { why: String },
}

/// The seam the layers above are tested against (§B2). Implementations of this
/// trait are the only thing that may talk to a real machine.
pub trait Exec {
    fn exec(
        &self,
        command: &str,
    ) -> impl std::future::Future<Output = Result<Output, Error>> + Send;

    /// [`Exec::exec`] that stops waiting at `limit`. A fake has no far side,
    /// so this default only stops; [`Ssh`] also refuses to send the command
    /// again while its last run has not ended.
    fn exec_within(
        &self,
        command: &str,
        limit: Duration,
    ) -> impl std::future::Future<Output = Result<Output, Error>> + Send
    where
        Self: Sync,
    {
        async move {
            tokio::time::timeout(limit, self.exec(command))
                .await
                .unwrap_or(Err(Error::TimedOut {
                    seconds: limit.as_secs(),
                }))
        }
    }
}

/// One command sent with a limit whose local `ssh` has not ended. That `ssh`
/// ends when the far command ends, so this is how long the machine keeps it.
struct Run {
    machine: Machine,
    command: String,
    late_at: Instant,
}

static RUNS: Mutex<Vec<Arc<Run>>> = Mutex::new(Vec::new());

fn runs() -> MutexGuard<'static, Vec<Arc<Run>>> {
    RUNS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Takes its run off [`RUNS`] when the local `ssh` ends, however it ends.
struct Ended(Arc<Run>);

impl Drop for Ended {
    fn drop(&mut self) {
        runs().retain(|run| !Arc::ptr_eq(run, &self.0));
    }
}

#[derive(Debug, Clone)]
pub struct Ssh {
    machine: Machine,
}

impl Ssh {
    /// Fails fast on a control path that is too long, turning what would
    /// otherwise be an opaque 255 at first use into a configuration error.
    pub fn new(machine: Machine) -> Result<Self, Error> {
        let path = machine.control_path();
        let len = path.as_os_str().len();
        if len > CONTROL_PATH_LIMIT {
            return Err(Error::ControlPathTooLong {
                path,
                len,
                limit: CONTROL_PATH_LIMIT,
            });
        }
        Ok(Self { machine })
    }

    /// The argv for an `ssh` that must have a terminal at both ends — the third
    /// call shape, and the one [`Exec`] cannot express. Same multiplexed socket
    /// and same known-hosts as [`Exec::exec`]; `-tt` where that sets
    /// `RequestTTY=no`, and ssh's own diagnostics left on the screen the user is
    /// looking at.
    pub(crate) fn tty_argv(&self, command: &str) -> Result<Vec<String>, Error> {
        let mut args = self.login_argv()?;
        args.push(command.to_owned());
        Ok(args)
    }

    /// [`Self::tty_argv`] with no command, so the far side runs the account's
    /// login shell (ADR-0046 §2). `%C` hashes the user, so this rides a master
    /// of its own.
    pub(crate) fn login_argv(&self) -> Result<Vec<String>, Error> {
        self.machine.prepare_sockets()?;
        let mut args = self.machine.connection_args();
        args.extend(["-o".to_owned(), "LogLevel=ERROR".to_owned()]);
        args.push("-tt".to_owned());
        args.extend(self.machine.destination_args());
        Ok(args)
    }

    /// The fourth call shape: a long-lived command whose stdin and stdout are
    /// the conversation, as an ACP agent's are. No sentinel, because the
    /// command's status is not the answer; the stream is.
    pub(crate) fn stdio(&self, command: &str) -> Result<Piped, Error> {
        self.piped("ssh", command, false)
    }

    /// [`Ssh::stdio`] in its own process group, for `yantra mic`: a terminal's
    /// Ctrl-C would end `ssh` before the far side drains.
    pub(crate) fn stdio_detached(&self, command: &str) -> Result<Piped, Error> {
        self.piped("ssh", command, true)
    }

    fn piped(&self, program: &str, command: &str, detached: bool) -> Result<Piped, Error> {
        self.machine.prepare_sockets()?;
        let log = LogFile::new(&self.machine.state_dir)?;

        let mut ssh = tokio::process::Command::from(crate::scrubbed(program));
        ssh.args(self.stdio_argv(command, log.path()))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if detached {
            ssh.process_group(0);
        }
        let mut child = ssh.spawn().map_err(Error::Spawn)?;
        let (Some(stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            return Err(Error::Spawn(std::io::Error::other(
                "ssh started without the pipes it was given",
            )));
        };
        Ok(Piped {
            child,
            stdin,
            stdout,
            stderr,
            log,
        })
    }

    fn stdio_argv(&self, command: &str, log: &Path) -> Vec<String> {
        let mut args = vec!["-E".to_owned(), log.display().to_string()];
        args.extend(self.machine.connection_args());
        // INFO, as in `exec`: Tailscale's policy refusal is a banner (Y-412).
        args.extend(["-o", "LogLevel=INFO", "-o", "RequestTTY=no"].map(str::to_owned));
        args.extend(self.machine.destination_args());
        args.push(stdio_payload(command));
        args
    }
}

/// An `ssh` running one command with its three streams held open.
#[derive(Debug)]
pub(crate) struct Piped {
    pub(crate) child: tokio::process::Child,
    pub(crate) stdin: tokio::process::ChildStdin,
    pub(crate) stdout: tokio::process::ChildStdout,
    pub(crate) stderr: tokio::process::ChildStderr,
    /// What `ssh` itself said, which is the only reason a refused connection
    /// gives. Removed when this is dropped.
    pub(crate) log: LogFile,
}

impl Exec for Ssh {
    async fn exec(&self, command: &str) -> Result<Output, Error> {
        self.exec_with("ssh", command).await
    }

    async fn exec_within(&self, command: &str, limit: Duration) -> Result<Output, Error> {
        self.within("ssh", command, limit).await
    }
}

impl Ssh {
    /// [`Exec::exec_within`] with the binary named, as [`Self::exec_with`] has.
    /// The local `ssh` stays past the limit, because it ends when the far
    /// command ends (I-27). Until then the command is not sent again (Y-832).
    async fn within(&self, program: &str, command: &str, limit: Duration) -> Result<Output, Error> {
        let ended = self.admit(command, limit)?;
        let (ssh, program, command) = (self.clone(), program.to_owned(), command.to_owned());
        let answer = tokio::spawn(async move {
            let _ended = ended;
            ssh.exec_with(&program, &command).await
        });
        match tokio::time::timeout(limit, answer).await {
            Ok(Ok(answer)) => answer,
            Ok(Err(stopped)) => Err(Error::Transport {
                host: self.machine.host.clone(),
                diagnosis: format!("the wait for ssh stopped: {stopped}"),
            }),
            Err(_) => Err(Error::TimedOut {
                seconds: limit.as_secs(),
            }),
        }
    }

    /// Records one more run on this machine, or says why `command` must wait.
    fn admit(&self, command: &str, limit: Duration) -> Result<Ended, Error> {
        let mut runs = runs();
        let now = Instant::now();
        let late: Vec<_> = runs
            .iter()
            .filter(|run| run.machine == self.machine && run.late_at <= now)
            .collect();
        if late.iter().any(|run| run.command == command) {
            return Err(Error::NotSent {
                why: "its last run on this machine has not ended".to_owned(),
            });
        }
        if late.len() >= HELD {
            return Err(Error::NotSent {
                why: format!("{HELD} earlier commands on this machine have not ended"),
            });
        }
        let run = Arc::new(Run {
            machine: self.machine.clone(),
            command: command.to_owned(),
            late_at: now + limit,
        });
        runs.push(Arc::clone(&run));
        Ok(Ended(run))
    }

    /// [`Exec::exec`] with the binary named, so a test can stand a script in.
    async fn exec_with(&self, program: &str, command: &str) -> Result<Output, Error> {
        let m = &self.machine;

        m.prepare_sockets()?;

        let log = LogFile::new(&m.state_dir)?;
        let nonce = nonce()?;

        let mut cmd = tokio::process::Command::from(crate::scrubbed(program));
        cmd.arg("-E").arg(log.path());
        cmd.args(m.connection_args());
        // Not ERROR: ssh prints a server's banner only from INFO up, and
        // Tailscale SSH sends its policy refusal as one (Y-412).
        cmd.arg("-o").arg("LogLevel=INFO");
        // A ~/.ssh/config that forces a pty would corrupt stdout with CRLF and
        // merge stderr into it.
        cmd.arg("-o").arg("RequestTTY=no");
        cmd.args(m.destination_args());
        cmd.arg(payload(command, &nonce));

        // ADR-0008: no stdin is forwarded. The watchdog that needed a held-open
        // pipe is withdrawn, and a remote command reading stdin would hang.
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let mut child = cmd.spawn().map_err(Error::Spawn)?;
        let mut out = child.stdout.take();
        let mut err = child.stderr.take();

        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let (read_out, read_err) = tokio::join!(
            async {
                match &mut out {
                    Some(pipe) => pipe.read_to_end(&mut stdout).await.map(|_| ()),
                    None => Ok(()),
                }
            },
            async {
                let Some(pipe) = &mut err else {
                    return Ok(false);
                };
                let browser = read_stderr(pipe, &mut stderr, &nonce).await?;
                // A headless daemon cannot finish the browser step, and neither
                // ConnectTimeout nor ServerAlive ends a held auth stage quickly.
                if browser {
                    let _ = child.start_kill();
                }
                Ok(browser)
            }
        );
        let status = child.wait().await;

        let transport = |diagnosis: String| Error::Transport {
            host: m.host.clone(),
            diagnosis,
        };
        read_out.map_err(|e| transport(format!("reading stdout: {e}")))?;
        let browser =
            read_err.map_err(|e: std::io::Error| transport(format!("reading stderr: {e}")))?;
        status.map_err(|e| transport(format!("waiting for ssh: {e}")))?;
        if browser {
            return Err(transport(BROWSER_DIAGNOSIS.to_owned()));
        }

        let (banner, stderr) = split_start(&stderr, &nonce);
        match split_sentinel(stderr, &nonce) {
            Some((stderr, status)) => Ok(Output {
                status,
                stdout,
                stderr,
            }),
            None => Err(transport(diagnosis(banner, &log.read()))),
        }
    }
}

/// Wraps `command` so the remote side reports its own exit status. Encoded
/// rather than quoted: `ssh` hands whatever it is given to the remote *login
/// shell*, which may not even be POSIX.
///
/// The command runs in a *child* shell — `exit 3` in the wrapper's own shell
/// would terminate it before the sentinel is printed.
pub(crate) fn payload(command: &str, nonce: &str) -> String {
    use base64::Engine as _;
    let b64 = base64::engine::general_purpose::STANDARD;

    let script = format!(
        "printf '{nonce}\\n' >&2\n\
         CMD=$(echo {inner} | base64 -d)\n\
         /bin/sh -c \"$CMD\"\n\
         r=$?\n\
         printf '\\n{nonce}:%d' \"$r\" >&2\n",
        inner = b64.encode(command),
    );

    format!("echo {} | base64 -d | /bin/sh", b64.encode(script))
}

/// Still base64 (I-26, I-35), but not `payload`'s pipe into `/bin/sh`: that
/// gives the command the pipe as its stdin, and here stdin must be ssh's. The
/// expansion sits in single quotes, so a csh or fish login shell never parses it.
pub(crate) fn stdio_payload(command: &str) -> String {
    use base64::Engine as _;
    let encoded = base64::engine::general_purpose::STANDARD.encode(command);
    format!("exec /bin/sh -c 'exec /bin/sh -c \"$(echo {encoded} | base64 -d)\"'")
}

/// Splits what `ssh` printed before the command started off the command's own
/// stderr. With no start marker, all of it is `ssh`'s.
fn split_start<'a>(stderr: &'a [u8], nonce: &str) -> (&'a [u8], &'a [u8]) {
    let marker = format!("{nonce}\n");
    match stderr
        .windows(marker.len())
        .position(|w| w == marker.as_bytes())
    {
        Some(at) => (&stderr[..at], &stderr[at + marker.len()..]),
        None => (stderr, &[]),
    }
}

/// Reads stderr to its end, or answers `true` as soon as the text before the
/// start marker holds [`BROWSER_CHECK`]. A remote command's own stderr comes
/// after the marker, so it can never end the read.
async fn read_stderr<R: AsyncRead + Unpin>(
    pipe: &mut R,
    stderr: &mut Vec<u8>,
    nonce: &str,
) -> std::io::Result<bool> {
    let phrase = BROWSER_CHECK.as_bytes();
    let mut started = false;
    while pipe.read_buf(stderr).await? > 0 {
        if started {
            continue;
        }
        let (before, _) = split_start(stderr, nonce);
        started = before.len() < stderr.len();
        if before.windows(phrase.len()).any(|said| said == phrase) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// What the server said on stderr, then what `ssh` logged. Empty is a real
/// answer: a silently dropped multiplexed connection and a ServerAlive timeout
/// both produce no diagnostics at all.
fn diagnosis(banner: &[u8], log: &str) -> String {
    let banner = String::from_utf8_lossy(banner);
    let said: Vec<&str> = [banner.trim(), log.trim()]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect();
    if said.is_empty() {
        return "no diagnostics; the connection dropped silently".to_owned();
    }
    said.join("\n")
}

/// Splits the trailer off stderr. Returns the caller's stderr and the remote
/// status, or `None` when the sentinel is absent — which means transport
/// failure, not a failed command.
fn split_sentinel(stderr: &[u8], nonce: &str) -> Option<(Vec<u8>, i32)> {
    let marker = format!("\n{nonce}:");
    let at = stderr
        .windows(marker.len())
        .rposition(|w| w == marker.as_bytes())?;

    let value = std::str::from_utf8(&stderr[at + marker.len()..]).ok()?;
    let status = value.trim_end().parse().ok()?;
    Some((stderr[..at].to_vec(), status))
}

pub(crate) fn nonce() -> Result<String, Error> {
    let mut bytes = [0u8; 8];
    // getrandom only fails if the OS entropy source is unavailable, which on a
    // machine that just booted a daemon means something is deeply wrong.
    getrandom::fill(&mut bytes).map_err(|e| Error::Spawn(std::io::Error::other(e)))?;
    Ok(format!("Y{}", hex(&bytes)))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Holds `ssh`'s own diagnostics away from the command's stderr, and removes the
/// file afterwards. `-E` appends, so each exec needs its own.
#[derive(Debug)]
pub(crate) struct LogFile {
    path: PathBuf,
}

impl LogFile {
    pub(crate) fn new(state_dir: &Path) -> Result<Self, Error> {
        let logs = state_dir.join("log");
        std::fs::create_dir_all(&logs).map_err(|source| Error::StateDir {
            path: logs.clone(),
            source,
        })?;
        let mut bytes = [0u8; 8];
        getrandom::fill(&mut bytes).map_err(|source| Error::StateDir {
            path: logs.clone(),
            source: std::io::Error::other(source),
        })?;
        Ok(Self {
            path: logs.join(format!("ssh-{}.log", hex(&bytes))),
        })
    }

    fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn read(&self) -> String {
        std::fs::read_to_string(&self.path).unwrap_or_default()
    }
}

impl Drop for LogFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn sentinel_is_split_off_stderr() {
        let stderr = b"warning: something\nYdeadbeef:7";
        let (rest, status) = split_sentinel(stderr, "Ydeadbeef").expect("sentinel is present");
        assert_eq!(rest, b"warning: something");
        assert_eq!(status, 7);
    }

    #[test]
    fn a_missing_sentinel_is_not_a_status() {
        assert!(split_sentinel(b"connection died", "Ydeadbeef").is_none());
    }

    /// Remote output that looks like a sentinel must not be believed, which is
    /// why the nonce is random per exec rather than a fixed string.
    #[test]
    fn a_forged_sentinel_with_the_wrong_nonce_is_ignored() {
        assert!(split_sentinel(b"\nYcafecafe:0", "Ydeadbeef").is_none());
    }

    /// The real trailer is the last one, so a command echoing the nonce cannot
    /// shadow it.
    #[test]
    fn the_last_sentinel_wins() {
        let stderr = b"\nYdeadbeef:1\nYdeadbeef:0";
        let (_, status) = split_sentinel(stderr, "Ydeadbeef").expect("sentinel is present");
        assert_eq!(status, 0);
    }

    /// A banner is `ssh`'s, not the command's, so it stays out of `Output`.
    #[test]
    fn what_ssh_printed_before_the_start_marker_is_not_the_commands() {
        let stderr = b"Authorised use only.\nYdeadbeef\nwarning\nYdeadbeef:0";
        let (banner, rest) = split_start(stderr, "Ydeadbeef");
        assert_eq!(banner, b"Authorised use only.\n");
        let (rest, status) = split_sentinel(rest, "Ydeadbeef").expect("sentinel is present");
        assert_eq!((rest.as_slice(), status), (b"warning".as_slice(), 0));
    }

    /// Y-412: Tailscale SSH refuses an account with a banner and then closes,
    /// so the banner is the only place the reason is.
    #[test]
    fn a_refusal_the_server_sent_as_a_banner_reaches_the_diagnosis() {
        let stderr = b"tailscale: tailnet policy does not permit you to SSH as user \"yantra\"\n";
        let (banner, rest) = split_start(stderr, "Ydeadbeef");
        assert!(rest.is_empty());
        assert_eq!(
            diagnosis(banner, "Connection closed by 100.108.185.80 port 22\n"),
            "tailscale: tailnet policy does not permit you to SSH as user \"yantra\"\n\
             Connection closed by 100.108.185.80 port 22"
        );
        assert_eq!(
            diagnosis(b"", " \n"),
            "no diagnostics; the connection dropped silently"
        );
    }

    /// Tailscale's two lines, as forum.tailscale.com/t/4539 and flaviocopes.com
    /// quote them (both read 2026-11-04).
    const CHECK_MODE: &[u8] = b"# Tailscale SSH requires an additional check.\n\
        # To authenticate, visit: https://login.tailscale.com/a/abc\n";

    /// Y-585: read in two pieces, with `ssh` still running, because that is
    /// how a server holding the auth stage looks from here.
    #[tokio::test]
    async fn a_browser_check_before_the_start_marker_ends_the_read_without_eof() {
        let (mut ours, mut theirs) = tokio::io::duplex(256);
        let (first, second) = CHECK_MODE.split_at(20);
        tokio::io::AsyncWriteExt::write_all(&mut theirs, first)
            .await
            .expect("the first piece");

        let mut stderr = Vec::new();
        let read = read_stderr(&mut ours, &mut stderr, "Ydeadbeef");
        let write = async {
            tokio::task::yield_now().await;
            tokio::io::AsyncWriteExt::write_all(&mut theirs, second)
                .await
                .expect("the second piece");
        };
        let (read, ()) = tokio::join!(read, write);

        assert!(read.expect("the read ends"));
        drop(theirs);
    }

    /// A command's own stderr can never stop it, whatever it says.
    #[tokio::test]
    async fn a_command_that_prints_the_phrase_is_read_to_its_end() {
        let mut said = b"Ydeadbeef\n".to_vec();
        said.extend_from_slice(CHECK_MODE);
        said.extend_from_slice(b"\nYdeadbeef:0");

        let mut stderr = Vec::new();
        let asked = read_stderr(&mut said.as_slice(), &mut stderr, "Ydeadbeef")
            .await
            .expect("the read ends");

        assert!(!asked);
        assert_eq!(stderr, said);
    }

    /// A banner that says something else is only a banner.
    #[tokio::test]
    async fn another_banner_is_read_to_its_end() {
        let said = b"Authorised use only.\nYdeadbeef\n\nYdeadbeef:0".to_vec();
        let mut stderr = Vec::new();
        let asked = read_stderr(&mut said.as_slice(), &mut stderr, "Ydeadbeef")
            .await
            .expect("the read ends");
        assert!(!asked);
    }

    /// `join.sh` and the join fixture read the phrase, and the sign-in link is
    /// dead once `ssh` stops, so it stays off every page.
    #[test]
    fn the_browser_diagnosis_keeps_the_phrase_and_holds_no_link() {
        assert!(BROWSER_DIAGNOSIS.contains(BROWSER_CHECK));
        assert!(!BROWSER_DIAGNOSIS.contains("http"), "{BROWSER_DIAGNOSIS}");
    }

    /// Y-621: `exec` itself, with an `ssh` that prints Tailscale's real two
    /// lines and then holds, as a server holding the auth stage does.
    #[tokio::test]
    async fn the_real_check_text_ends_as_the_diagnosis_with_no_link() {
        let dir = std::env::temp_dir().join(format!("yantra-check-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a dir");
        let fake = dir.join("ssh");
        let banner = String::from_utf8(CHECK_MODE.to_vec()).expect("utf-8");
        std::fs::write(
            &fake,
            format!("#!/bin/sh\nprintf '{banner}' >&2\nexec sleep 30\n"),
        )
        .expect("the fake");
        std::fs::set_permissions(&fake, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .expect("executable");
        let ssh = Ssh::new(test_machine("fixture", None, dir.join("state"))).expect("short");

        let started = std::time::Instant::now();
        let err = ssh
            .exec_with(fake.to_str().expect("utf-8"), "true")
            .await
            .expect_err("a held login is not a command result");
        let _ = std::fs::remove_dir_all(&dir);

        assert!(started.elapsed() < std::time::Duration::from_secs(10));
        assert!(
            matches!(&err, Error::Transport { diagnosis, .. } if diagnosis == BROWSER_DIAGNOSIS),
            "{err:?}"
        );
        assert!(!err.to_string().contains("https://"), "{err}");
    }

    /// An `ssh` that notes each run and stays while the `hold` file is there,
    /// as the local `ssh` of a far command that hangs does.
    struct Holding {
        dir: PathBuf,
        ssh: Ssh,
    }

    impl Holding {
        fn new(label: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("yantra-held-{label}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("a dir");
            std::fs::write(dir.join("hold"), "").expect("the hold file");
            let at = dir.display();
            std::fs::write(
                dir.join("ssh"),
                format!(
                    "#!/bin/sh\necho run >>'{at}/runs'\n\
                     while [ -e '{at}/hold' ]; do sleep 0.1; done\n"
                ),
            )
            .expect("the fake");
            std::fs::set_permissions(
                dir.join("ssh"),
                std::os::unix::fs::PermissionsExt::from_mode(0o755),
            )
            .expect("executable");
            let ssh = Ssh::new(test_machine("held", None, dir.join("state"))).expect("short");
            Self { dir, ssh }
        }

        async fn ask(&self, ssh: &Ssh, command: &str, limit: Duration) -> Error {
            let fake = self.dir.join("ssh");
            ssh.within(fake.to_str().expect("utf-8"), command, limit)
                .await
                .expect_err("the fake never prints a status")
        }

        /// Waits for the fake's `count`th run, then says how many it made.
        async fn sent(&self, count: usize) -> usize {
            let made = || {
                std::fs::read_to_string(self.dir.join("runs"))
                    .unwrap_or_default()
                    .lines()
                    .count()
            };
            for _ in 0..100 {
                if made() >= count {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            made()
        }
    }

    impl Drop for Holding {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    const SOON: Duration = Duration::from_millis(200);

    /// Y-832: a command that hangs is one process on its machine, and not one
    /// more for each sweep that asks it.
    #[tokio::test]
    async fn a_command_past_its_limit_is_not_sent_again_until_it_ends() {
        let held = Holding::new("again");

        let first = held.ask(&held.ssh, "pactl", SOON).await;
        assert!(matches!(first, Error::TimedOut { .. }), "{first:?}");
        let again = held.ask(&held.ssh, "pactl", SOON).await;
        assert!(matches!(again, Error::NotSent { .. }), "{again:?}");
        let other = held.ask(&held.ssh, "gh", SOON).await;
        assert!(matches!(other, Error::TimedOut { .. }), "{other:?}");
        assert_eq!(held.sent(2).await, 2);

        std::fs::remove_file(held.dir.join("hold")).expect("the hold file goes");
        let machine = &held.ssh.machine;
        for _ in 0..100 {
            if runs().iter().all(|run| run.machine != *machine) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let after = held.ask(&held.ssh, "pactl", SOON * 100).await;
        assert!(matches!(after, Error::Transport { .. }), "{after:?}");
        assert_eq!(held.sent(3).await, 3);
    }

    /// Y-832: each late command holds a session, so `HELD` of them end the
    /// asking for that machine and for no other.
    #[tokio::test]
    async fn a_machine_with_its_share_of_late_commands_is_sent_no_more() {
        let held = Holding::new("share");

        for n in 0..HELD {
            let late = held.ask(&held.ssh, &format!("probe-{n}"), SOON).await;
            assert!(matches!(late, Error::TimedOut { .. }), "{late:?}");
        }
        let more = held.ask(&held.ssh, "one-more", SOON).await;
        assert!(
            matches!(&more, Error::NotSent { why } if why.contains("earlier commands")),
            "{more:?}"
        );
        assert_eq!(held.sent(HELD).await, HELD);

        let state = held.dir.join("other-state");
        let other = Ssh::new(test_machine("other", None, state)).expect("short");
        let asked = held.ask(&other, "one-more", SOON).await;
        assert!(matches!(asked, Error::TimedOut { .. }), "{asked:?}");
        assert_eq!(held.sent(HELD + 1).await, HELD + 1);
    }

    fn test_machine(host: &str, port: Option<u16>, state_dir: PathBuf) -> Machine {
        Machine {
            host: host.to_owned(),
            user: None,
            port,
            identity: None,
            state_dir,
        }
    }

    const KEY_A: &str =
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIK3nWKie+BAYQ/y9zgv6dgW8g5EE71n5muPqQ3gjdbrp";

    fn forget_scratch(label: &str, lines: Option<&str>) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("yantra-forget-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a dir");
        if let Some(lines) = lines {
            std::fs::write(dir.join("known_hosts"), lines).expect("known_hosts");
        }
        dir
    }

    /// Y-621: the one line for this host goes, and every other host stays.
    #[tokio::test]
    async fn forgetting_removes_only_this_hosts_line() {
        let lines = format!("forget-me.invalid {KEY_A}\nkeep-me.invalid {KEY_A}\n");
        let dir = forget_scratch("one", Some(&lines));

        let machine = test_machine("forget-me.invalid", None, dir.clone());
        let removed = machine.forget_host_key().await.expect("it ran");
        let left = std::fs::read_to_string(dir.join("known_hosts")).expect("still there");
        let again = machine.forget_host_key().await.expect("it ran");
        let _ = std::fs::remove_dir_all(&dir);

        assert!(removed);
        assert_eq!(left, format!("keep-me.invalid {KEY_A}\n"));
        assert!(!again, "a second forget finds nothing");
    }

    /// A port other than 22 is recorded as `[host]:port`, which `ssh -G` names.
    #[tokio::test]
    async fn forgetting_finds_a_host_on_another_port() {
        let lines = format!("[forget-me.invalid]:2222 {KEY_A}\nforget-me.invalid {KEY_A}\n");
        let dir = forget_scratch("port", Some(&lines));

        let machine = test_machine("forget-me.invalid", Some(2222), dir.clone());
        let removed = machine.forget_host_key().await.expect("it ran");
        let left = std::fs::read_to_string(dir.join("known_hosts")).expect("still there");
        let _ = std::fs::remove_dir_all(&dir);

        assert!(removed);
        assert_eq!(left, format!("forget-me.invalid {KEY_A}\n"));
    }

    /// No known-hosts yet is nothing to forget, not an error.
    #[tokio::test]
    async fn forgetting_with_no_file_is_nothing_to_forget() {
        let dir = forget_scratch("missing", None);
        let removed = test_machine("forget-me.invalid", None, dir.clone())
            .forget_host_key()
            .await
            .expect("not an error");
        let created = dir.join("known_hosts").exists();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(!removed);
        assert!(!created);
    }

    #[test]
    fn an_overlong_control_path_is_refused_before_use() {
        let machine = Machine {
            host: "example".to_owned(),
            user: None,
            port: None,
            identity: None,
            state_dir: PathBuf::from("/".to_owned() + &"x".repeat(100)),
        };
        assert!(matches!(
            Ssh::new(machine),
            Err(Error::ControlPathTooLong { .. })
        ));
    }

    /// The two halves of the pty argv that a reader has to take on trust
    /// otherwise: it is the same multiplexed connection, and it is the one
    /// caller that must not be refused a terminal.
    #[test]
    fn the_pty_argv_shares_the_socket_and_never_refuses_a_terminal() {
        let state_dir = std::env::temp_dir().join("yantra-tty-argv");
        let ssh = Ssh::new(Machine {
            host: "example".to_owned(),
            user: None,
            port: None,
            identity: None,
            state_dir: state_dir.clone(),
        })
        .expect("the path is short enough");

        let argv = ssh.tty_argv("tmux attach -t '=demo'").expect("an argv");
        let _ = std::fs::remove_dir_all(&state_dir);

        assert!(
            argv.iter()
                .any(|arg| arg.starts_with("ControlPath=") && arg.contains("cm")),
            "the pty rides the same socket as every other ssh: {argv:?}"
        );
        assert!(
            !argv.iter().any(|arg| arg == "RequestTTY=no"),
            "`exec`'s refusal of a terminal must not follow it here: {argv:?}"
        );
        assert!(argv.contains(&"-tt".to_owned()));
        assert_eq!(
            argv.last().map(String::as_str),
            Some("tmux attach -t '=demo'")
        );
    }

    /// ADR-0046 §2: the owner terminal is the account's login shell, so the
    /// argv ends at the destination and names no command.
    #[test]
    fn the_login_argv_ends_at_the_user_and_host() {
        let state_dir = std::env::temp_dir().join("yantra-login-argv");
        let ssh = Ssh::new(Machine {
            host: "pi".to_owned(),
            user: Some("owner".to_owned()),
            port: None,
            identity: None,
            state_dir: state_dir.clone(),
        })
        .expect("the path is short enough");

        let argv = ssh.login_argv().expect("an argv");
        let _ = std::fs::remove_dir_all(&state_dir);

        assert!(argv.contains(&"-tt".to_owned()), "{argv:?}");
        assert!(
            argv.iter().any(|arg| arg.starts_with("ControlPath=")),
            "{argv:?}"
        );
        assert_eq!(&argv[argv.len() - 2..], ["--", "owner@pi"], "{argv:?}");
    }

    /// I-63: the destination is never the first thing `ssh` could read as an
    /// option, whatever the name is.
    #[test]
    fn the_destination_follows_a_double_dash() {
        let state_dir = std::env::temp_dir().join("yantra-dash-argv");
        let ssh = Ssh::new(Machine {
            host: "-V".to_owned(),
            user: None,
            port: None,
            identity: None,
            state_dir: state_dir.clone(),
        })
        .expect("the path is short enough");

        let argv = ssh.tty_argv("true").expect("an argv");
        let _ = std::fs::remove_dir_all(&state_dir);

        let at = argv
            .iter()
            .position(|arg| arg == "-V")
            .expect("the name is in the argv");
        assert_eq!(
            argv[at - 1],
            "--",
            "nothing but `--` may precede the name: {argv:?}"
        );
        assert_eq!(
            argv[at + 1],
            "true",
            "the command follows the name directly: {argv:?}"
        );
    }

    /// The stdio shape: the same socket, no terminal, `ssh`'s own words in a
    /// file, `--` before the name (I-63), and no command text on the wire.
    #[test]
    fn the_stdio_argv_encodes_the_command_after_a_double_dash() {
        let ssh = Ssh::new(Machine {
            host: "-oProxyCommand=evil".to_owned(),
            user: None,
            port: None,
            identity: None,
            state_dir: PathBuf::from("/tmp/yantra-stdio-argv"),
        })
        .expect("the path is short enough");

        let argv = ssh.stdio_argv("opencode acp $(id -un)", Path::new("/tmp/ssh.log"));

        assert_eq!(&argv[..2], ["-E", "/tmp/ssh.log"]);
        assert!(argv.iter().any(|arg| arg.starts_with("ControlPath=")));
        assert!(argv.contains(&"RequestTTY=no".to_owned()), "{argv:?}");
        assert!(argv.contains(&"LogLevel=INFO".to_owned()), "{argv:?}");
        let at = argv
            .iter()
            .position(|arg| arg == "-oProxyCommand=evil")
            .expect("the name is in the argv");
        assert_eq!(argv[at - 1], "--", "{argv:?}");
        assert_eq!(
            at + 2,
            argv.len(),
            "the command is the one word after the name"
        );

        let wire = &argv[at + 1];
        assert!(
            !wire.contains("opencode") && !wire.contains("id -un"),
            "{wire}"
        );
        assert!(!wire.contains("| /bin/sh"), "stdin must stay ssh's: {wire}");
        // The login shell may be csh or fish: it reads one word and one
        // single-quoted string, and no `$`, `"` or `(` outside it.
        let quoted = wire
            .strip_prefix("exec /bin/sh -c '")
            .and_then(|rest| rest.strip_suffix('\''))
            .expect("one single-quoted string after `exec /bin/sh -c`");
        assert!(!quoted.contains('\''), "{wire}");
        assert!(quoted.starts_with("exec /bin/sh -c \"$(echo "), "{wire}");
    }

    /// The wire under a real `/bin/sh`: the command still reads ssh's stdin.
    #[test]
    fn the_stdio_payload_hands_its_stdin_to_the_command() {
        use std::io::Write as _;
        let mut shell = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(stdio_payload("cat"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("/bin/sh starts");
        shell
            .stdin
            .take()
            .expect("a stdin")
            .write_all(b"hello\n")
            .expect("the pipe writes");
        let out = shell.wait_with_output().expect("the shell ends");
        assert!(out.status.success(), "{out:?}");
        assert_eq!(out.stdout, b"hello\n");
    }

    fn pgid(pid: u32) -> String {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).expect("a stat");
        let after = &stat[stat.rfind(')').expect("the name ends") + 2..];
        after.split(' ').nth(2).expect("the group").to_owned()
    }

    /// Only `yantra mic` takes `ssh` out of the terminal's process group: an
    /// ACP agent or a chat turn stays in the caller's.
    #[tokio::test]
    async fn only_the_detached_shape_has_its_own_process_group() {
        let dir = std::env::temp_dir().join(format!("yantra-pgid-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a dir");
        let fake = dir.join("ssh");
        std::fs::write(&fake, "#!/bin/sh\nexec sleep 30\n").expect("the fake");
        std::fs::set_permissions(&fake, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .expect("executable");
        let ssh = Ssh::new(Machine {
            host: "fixture".to_owned(),
            user: None,
            port: None,
            identity: None,
            state_dir: dir.join("state"),
        })
        .expect("the path is short enough");
        let program = fake.to_str().expect("utf-8");

        let ours = pgid(std::process::id());
        let shared = ssh.piped(program, "true", false).expect("it starts");
        let shared_pid = shared.child.id().expect("running");
        let detached = ssh.piped(program, "true", true).expect("it starts");
        let detached_pid = detached.child.id().expect("running");

        assert_eq!(pgid(shared_pid), ours);
        assert_eq!(pgid(detached_pid), detached_pid.to_string());
        drop((shared, detached));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_command_is_never_interpolated_unquoted() {
        let hostile = "echo $(id -un) `whoami` \"quoted\"";
        let wire = payload(hostile, "Ynonce");
        assert!(
            !wire.contains("id -un"),
            "the command must reach the wire encoded, not inline: {wire}"
        );
    }
}
