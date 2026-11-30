//! `doctor` against a real sshd and a real tmux (§B3), and against a port
//! nothing is listening on — which is where the honesty rule is actually tested.
//!
//! **The stubs here are `claude` and `gh`, and that is the same deliberate limit
//! `tests/agent.rs` names**: the four seams §B2 requires against the real thing
//! are ssh, tmux, telemetry and hardware, and an agent or provider CLI is none
//! of them. Both stubs emit shapes copied from the real binaries.
//!
//! What no container can cover is the macOS half of `login-session` — a tmux
//! server started from a GUI login (ADR-0018 §1, I-44). `manual_macbook.rs`
//! holds that, and green here does not mean it (I-32).

// `expect` in a test is a deliberate abort with a message.
#![allow(clippy::expect_used)]

mod common;

use std::time::{Duration, Instant};

use anyhow::Result;
use common::{SshFixture, USER};
use yantra_core::doctor::{self, Check, State};
use yantra_core::ssh::{Exec as _, Machine, Ssh};

/// Alpine's ncurses knows this one and has never heard of the other, so both
/// halves of the terminfo check have a real answer here (Y-058).
const KNOWN_REMOTELY: &str = "alacritty";
const UNKNOWN_REMOTELY: &str = "xterm-ghostty";

/// Where Claude Code's own installer puts the binary — not on the
/// non-interactive `PATH`, which is why the candidate list exists (I-34).
const BIN_DIR: &str = "/home/yantra/.local/bin";

struct Lab {
    fixture: SshFixture,
    ssh: Ssh,
    dir: std::path::PathBuf,
}

impl Lab {
    fn start(label: &str) -> Result<Option<Self>> {
        let Some(fixture) = SshFixture::start()? else {
            return Ok(None);
        };
        let dir = std::path::PathBuf::from("/tmp").join(format!("yd-{label}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir)?;
        let ssh = Ssh::new(Machine {
            host: fixture.host().to_owned(),
            user: Some(USER.to_owned()),
            port: Some(fixture.port()),
            identity: Some(fixture.key_path()),
            state_dir: dir.clone(),
        })?;
        Ok(Some(Self { fixture, ssh, dir }))
    }

    /// Installs a stub where an installer would put it, so finding it exercises
    /// the candidate list rather than the remote `PATH`.
    async fn install(&self, name: &str, script: &str) -> Result<()> {
        use base64::Engine as _;
        let b64 = base64::engine::general_purpose::STANDARD.encode(script);
        let out = self
            .ssh
            .exec(&format!(
                "mkdir -p {BIN_DIR} && printf %s '{b64}' | base64 -d > {BIN_DIR}/{name} \
                 && chmod 755 {BIN_DIR}/{name}"
            ))
            .await?;
        anyhow::ensure!(out.success(), "installing the {name} stub failed");
        Ok(())
    }

    /// `auth status` prints its JSON on stdout either way and exits 1 in the
    /// negative case — both measured on Claude Code 2.1.220.
    async fn install_claude(&self, logged_in: bool) -> Result<()> {
        let (flag, method, code) = if logged_in {
            ("true", "claude.ai", 0)
        } else {
            ("false", "none", 1)
        };
        self.install(
            "claude",
            &format!(
                "#!/bin/sh\n\
                 if [ \"$1\" = auth ]; then\n\
                 \x20 printf '%s\\n' '{{\"loggedIn\":{flag},\"authMethod\":\"{method}\"}}'\n\
                 \x20 exit {code}\n\
                 fi\n\
                 exit 0\n"
            ),
        )
        .await
    }

    /// `gh`/`glab auth status` answer on stderr and carry the account name, so
    /// the stub does too — what must not come back is exactly what a real one
    /// would print.
    async fn install_provider(&self, name: &str, authenticated: bool) -> Result<()> {
        let code = i32::from(!authenticated);
        self.install(
            name,
            &format!(
                "#!/bin/sh\n\
                 if [ \"$1\" = auth ]; then\n\
                 \x20 echo 'Logged in to github.com account someone (token gho_secret)' >&2\n\
                 \x20 exit {code}\n\
                 fi\n\
                 echo '{name} version 0.0.0'\n"
            ),
        )
        .await
    }
}

impl Drop for Lab {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// The fourteen checks D2 §3.1 lists, in the order `doctor` reports them. Asserted
/// on every path below, because the list *and its order* are the contract an
/// installer and an agent read (D2.2).
const EXPECTED: [&str; 14] = [
    "reachable",
    "sshd",
    "tmux",
    "git",
    "agent-cli",
    "terminfo",
    "provider-cli",
    "provider-auth",
    "login-session",
    "mic",
    "folder-access",
    "hooks",
    "no-sudo",
    "heartbeat",
];

fn look<'a>(checks: &'a [Check], name: &str) -> &'a Check {
    assert_eq!(
        checks.iter().map(|c| c.check).collect::<Vec<_>>(),
        EXPECTED,
        "every machine reports the whole list, whatever it could answer"
    );
    checks
        .iter()
        .find(|check| check.check == name)
        .expect("the list above contains it")
}

fn assert_state(checks: &[Check], name: &str, wanted: State) {
    let check = look(checks, name);
    assert_eq!(check.state, wanted, "{name}: {}", check.detail);
}

/// A port nothing is listening on, closed again before the test uses it.
/// Y-585: a failed login has to end fast, so the tests that fail one time it.
async fn timed_of(ssh: &Ssh) -> (Vec<Check>, Duration) {
    let started = Instant::now();
    let checks = doctor::of(ssh, KNOWN_REMOTELY).await;
    (checks, started.elapsed())
}

/// Y-585: a refused login ends inside `FAILED_TARGET` and says how long it took.
fn assert_ended_fast(checks: &[Check], took: Duration) {
    eprintln!("Y-585 failed login ended in {took:?}");
    assert!(took < FAILED_TARGET, "the check took {took:?}");
    let reachable = look(checks, "reachable");
    assert!(reachable.took_ms.is_some(), "{reachable:?}");
}

fn closed_port() -> Result<u16> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    Ok(listener.local_addr()?.port())
}

/// **R-23, and the whole reason this module reports three states.** A machine
/// that refuses the connection has said something about its sshd and nothing at
/// all about what is installed on it — so every check behind ssh must come back
/// `unknown`, and an `absent` anywhere in that list would send a reader to
/// install software on a box that already has it.
///
/// Needs no container: a refused TCP connection is a real `ssh` failure, and
/// this is the one path that must be exercised on a machine without podman too.
#[tokio::test]
async fn a_machine_that_refuses_the_connection_is_never_reported_as_missing_anything() -> Result<()>
{
    let dir = std::path::PathBuf::from("/tmp").join("yd-refused");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir)?;
    let ssh = Ssh::new(Machine {
        host: "127.0.0.1".to_owned(),
        user: Some(USER.to_owned()),
        port: Some(closed_port()?),
        identity: None,
        state_dir: dir.clone(),
    })?;

    let (checks, took) = timed_of(&ssh).await;
    let _ = std::fs::remove_dir_all(&dir);

    assert_ended_fast(&checks, took);
    let reachable = look(&checks, "reachable");
    assert_eq!(reachable.state, State::Absent, "{}", reachable.detail);
    assert!(
        reachable.detail.contains("refused"),
        "the reason has to be in the report, or nobody can act on it: {}",
        reachable.detail
    );
    // The far side answered, and what it answered is that nothing holds the ssh
    // port — D2 §3.1's *distinguishing refusal from timeout*.
    assert_state(&checks, "sshd", State::Absent);

    for check in checks.iter().skip(2) {
        assert_eq!(
            check.state,
            State::Unknown,
            "{} must be unknown behind an ssh that never connected: {}",
            check.check,
            check.detail
        );
    }
    Ok(())
}

/// A machine that answers everything honestly says *no* to: the container has
/// tmux, git and ncurses and nothing else, so three checks have a real absence
/// to report and two have something better to say than absence.
#[tokio::test]
async fn a_bare_machine_tells_missing_apart_from_unaskable() -> Result<()> {
    let Some(lab) = Lab::start("bare")? else {
        return Ok(());
    };
    let checks = doctor::of(&lab.ssh, UNKNOWN_REMOTELY).await;

    assert_state(&checks, "reachable", State::Present);
    assert_state(&checks, "sshd", State::Present);
    assert_state(&checks, "tmux", State::Present);
    assert_state(&checks, "agent-cli", State::Absent);
    assert_state(&checks, "terminfo", State::Absent);
    assert_state(&checks, "provider-cli", State::Absent);

    // Not absent: with no `gh` or `glab` there, nothing was asked about a
    // credential — which is a different thing from asking and finding none.
    assert_state(&checks, "provider-auth", State::Unknown);
    // The same rule one row down: the gate runs `claude`, and there is none.
    assert_state(&checks, "login-session", State::Unknown);
    assert_state(&checks, "heartbeat", State::Unknown);
    // Y-591: only macOS blocks folders over ssh.
    assert_state(&checks, "folder-access", State::Present);
    // Y-640: no settings.json and no plugin, so no hook names a program.
    assert_state(&checks, "hooks", State::Present);
    // Y-628: `yantra` has sudo installed and no sudoers line.
    assert_state(&checks, "no-sudo", State::Present);
    // ADR-0031 §9: optional, and the detail says so.
    assert_state(&checks, "mic", State::Absent);
    assert!(
        look(&checks, "mic").detail.contains("not installed"),
        "{}",
        look(&checks, "mic").detail
    );

    assert!(
        look(&checks, "terminfo").detail.contains(UNKNOWN_REMOTELY),
        "a downgrade has to name the terminal it lost"
    );
    Ok(())
}

/// Y-740, the hub's case against a real shell: a link to a real file in a home
/// this account cannot enter is a claude that is there, and a link to nothing is not.
#[tokio::test]
async fn a_claude_this_account_cannot_reach_is_installed_not_missing() -> Result<()> {
    async fn link(ssh: &Ssh, target: &str) -> Result<()> {
        let out = ssh
            .exec(&format!(
                "mkdir -p {BIN_DIR} && ln -sfn {target} {BIN_DIR}/claude"
            ))
            .await?;
        anyhow::ensure!(out.success(), "linking to {target} failed");
        Ok(())
    }

    let Some(lab) = Lab::start("closed-link")? else {
        return Ok(());
    };

    link(&lab.ssh, "/home/yantra/gone/claude").await?;
    let checks = doctor::of(&lab.ssh, KNOWN_REMOTELY).await;
    assert_state(&checks, "agent-cli", State::Absent);
    let detail = &look(&checks, "agent-cli").detail;
    assert!(detail.starts_with("claude is not on PATH"), "{detail}");

    lab.fixture.arrange_as_root(
        "mkdir -p /srv/other && printf '#!/bin/sh\\n' > /srv/other/claude \
         && chmod 755 /srv/other/claude && chmod 700 /srv/other",
    )?;
    link(&lab.ssh, "/srv/other/claude").await?;
    let checks = doctor::of(&lab.ssh, KNOWN_REMOTELY).await;
    assert_state(&checks, "agent-cli", State::Absent);
    let detail = &look(&checks, "agent-cli").detail;
    assert!(
        detail.contains("/.local/bin/claude, but this account cannot run it"),
        "{detail}"
    );
    assert!(!detail.contains("not on PATH"), "{detail}");
    // The gate runs `claude`, and this account cannot.
    assert_state(&checks, "login-session", State::Unknown);
    Ok(())
}

/// Y-640, against a real shell: a hook whose program is not on the `PATH` is
/// named, and one whose program is there is not.
#[tokio::test]
async fn a_hook_whose_program_is_missing_is_named() -> Result<()> {
    let Some(lab) = Lab::start("hooks")? else {
        return Ok(());
    };
    let settings = r#"{"hooks": {"Stop": [{"hooks": [
        {"type": "command", "command": "sh", "args": ["-c", "true"]},
        {"type": "command", "command": "TERM=dumb yantra-no-such-program --flag"}
    ]}]}}"#;
    let out = lab
        .ssh
        .exec(&format!(
            "mkdir -p ~/.claude && printf %s '{settings}' > ~/.claude/settings.json"
        ))
        .await?;
    anyhow::ensure!(out.success(), "writing settings.json failed");

    let checks = doctor::of(&lab.ssh, KNOWN_REMOTELY).await;
    assert_state(&checks, "hooks", State::Absent);
    let detail = &look(&checks, "hooks").detail;
    assert!(
        detail.contains("`yantra-no-such-program` (Stop in settings.json)"),
        "{detail}"
    );
    assert!(!detail.contains("`sh`"), "{detail}");
    Ok(())
}

/// Y-628 against a real sudo: an account in no sudo group and with no sudoers
/// line is *present*, and a `NOPASSWD` rule makes it *absent* (ADR-0046 3.1).
#[tokio::test]
async fn a_nopasswd_rule_is_an_account_that_can_use_sudo() -> Result<()> {
    let Some(lab) = Lab::start("sudo-rule")? else {
        return Ok(());
    };
    let checks = doctor::of(&lab.ssh, KNOWN_REMOTELY).await;
    assert_state(&checks, "no-sudo", State::Present);
    assert_eq!(
        look(&checks, "no-sudo").detail,
        "not root, in no sudo, wheel or admin group, and sudo -n did not run"
    );

    lab.fixture.arrange_as_root(
        "printf 'yantra ALL=(ALL) NOPASSWD: ALL\\n' > /etc/sudoers.d/yantra \
         && chmod 440 /etc/sudoers.d/yantra",
    )?;
    let checks = doctor::of(&lab.ssh, KNOWN_REMOTELY).await;
    assert_state(&checks, "no-sudo", State::Absent);
    assert_eq!(
        look(&checks, "no-sudo").detail,
        "sudo -n runs without a password"
    );
    Ok(())
}

/// Y-628: a sudo group is *absent* and named. The group is added before the
/// first login, because an ssh master keeps the groups it logged in with.
#[tokio::test]
async fn an_account_in_wheel_is_named_as_one_that_can_use_sudo() -> Result<()> {
    let Some(lab) = Lab::start("sudo-group")? else {
        return Ok(());
    };
    lab.fixture.arrange_as_root("addgroup yantra wheel")?;
    let checks = doctor::of(&lab.ssh, KNOWN_REMOTELY).await;
    assert_state(&checks, "no-sudo", State::Absent);
    assert_eq!(
        look(&checks, "no-sudo").detail,
        "the account is in the wheel group"
    );
    Ok(())
}

/// The equipped machine, and the one assertion that matters beyond the states:
/// **the heartbeat is the only check a CLI cannot answer**, because the beats
/// live in the running daemon's memory and nothing persists them.
#[tokio::test]
async fn a_machine_with_everything_reports_present_except_the_beat() -> Result<()> {
    let Some(lab) = Lab::start("equipped")? else {
        return Ok(());
    };
    lab.install_claude(true).await?;
    lab.install_provider("gh", true).await?;

    let checks = doctor::of(&lab.ssh, KNOWN_REMOTELY).await;
    for check in &checks {
        // The mic is optional and this image has no PipeWire; tests/mic.rs in
        // yantrad proves the present case on a systemd machine.
        let wanted = match check.check {
            "heartbeat" => State::Unknown,
            "mic" => State::Absent,
            _ => State::Present,
        };
        assert_eq!(check.state, wanted, "{}: {}", check.check, check.detail);
    }

    // §B4: the far side keeps what `auth status` printed. A real `gh` names the
    // account and a redacted token there, and this report is published.
    let auth = look(&checks, "provider-auth");
    assert!(
        !auth.detail.contains("someone") && !auth.detail.contains("gho_"),
        "no credential and no account name may reach a report: {}",
        auth.detail
    );
    Ok(())
}

/// The other side of both credential checks: a CLI that is there and finds
/// nothing is **absent**, and nothing in that resembles a machine that could not
/// be asked.
#[tokio::test]
async fn a_tool_that_finds_no_credential_is_absent_rather_than_unknown() -> Result<()> {
    let Some(lab) = Lab::start("uncredentialled")? else {
        return Ok(());
    };
    lab.install_claude(false).await?;
    lab.install_provider("glab", false).await?;

    let checks = doctor::of(&lab.ssh, KNOWN_REMOTELY).await;
    assert_state(&checks, "provider-cli", State::Present);
    assert_state(&checks, "provider-auth", State::Absent);
    assert_state(&checks, "agent-cli", State::Present);
    assert_state(&checks, "login-session", State::Absent);

    assert!(
        look(&checks, "provider-cli").detail.contains("glab"),
        "the report says which one it found"
    );
    Ok(())
}

/// Y-412 against a real sshd. A machine no `Host` block names is reached as
/// this account's own name, which the far side does not have, and the server
/// says so in a banner — the shape Tailscale SSH refused the appliance with.
/// The Check keeps the server's words and sends the reader to the join command.
#[tokio::test]
async fn a_machine_that_never_joined_is_sent_to_the_join_command_with_the_servers_words()
-> Result<()> {
    const BANNER: &str = "yantra-fixture: this server does not let you in";
    let Some(fixture) = SshFixture::start()? else {
        return Ok(());
    };
    fixture.arrange_as_root(&format!(
        "printf '%s\\n' '{BANNER}' > /etc/yantra-banner \
         && echo 'Banner /etc/yantra-banner' >> /etc/ssh/sshd_config && kill -HUP 1"
    ))?;

    let config = std::path::PathBuf::from("/tmp").join("yd-unjoined-config");
    let _ = std::fs::remove_dir_all(&config);
    std::fs::create_dir_all(&config)?;
    std::fs::write(config.join("config"), "Host laptop\n    User biswa\n")?;
    let account = yantra_core::identity::unnamed_in(&config, fixture.host())
        .expect("no block names the fixture, so ssh falls back to this account");
    anyhow::ensure!(
        account != USER,
        "this test needs a local account the fixture does not have"
    );

    // With no block for the host, ssh would pick `account` itself.
    let machine = |label: &str, user: &str| -> Result<Ssh> {
        let dir = std::path::PathBuf::from("/tmp").join(format!("yd-{label}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir)?;
        Ok(Ssh::new(Machine {
            host: fixture.host().to_owned(),
            user: Some(user.to_owned()),
            port: Some(fixture.port()),
            identity: Some(fixture.key_path()),
            state_dir: dir,
        })?)
    };

    // sshd re-executes on SIGHUP, so ask until the banner is in the answer.
    let unjoined = machine("unjoined", &account)?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    let (mut checks, mut took) = timed_of(&unjoined).await;
    while !look(&checks, "reachable").detail.contains(BANNER) {
        anyhow::ensure!(
            std::time::Instant::now() < deadline,
            "the banner never reached the diagnosis: {}",
            look(&checks, "reachable").detail
        );
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        (checks, took) = timed_of(&unjoined).await;
    }
    assert_ended_fast(&checks, took);
    assert_state(&checks, "reachable", State::Absent);
    assert_state(&checks, "sshd", State::Present);

    doctor::name_the_account(&mut checks, fixture.host(), &config).await;
    let detail = &look(&checks, "reachable").detail;
    assert!(
        detail.contains(&format!("names no account for {}", fixture.host())),
        "{detail}"
    );
    assert!(detail.contains(&format!("`{account}`")), "{detail}");
    assert!(detail.contains("Add a device"), "{detail}");
    assert!(detail.contains(BANNER), "the server's words stay: {detail}");

    // The banner is ssh's, so a command that runs keeps a stderr of its own.
    let joined = machine("joined-banner", USER)?;
    let out = joined.exec("echo own >&2").await?;
    assert_eq!(String::from_utf8_lossy(&out.stderr), "own\n");

    let _ = std::fs::remove_dir_all(&config);
    Ok(())
}

/// What Tailscale's check mode prints, with a link that must not reach a report.
/// forum.tailscale.com/t/4539 and flaviocopes.com quote it (read 2026-11-04).
const CHECK_MODE: &str = "# Tailscale SSH requires an additional check.\n\
                          # To authenticate, visit: https://login.tailscale.com/a/fixture";

/// A healthy machine answers every step inside this (#520). yantra-box took 2.4 s
/// on 2026-11-02, and 1.4 s of it was a real `gh auth status`. This test prints
/// the fixture's times.
const HEALTHY_TARGET: Duration = Duration::from_secs(5);

/// A refused login, or a browser check that stops at the banner, ends in the
/// time a handshake takes.
const FAILED_TARGET: Duration = Duration::from_secs(5);

fn scratch_ssh(fixture: &SshFixture, label: &str, user: &str) -> Result<(Ssh, std::path::PathBuf)> {
    let dir = std::path::PathBuf::from("/tmp").join(format!("yd-{label}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir)?;
    let ssh = Ssh::new(Machine {
        host: fixture.host().to_owned(),
        user: Some(user.to_owned()),
        port: Some(fixture.port()),
        identity: Some(fixture.key_path()),
        state_dir: dir.clone(),
    })?;
    Ok((ssh, dir))
}

/// Holds the auth stage after the banner, as check mode does: the key is only
/// looked up by a command that sleeps, and `ConnectTimeout` has already stopped
/// counting. This proves that ssh prints a banner during a held auth stage and
/// that Yantra stops there. It does not prove when Tailscale sends its banner.
fn hold_the_auth_stage(fixture: &SshFixture) -> Result<()> {
    fixture.arrange_as_root(&format!(
        "printf '%s\\n' '{CHECK_MODE}' > /etc/yantra-banner \
         && printf '#!/bin/sh\\nexec sleep 300\\n' > /usr/local/bin/yantra-hold \
         && chmod 755 /usr/local/bin/yantra-hold \
         && sed -i '/^AuthorizedKeysFile/d' /etc/ssh/sshd_config \
         && {{ echo 'Banner /etc/yantra-banner'; echo 'AuthorizedKeysFile none'; \
         echo 'AuthorizedKeysCommand /usr/local/bin/yantra-hold'; \
         echo 'AuthorizedKeysCommandUser nobody'; }} >> /etc/ssh/sshd_config \
         && /usr/sbin/sshd -t && kill -HUP 1"
    ))
}

/// Y-585: the 45 s the owner paid. A login held for a browser ends at the
/// banner, the server counts as running, and the sign-in link stays out.
#[tokio::test]
async fn a_login_that_wants_a_browser_ends_fast_and_keeps_the_link_out() -> Result<()> {
    let Some(fixture) = SshFixture::start()? else {
        return Ok(());
    };
    hold_the_auth_stage(&fixture)?;

    // sshd re-executes on SIGHUP. An account with no key cannot leave a
    // multiplexed master behind, so asking as one cannot skip the new login.
    let (probe, probe_dir) = scratch_ssh(&fixture, "held-probe", "nobody-here")?;
    let deadline = Instant::now() + Duration::from_secs(20);
    while !look(&doctor::of(&probe, KNOWN_REMOTELY).await, "reachable")
        .detail
        .contains("requires an additional check")
    {
        anyhow::ensure!(Instant::now() < deadline, "the banner never arrived");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    let (held, held_dir) = scratch_ssh(&fixture, "held", USER)?;
    let (checks, took) = timed_of(&held).await;
    let _ = std::fs::remove_dir_all(&probe_dir);
    let _ = std::fs::remove_dir_all(&held_dir);

    assert_ended_fast(&checks, took);
    let reachable = look(&checks, "reachable");
    assert_eq!(reachable.state, State::Absent, "{}", reachable.detail);
    assert!(
        reachable.detail.contains("requires an additional check"),
        "join.sh reads this phrase: {}",
        reachable.detail
    );
    assert!(
        !reachable.detail.contains("http"),
        "the link is dead once ssh stops: {}",
        reachable.detail
    );
    assert!(
        !reachable.detail.contains("login.tailscale.com"),
        "{}",
        reachable.detail
    );
    assert_state(&checks, "sshd", State::Present);
    Ok(())
}

/// Y-585: only what `ssh` printed before the start marker counts, so a command
/// that says the phrase on its own stderr runs to the end.
#[tokio::test]
async fn a_command_that_prints_the_phrase_runs_to_completion() -> Result<()> {
    let Some(lab) = Lab::start("phrase")? else {
        return Ok(());
    };
    let out = lab
        .ssh
        .exec("echo 'Tailscale SSH requires an additional check' >&2; sleep 1; echo done; exit 3")
        .await?;
    assert_eq!(out.status, 3);
    assert_eq!(String::from_utf8_lossy(&out.stdout), "done\n");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("requires an additional check"),
        "the command keeps its own stderr"
    );
    Ok(())
}

/// #520's numbers: each step on a healthy machine says how long it took, and
/// the whole check stays under its target. `--nocapture` prints them.
#[tokio::test]
async fn a_healthy_machine_times_every_step_and_stays_under_the_target() -> Result<()> {
    let Some(lab) = Lab::start("timed")? else {
        return Ok(());
    };
    lab.install_claude(true).await?;
    lab.install_provider("gh", true).await?;

    let started = Instant::now();
    let checks = doctor::of(&lab.ssh, KNOWN_REMOTELY).await;
    let took = started.elapsed();

    eprintln!("Y-585 whole check took {took:?}");
    for check in &checks {
        eprintln!("Y-585 {}: {:?} ms", check.check, check.took_ms);
        assert_eq!(
            check.took_ms.is_some(),
            check.check != "heartbeat",
            "{}: {:?}",
            check.check,
            check.took_ms
        );
    }
    assert!(took < HEALTHY_TARGET, "the check took {took:?}");

    // Y-830: the probes run at the same time. `sshd` repeats `reachable`'s time.
    let in_turn: u64 = checks
        .iter()
        .filter(|check| check.check != "sshd")
        .filter_map(|check| check.took_ms)
        .sum();
    assert!(
        took < Duration::from_millis(in_turn),
        "the check took {took:?} and its steps add up to {in_turn} ms"
    );
    Ok(())
}

/// Y-832: a `gh` that never answers costs `provider-auth` its limit and no
/// other check anything, and the connection it shares still answers. The far
/// `gh` is not stopped (I-27), so the next check does not send it again: the
/// machine keeps one such process, and not one for each check.
#[tokio::test]
async fn a_probe_that_hangs_is_unknown_and_the_check_still_ends() -> Result<()> {
    let Some(lab) = Lab::start("hung")? else {
        return Ok(());
    };
    lab.install("gh", "#!/bin/sh\nsleep 600\n").await?;

    let (checks, took) = timed_of(&lab.ssh).await;
    eprintln!("Y-832 a check with one hung probe ended in {took:?}");

    assert_state(&checks, "reachable", State::Present);
    assert_state(&checks, "provider-cli", State::Present);
    assert_state(&checks, "provider-auth", State::Unknown);
    let auth = look(&checks, "provider-auth");
    assert!(auth.detail.contains("did not finish"), "{}", auth.detail);
    assert!(
        took >= doctor::PROBE_LIMIT && took < doctor::PROBE_LIMIT * 2,
        "the check took {took:?}"
    );

    let after = lab.ssh.exec("true").await?;
    assert!(after.success(), "the shared connection stopped answering");

    let (again, took) = timed_of(&lab.ssh).await;
    assert_state(&again, "provider-cli", State::Present);
    assert_state(&again, "provider-auth", State::Unknown);
    let auth = look(&again, "provider-auth");
    assert!(auth.detail.contains("was not sent"), "{}", auth.detail);
    assert!(took < doctor::PROBE_LIMIT, "the second check took {took:?}");
    // The bracket keeps pgrep from finding the shell that runs it.
    let left = lab.fixture.run("pgrep -f 'sleep 60[0]' | wc -l")?;
    assert_eq!(left.trim(), "1", "the machine holds one hung `gh`");
    Ok(())
}

/// Set only by [`the_sweep_asks_a_machine_no_workspace_names`] on the child it starts.
const EXTRA_CHILD: &str = "YANTRA_TEST_DOCTOR_EXTRA_CHILD";

/// The half of [`the_sweep_asks_a_machine_no_workspace_names`] that runs with
/// the fixture's `PATH` and home. `forbid(unsafe_code)` rules out `set_var`, so
/// the test starts this binary again with its own environment.
#[tokio::test]
async fn asks_the_extra_machine_with_no_workspace() -> Result<()> {
    // Without the marker this runs in the developer's real fleet, so it does nothing.
    if std::env::var_os(EXTRA_CHILD).is_none() {
        return Ok(());
    }
    assert!(doctor::fleet(KNOWN_REMOTELY).await?.is_empty());

    let extra = ["fixture".to_owned()];
    let reports = doctor::fleet_with(&extra, KNOWN_REMOTELY).await?;
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].machine, "fixture");
    assert_state(&reports[0].checks, "reachable", State::Present);
    Ok(())
}

/// Y-579: the daemon's sweep names tailnet peers no workspace names.
#[tokio::test]
async fn the_sweep_asks_a_machine_no_workspace_names() -> Result<()> {
    use std::os::unix::fs::PermissionsExt as _;

    let Some(fixture) = SshFixture::start()? else {
        return Ok(());
    };
    let root = std::path::PathBuf::from("/tmp").join("yd-extra");
    let _ = std::fs::remove_dir_all(&root);
    let (bin, home, run) = (root.join("bin"), root.join("home"), root.join("run"));
    for dir in [&bin, &home, &run] {
        std::fs::create_dir_all(dir)?;
    }

    let config = root.join("ssh_config");
    std::fs::write(
        &config,
        format!(
            "Host fixture\n  HostName {}\n  Port {}\n  User {USER}\n  IdentityFile {}\n  \
             IdentitiesOnly yes\n  IdentityAgent none\n  LogLevel ERROR\n",
            fixture.host(),
            fixture.port(),
            fixture.key_path().display()
        ),
    )?;
    let path = std::env::var("PATH")?;
    let ssh = std::env::split_paths(&path)
        .map(|dir| dir.join("ssh"))
        .find(|candidate| candidate.is_file())
        .expect("ssh is on PATH");
    let shim = bin.join("ssh");
    std::fs::write(
        &shim,
        format!(
            "#!/bin/sh\nexec {} -F {} \"$@\"\n",
            ssh.display(),
            config.display()
        ),
    )?;
    std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o755))?;

    let status = std::process::Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            "asks_the_extra_machine_with_no_workspace",
            "--nocapture",
        ])
        .env(EXTRA_CHILD, "1")
        .env("PATH", format!("{}:{path}", bin.display()))
        .env("HOME", &home)
        .env("XDG_RUNTIME_DIR", &run)
        .env_remove("XDG_CONFIG_HOME")
        .status()?;
    let _ = std::fs::remove_dir_all(&root);
    anyhow::ensure!(status.success(), "the sweep did not ask the machine");
    Ok(())
}
