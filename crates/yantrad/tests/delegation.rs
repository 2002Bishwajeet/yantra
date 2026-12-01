//! ADR-0049's done test, against the real `yantrad` under its own unit in a
//! disposable podman container (§B3, Y-848). The hub is its own machine: the
//! daemon's account reaches `deploy` over a real `sshd`, as `own_box.rs`
//! does, and a workspace there holds a git repository. A soft authenticator
//! on the host plays the owner's phone, as in `passkey.rs`.
//!
//! Four accounts call the socket: `agent` holds the delegation, `other` holds
//! none, `late` holds one that ended, and `yantra` is the socket's owner.
//!
//! The Claude stand-in is `rooms.rs`'s, with one more rule: while
//! `~/hold` is there, a turn does not end. An interrupt removes the file, so
//! a stop ends every held turn.
//!
//! No real `claude` runs, so a thread has no transcript and its last message
//! stays empty here. `chat.rs`'s unit test reads one.

mod common;
#[path = "common/routes.rs"]
mod routes;

use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use webauthn_authenticator_rs::WebauthnAuthenticator as _;
use webauthn_authenticator_rs::softpasskey::SoftPasskey;
use webauthn_rs::prelude::{CreationChallengeResponse, RequestChallengeResponse, Url};

use common::{Systemd, UNPRIVILEGED, repo_root};
use routes::{ROUTES, Reach, sample};

const SOCKET: &str = "/run/yantra/yantrad.sock";
const FILE: &str = "/home/yantra/.config/yantra/passkeys.toml";
const PHONE: &str = "100.64.0.9";
const COOKIE: &str = "__Host-yantra_session";
/// The account that holds the delegation.
const AGENT: &str = "agent";
/// An account with no delegation.
const OTHER: &str = "other";
/// An account whose delegation ended.
const LATE: &str = "late";
/// A member of the `yantra` group, which is this machine's owner already.
const MEMBER: &str = "member";
const PROXY: &str = "edge";
/// The joined account of the hub's own machine, and its home.
const HOME: &str = "/home/deploy";
/// What the gate says to a delegate outside the delegated routes.
const SCOPE: &str = "a delegate starts, steers, stops and reads its own Chat threads";
/// The prompts one delegation sends in this test's 24 hours.
const DAILY: usize = 5;
const PATIENCE: Duration = Duration::from_secs(60);

const RECORDING: &str =
    include_str!("../../yantra-core/tests/recordings/claude-2.1.291-accept.jsonl");

/// Records each prompt and its arguments, and plays a turn. The turn's end
/// waits while `~/hold` is there, and an interrupt removes that file.
const CLAUDE_STAND_IN: &str = r#"#!/bin/sh
mkdir -p "$HOME/calls"
n=0
waiter=
trap '[ -n "$waiter" ] && kill $waiter 2>/dev/null' EXIT
while IFS= read -r line; do
  case "$line" in
  *'"type":"user"}')
    n=$((n + 1))
    printf '%s\n' "$*" > "$HOME/calls/$$-$n.args"
    printf '%s\n' "$line" > "$HOME/calls/$$-$n.prompt"
    sed -n 1p "$HOME/turn.jsonl"
    ( while [ -e "$HOME/hold" ]; do sleep 0.2; done; sed -n 2p "$HOME/turn.jsonl" ) &
    waiter=$!
    ;;
  *'"subtype":"interrupt"'*)
    rm -f "$HOME/hold"
    ;;
  esac
done
"#;

/// A Chat socket on the hub's socket as the `serve` hop's root, from the
/// owner's phone. argv: the path, the cookie, the log, and a frame to send
/// first, if any. It writes the upgrade's status line and then each text
/// frame to the log, one a line.
const CHAT_CLIENT: &str = r#"
import os, socket, sys
path, cookie, out = sys.argv[1], sys.argv[2], sys.argv[3]
first = sys.argv[4] if len(sys.argv) > 4 else None
s = socket.socket(socket.AF_UNIX)
s.connect("/run/yantra/yantrad.sock")
s.sendall((
    "GET " + path + " HTTP/1.1\r\nHost: yantra\r\nConnection: Upgrade\r\n"
    "Upgrade: websocket\r\nSec-WebSocket-Version: 13\r\n"
    "Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n"
    "X-Forwarded-For: 100.64.0.9\r\nCookie: __Host-yantra_session=" + cookie + "\r\n\r\n"
).encode())
head = b""
while b"\r\n\r\n" not in head:
    more = s.recv(1)
    if not more:
        break
    head += more
log = open(out, "w", buffering=1)
log.write(head.split(b"\r\n")[0].decode() + "\n")
def send(opcode, data):
    mask = os.urandom(4)
    size = len(data)
    start = bytes([0x80 | opcode, 0x80 | size]) if size < 126 else bytes([0x80 | opcode, 0x80 | 126]) + size.to_bytes(2, "big")
    s.sendall(start + mask + bytes(b ^ mask[i % 4] for i, b in enumerate(data)))
if first:
    send(0x1, first.encode())
s.settimeout(45)
def exactly(n):
    got = b""
    while len(got) < n:
        more = s.recv(n - len(got))
        if not more:
            return None
        got += more
    return got
while True:
    try:
        start = exactly(2)
    except socket.timeout:
        break
    if start is None or start[0] & 0x0F == 0x8:
        log.write("closed\n")
        break
    size = start[1] & 0x7F
    if size >= 126:
        size = int.from_bytes(exactly(2 if size == 126 else 8) or b"", "big")
    data = exactly(size) or b""
    if start[0] & 0x0F == 0x1:
        log.write(data.decode(errors="replace") + "\n")
    elif start[0] & 0x0F == 0x9:
        send(0xA, data)
"#;

const TAILSCALE_STUB: &str = r#"#!/bin/sh
case "$1" in
status) cat /srv/tailscale/status.json ;;
whois) cat "/srv/tailscale/whois-$3.json" 2>/dev/null || { echo 'peer not found' >&2; exit 1; } ;;
*) exit 1 ;;
esac
"#;

/// What one request answered.
#[derive(Debug)]
struct Answer {
    status: u16,
    head: String,
    body: String,
}

impl Answer {
    fn json(&self) -> Result<Value> {
        serde_json::from_str(&self.body).with_context(|| format!("not JSON: {}", self.body))
    }

    fn token(&self) -> Result<String> {
        let line = self
            .head
            .lines()
            .find(|line| line.to_ascii_lowercase().starts_with("set-cookie:"))
            .with_context(|| format!("no Set-Cookie in {}", self.head))?;
        let token = line
            .split_once(&format!("{COOKIE}="))
            .and_then(|(_, rest)| rest.split(';').next())
            .context("the session cookie")?;
        Ok(token.to_owned())
    }
}

struct Hub {
    systemd: Systemd,
    origin: Url,
}

fn terms(account: &str, workspaces: &[&str], days: u64, mode: &str) -> Value {
    json!({"account": account, "workspaces": workspaces, "days": days, "mode": mode})
}

impl Hub {
    fn start() -> Result<Option<Self>> {
        let Some(systemd) = Systemd::start()? else {
            return Ok(None);
        };
        systemd.arrange_account()?;
        systemd.run(&["mkdir", "-p", "/srv/tailscale"])?;
        systemd.copy_in(
            Path::new(env!("CARGO_BIN_EXE_yantrad")),
            "/usr/local/bin/yantrad",
        )?;
        let name = tailnet(&systemd)?;
        systemd.install_unit("yantrad.service")?;
        let hub = Self {
            systemd,
            origin: Url::parse(&format!("https://{name}:8443"))?,
        };
        hub.accounts()?;
        hub.machine()?;
        // A debug build reads the lower daily count, as it reads YANTRA_CHAT_IDLE.
        hub.sh(&format!(
            "mkdir -p /etc/systemd/system/yantrad.service.d && \
             printf '[Service]\\nEnvironment=YANTRA_PROXY_ACCOUNT={PROXY}\\nEnvironment=YANTRA_DELEGATION_DAILY={DAILY}\\n' \
               > /etc/systemd/system/yantrad.service.d/delegation.conf"
        ))?;
        hub.restart()?;
        Ok(Some(hub))
    }

    fn accounts(&self) -> Result<()> {
        self.sh(&format!(
            "useradd --create-home {AGENT} && useradd --create-home {OTHER} && \
             useradd --create-home {LATE} && useradd --create-home --groups yantra {MEMBER} && \
             useradd --system {PROXY}"
        ))?;
        Ok(())
    }

    /// The hub as its own machine `box`: sshd on, the daemon's key in
    /// `deploy`'s account, two repositories with a GitHub origin, a workspace
    /// for each, and the Claude stand-in.
    fn machine(&self) -> Result<()> {
        self.sh("systemctl enable --now sshd.service")?;
        self.sh(&format!(
            "install -d -m 700 -o yantra -g yantra /home/yantra/.ssh && \
             ssh-keygen -q -t ed25519 -N '' -f /home/yantra/.ssh/id_ed25519 && \
             printf 'Host box\\n  HostName 127.0.0.1\\n  User {UNPRIVILEGED}\\n  IdentityFile /home/yantra/.ssh/id_ed25519\\n  IdentitiesOnly yes\\n' \
               > /home/yantra/.ssh/config && \
             chown -R yantra:yantra /home/yantra/.ssh && chmod 600 /home/yantra/.ssh/config && \
             install -d -m 700 -o {UNPRIVILEGED} -g {UNPRIVILEGED} {HOME}/.ssh && \
             install -m 600 -o {UNPRIVILEGED} -g {UNPRIVILEGED} /home/yantra/.ssh/id_ed25519.pub {HOME}/.ssh/authorized_keys"
        ))?;
        for name in ["web", "infra"] {
            self.as_machine(&format!(
                "mkdir -p {HOME}/{name} && cd {HOME}/{name} && git init -q && echo one > README && git add README && \
                 git -c user.name=t -c user.email=t@example.com commit -qm one && \
                 git remote add origin https://github.com/owner/{name}.git"
            ))?;
            self.sh(&format!(
                "install -d -o yantra -g yantra /home/yantra/.config /home/yantra/.config/yantra /home/yantra/.config/yantra/workspaces && \
                 printf 'machine = \"box\"\\nrepo = \"{HOME}/{name}\"\\n' > /home/yantra/.config/yantra/workspaces/{name}.toml && \
                 chown yantra:yantra /home/yantra/.config/yantra/workspaces/{name}.toml"
            ))?;
        }
        let init = RECORDING
            .lines()
            .find(|line| line.contains(r#""subtype":"init""#))
            .context("the recording has an init")?;
        let result = RECORDING.lines().last().context("the recording ends")?;
        self.sh(&format!(
            "install -d -o {UNPRIVILEGED} -g {UNPRIVILEGED} {HOME}/.local {HOME}/.local/bin && \
             cat > {HOME}/turn.jsonl <<'TURN'\n{init}\n{result}\nTURN\n\
             cat > {HOME}/.local/bin/claude <<'STAND_IN'\n{CLAUDE_STAND_IN}STAND_IN\n\
             chown {UNPRIVILEGED}:{UNPRIVILEGED} {HOME}/turn.jsonl {HOME}/.local/bin/claude && \
             chmod 755 {HOME}/.local/bin/claude"
        ))?;
        Ok(())
    }

    /// Starts the unit and waits until it knows the name a passkey is bound to.
    fn restart(&self) -> Result<()> {
        self.sh(
            "systemctl daemon-reload && systemctl restart yantrad.service && \
             for _ in $(seq 50); do (exec 3<>/dev/tcp/127.0.0.1/7717) 2>/dev/null && exit 0; sleep 0.2; done; exit 1",
        )
        .map_err(|error| error.context(self.journal()))?;
        for _ in 0..50 {
            if self
                .phone("POST", "/api/passkey/login/start", None, None)?
                .status
                != 503
            {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        bail!("yantrad never learnt its MagicDNS name\n{}", self.journal())
    }

    fn journal(&self) -> String {
        self.systemd.journal("yantrad.service")
    }

    fn sh(&self, script: &str) -> Result<String> {
        self.systemd.run(&["bash", "-c", script])
    }

    /// A command as the machine's joined account.
    fn as_machine(&self, script: &str) -> Result<String> {
        let out = self
            .systemd
            .exec_as(UNPRIVILEGED, &["bash", "-c", script])?;
        if !out.status.success() {
            bail!(
                "`{script}` failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        Ok(String::from_utf8(out.stdout)?)
    }

    /// `curl -i` as `user` on `door`, with `headers` and a JSON `body`.
    fn curl_at(
        &self,
        door: &[&str],
        user: &str,
        method: &str,
        url: &str,
        headers: &[String],
        body: Option<&Value>,
    ) -> Result<Answer> {
        let body = body.map(Value::to_string);
        let mut argv = vec![
            "curl",
            "-sS",
            "-i",
            "--max-time",
            "90",
            "-w",
            "\n%{http_code}",
            "-X",
            method,
        ];
        argv.extend_from_slice(door);
        for header in headers {
            argv.extend(["-H", header.as_str()]);
        }
        if let Some(body) = &body {
            argv.extend([
                "-H",
                "content-type: application/json",
                "--data-binary",
                body,
            ]);
        }
        argv.push(url);
        let out = self.systemd.exec_as(user, &argv)?;
        if !out.status.success() {
            bail!(
                "curl as {user} failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        let said = String::from_utf8(out.stdout)?;
        let (answer, status) = said.rsplit_once('\n').unwrap_or(("", said.as_str()));
        let (head, body) = answer.split_once("\r\n\r\n").unwrap_or((answer, ""));
        Ok(Answer {
            status: status.trim().parse()?,
            head: head.to_owned(),
            body: body.to_owned(),
        })
    }

    /// A request of the account `user` on the socket.
    fn curl(&self, user: &str, method: &str, path: &str, body: Option<&Value>) -> Result<Answer> {
        let url = format!("http://yantra{path}");
        self.curl_at(&["--unix-socket", SOCKET], user, method, &url, &[], body)
    }

    /// A request of `user` on TCP from the hub's own address.
    fn tcp(&self, user: &str, method: &str, path: &str, body: Option<&Value>) -> Result<Answer> {
        let url = format!("http://127.0.0.1:7717{path}");
        self.curl_at(&[], user, method, &url, &[], body)
    }

    /// The owner's phone through the `serve` hop, with `token` as its cookie.
    fn phone(
        &self,
        method: &str,
        path: &str,
        token: Option<&str>,
        body: Option<&Value>,
    ) -> Result<Answer> {
        let mut headers = vec![format!("X-Forwarded-For: {PHONE}")];
        headers.extend(token.map(|token| format!("Cookie: {COOKIE}={token}")));
        let url = format!("http://yantra{path}");
        self.curl_at(
            &["--unix-socket", SOCKET],
            "root",
            method,
            &url,
            &headers,
            body,
        )
    }

    /// Enrols `soft` as the passkey `iPhone`, and answers its session token.
    fn enrol(&self, soft: &mut SoftPasskey) -> Result<String> {
        let code = self.curl("yantra", "POST", "/api/passkey/code", None)?;
        let code = code.json()?["code"].as_str().context("a code")?.to_owned();
        let begun = self.phone(
            "POST",
            "/api/passkey/register/start",
            None,
            Some(&json!({ "code": code, "device": "iPhone" })),
        )?;
        assert_eq!(begun.status, 200, "{}", begun.body);
        let begun = begun.json()?;
        let options: CreationChallengeResponse = serde_json::from_value(begun["options"].clone())?;
        let credential = soft
            .do_registration(self.origin.clone(), options)
            .map_err(|error| anyhow::anyhow!("the soft authenticator: {error:?}"))?;
        let finished = self.phone(
            "POST",
            "/api/passkey/register/finish",
            None,
            Some(&json!({ "ceremony": begun["ceremony"], "credential": credential })),
        )?;
        assert_eq!(finished.status, 200, "{}", finished.body);
        finished.token()
    }

    /// The start of an approval of `terms`, from the phone with `token`.
    fn approve_start(&self, token: &str, terms: &Value) -> Result<Answer> {
        self.phone(
            "POST",
            "/api/delegations/approve/start",
            Some(token),
            Some(terms),
        )
    }

    /// A whole approval: the start for `shown`, the passkey's answer, and
    /// the finish that sends `sent`.
    fn approve(
        &self,
        soft: &mut SoftPasskey,
        token: &str,
        shown: &Value,
        sent: &Value,
    ) -> Result<Answer> {
        let begun = self.approve_start(token, shown)?;
        if begun.status != 200 {
            return Ok(begun);
        }
        let begun = begun.json()?;
        let options: RequestChallengeResponse = serde_json::from_value(begun["options"].clone())?;
        let credential = soft
            .do_authentication(self.origin.clone(), options)
            .map_err(|error| anyhow::anyhow!("the soft authenticator: {error:?}"))?;
        self.phone(
            "POST",
            "/api/delegations/approve/finish",
            Some(token),
            Some(
                &json!({ "ceremony": begun["ceremony"], "credential": credential, "terms": sent }),
            ),
        )
    }

    /// The delegations as the owner's list has them, by account.
    fn listed(&self) -> Result<Vec<String>> {
        let listed = self.curl("yantra", "GET", "/api/delegations", None)?;
        assert_eq!(listed.status, 200, "{}", listed.body);
        Ok(listed.json()?["delegations"]
            .as_array()
            .context("the list")?
            .iter()
            .filter_map(|row| row["account"].as_str().map(str::to_owned))
            .collect())
    }

    /// The agent starts a thread in `workspace`, and its id.
    fn start_thread(&self, workspace: &str, prompt: &str) -> Result<String> {
        let started = self.curl(
            AGENT,
            "POST",
            "/api/delegated/threads",
            Some(&json!({ "workspace": workspace, "prompt": prompt })),
        )?;
        assert_eq!(started.status, 201, "{}\n{}", started.body, self.journal());
        Ok(started.json()?["thread"]
            .as_str()
            .context("a thread id")?
            .to_owned())
    }

    fn prompt(&self, thread: &str, prompt: &str) -> Result<Answer> {
        let path = format!("/api/delegated/threads/{thread}/prompt");
        self.curl(AGENT, "POST", &path, Some(&json!({ "prompt": prompt })))
    }

    /// Whether the daemon holds a working turn in `thread`, as the owner reads it.
    fn working(&self, thread: &str) -> Result<bool> {
        let states = self.curl("yantra", "GET", "/api/workspaces/web/threads", None)?;
        assert_eq!(states.status, 200, "{}", states.body);
        Ok(states.json()?.as_array().is_some_and(|all| {
            all.iter()
                .any(|one| one["id"] == thread && one["state"] == "working")
        }))
    }

    /// The thread's state as the agent reads it.
    fn state(&self, thread: &str) -> Result<String> {
        let path = format!("/api/delegated/threads/{thread}");
        let read = self.curl(AGENT, "GET", &path, None)?;
        assert_eq!(read.status, 200, "{}", read.body);
        Ok(read.json()?["state"]
            .as_str()
            .unwrap_or_default()
            .to_owned())
    }

    fn until(&self, what: &str, mut done: impl FnMut() -> Result<bool>) -> Result<()> {
        let deadline = Instant::now() + PATIENCE;
        while Instant::now() < deadline {
            if done()? {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        bail!("{what} did not happen\n{}", self.journal())
    }

    fn hold(&self, on: bool) -> Result<()> {
        let verb = if on { "touch" } else { "rm -f" };
        self.as_machine(&format!("{verb} {HOME}/hold")).map(drop)
    }

    /// A wait of the agent on `thread`, in the background. Its status code
    /// lands in `/tmp/wait.code`.
    fn wait_in_background(&self, thread: &str) -> Result<()> {
        let out = self.systemd.exec_as(
            AGENT,
            &[
                "bash",
                "-c",
                &format!(
                    "rm -f /tmp/wait.code; setsid curl -sS -o /dev/null -w '%{{http_code}}' --max-time 120 \
                     --unix-socket {SOCKET} 'http://yantra/api/delegated/threads/{thread}/wait?timeoutMs=100000' \
                     > /tmp/wait.code 2>/dev/null < /dev/null &"
                ),
            ],
        )?;
        anyhow::ensure!(out.status.success(), "the wait did not start");
        Ok(())
    }

    fn waited(&self) -> Result<String> {
        Ok(self
            .sh("cat /tmp/wait.code 2>/dev/null || true")?
            .trim()
            .to_owned())
    }

    /// A Chat socket of the owner on `path`, logging to `log`.
    fn chat(&self, path: &str, token: &str, log: &str, first: Option<&Value>) -> Result<()> {
        let first = first.map(|frame| format!(" '{frame}'")).unwrap_or_default();
        self.sh(&format!(
            "rm -f {log} && cat > /tmp/chat_client.py <<'PY'\n{CHAT_CLIENT}\nPY\n\
             setsid python3 /tmp/chat_client.py '{path}' {token} {log}{first} >/dev/null 2>&1 < /dev/null &"
        ))?;
        Ok(())
    }

    fn chat_said(&self, log: &str, word: &str) -> Result<bool> {
        Ok(self
            .sh(&format!("cat {log} 2>/dev/null || true"))?
            .contains(word))
    }
}

/// Self at 127.0.0.1, the one address the daemon binds here, and `whois`
/// naming Self there and the owner's phone at [`PHONE`]. The node's name.
fn tailnet(systemd: &Systemd) -> Result<String> {
    let fixtures = repo_root().join("crates/yantra-core/tests/fixture");
    let mut status: Value = serde_json::from_str(&std::fs::read_to_string(
        fixtures.join("tailscale-status.json"),
    )?)?;
    status["Self"]["TailscaleIPs"] = json!(["127.0.0.1"]);
    status["Peer"] = json!({});
    let whois: Value = serde_json::from_str(&std::fs::read_to_string(
        fixtures.join("tailscale-whois.json"),
    )?)?;

    let mut script = format!("cat > /srv/tailscale/status.json <<'JSON'\n{status}\nJSON\n");
    for (address, id) in [
        ("127.0.0.1", status["Self"]["ID"].clone()),
        (PHONE, json!("nPHONE0000011CNTRL")),
    ] {
        let mut answer = whois.clone();
        answer["Node"]["StableID"] = id;
        answer["Node"]["User"] = status["Self"]["UserID"].clone();
        answer["UserProfile"]["ID"] = status["Self"]["UserID"].clone();
        script.push_str(&format!(
            "cat > /srv/tailscale/whois-{address}.json <<'JSON'\n{answer}\nJSON\n"
        ));
    }
    systemd.run(&[
        "bash",
        "-c",
        &format!(
            "{script}chmod -R a+rX /srv/tailscale\n\
             cat > /usr/bin/tailscale <<'STUB'\n{TAILSCALE_STUB}STUB\nchmod 755 /usr/bin/tailscale"
        ),
    ])?;
    Ok(status["Self"]["DNSName"]
        .as_str()
        .context("Self's DNSName")?
        .trim_end_matches('.')
        .to_owned())
}

#[test]
fn the_owner_delegates_chat_threads_to_a_hub_account() -> Result<()> {
    let Some(hub) = Hub::start()? else {
        return Ok(());
    };
    let mut soft = SoftPasskey::new(true);
    let token = hub.enrol(&mut soft)?;
    let web = terms(AGENT, &["web"], 7, "auto-accept-edits");
    let start = json!({ "workspace": "web", "prompt": "fix the build" });

    // (a) With no delegation, an account on the socket starts nothing, and
    //     the refusal says where a delegation comes from.
    let refused = hub.curl(AGENT, "POST", "/api/delegated/threads", Some(&start))?;
    assert_eq!(refused.status, 403, "{}", refused.body);
    assert!(
        refused.body.contains("may only join itself")
            && refused.body.contains("Settings, Delegations"),
        "{}",
        refused.body
    );

    // (b) An approval needs the owner's cookie and a fresh assertion for the
    //     terms the sheet showed.
    let no_cookie = hub.phone("POST", "/api/delegations/approve/start", None, Some(&web))?;
    assert_eq!(no_cookie.status, 401, "{}", no_cookie.body);
    let on_socket = hub.curl(
        "yantra",
        "POST",
        "/api/delegations/approve/start",
        Some(&web),
    )?;
    assert_eq!(on_socket.status, 403, "{}", on_socket.body);
    assert!(
        on_socket.body.contains("with a passkey tap"),
        "{}",
        on_socket.body
    );
    // A cookie and an assertion made for a sign-in, and not for this approval.
    let begun = hub.approve_start(&token, &web)?;
    assert_eq!(begun.status, 200, "{}\n{}", begun.body, hub.journal());
    let lent = begun.json()?["workspaces"].clone();
    assert_eq!(
        lent,
        json!([{"name": "web", "machine": "box", "repo": "owner/web"}]),
        "the daemon read the machine and the repository"
    );
    let sign_in = hub.phone(
        "POST",
        "/api/passkey/login/start",
        None,
        Some(&json!({ "device": "Mac" })),
    )?;
    let options: RequestChallengeResponse =
        serde_json::from_value(sign_in.json()?["options"].clone())?;
    let other_assertion = soft
        .do_authentication(hub.origin.clone(), options)
        .map_err(|error| anyhow::anyhow!("the soft authenticator: {error:?}"))?;
    let replayed = hub.phone(
        "POST",
        "/api/delegations/approve/finish",
        Some(&token),
        Some(&json!({ "ceremony": begun.json()?["ceremony"], "credential": other_assertion, "terms": web })),
    )?;
    assert_eq!(replayed.status, 400, "{}", replayed.body);
    // An assertion for other fields than the ones sent.
    for sent in [
        terms(OTHER, &["web"], 7, "auto-accept-edits"),
        terms(AGENT, &["web", "infra"], 7, "auto-accept-edits"),
        terms(AGENT, &["web"], 30, "auto-accept-edits"),
        terms(AGENT, &["web"], 7, "full-access"),
    ] {
        let other_fields = hub.approve(&mut soft, &token, &web, &sent)?;
        assert_eq!(other_fields.status, 400, "{sent}: {}", other_fields.body);
        assert!(
            other_fields.body.contains("other fields"),
            "{}",
            other_fields.body
        );
    }
    assert!(hub.listed()?.is_empty(), "nothing was approved yet");

    // (c) An account that holds more than a delegation lends takes none.
    for (account, word) in [
        ("root", "root holds every right"),
        ("yantra", "the daemon's own account"),
        (PROXY, "the proxy account"),
        (MEMBER, "member of the yantra group"),
    ] {
        let excluded =
            hub.approve_start(&token, &terms(account, &["web"], 7, "auto-accept-edits"))?;
        assert_eq!(excluded.status, 400, "{account}: {}", excluded.body);
        assert!(excluded.body.contains(word), "{account}: {}", excluded.body);
    }
    let unknown = hub.approve_start(&token, &terms("nobody-here", &["web"], 7, "supervised"))?;
    assert_eq!(unknown.status, 404, "{}", unknown.body);

    // (d) A delegation that ended is refused. The row's end date is moved
    //     into the past in the file, and the daemon reads the file at start.
    let late = terms(LATE, &["web"], 1, "auto-accept-edits");
    let made = hub.approve(&mut soft, &token, &late, &late)?;
    assert_eq!(made.status, 201, "{}", made.body);
    let live = hub.curl(LATE, "GET", "/api/delegated", None)?;
    assert_eq!(live.status, 200, "{}", live.body);
    hub.sh(&format!(
        "python3 - <<'PY'\n\
         import re\n\
         text = open('{FILE}').read()\n\
         head, row = text.split('[[delegation]]', 1)\n\
         assert 'account = \"{LATE}\"' in row, row\n\
         row = re.sub(r'(?m)^ends = \\d+$', 'ends = 1', row, count=1)\n\
         open('{FILE}', 'w').write(head + '[[delegation]]' + row)\n\
         PY"
    ))?;
    hub.restart()?;
    let ended = hub.curl(LATE, "POST", "/api/delegated/threads", Some(&start))?;
    assert_eq!(ended.status, 403, "{}", ended.body);
    assert!(
        ended.body.contains("Settings, Delegations"),
        "{}",
        ended.body
    );

    // (e) With a delegation, the agent starts a turn in the named workspace.
    //     The owner's Chat socket shows it, and the thread row names the account.
    let made = hub.approve(&mut soft, &token, &web, &web)?;
    assert_eq!(made.status, 201, "{}\n{}", made.body, hub.journal());
    assert!(hub.listed()?.contains(&AGENT.to_owned()));
    let own = hub.curl(AGENT, "GET", "/api/delegated", None)?.json()?;
    assert_eq!(own["workspaces"], json!(["web"]));
    assert_eq!(own["mode"], "auto-accept-edits");

    hub.hold(true)?;
    let first = hub.start_thread("web", "fix the build")?;
    hub.until("the first turn", || hub.working(&first))?;
    let path = format!("/api/workspaces/web/chat?thread={first}");
    hub.chat(&path, &token, "/tmp/chat.log", None)?;
    hub.until("the owner's Chat socket", || {
        Ok(hub.chat_said("/tmp/chat.log", "thread.started")?
            && hub.chat_said("/tmp/chat.log", "fix the build")?)
    })?;
    assert!(hub.chat_said("/tmp/chat.log", "101 Switching Protocols")?);
    let rows = hub
        .curl("yantra", "GET", "/api/machines/box/threads", None)?
        .json()?;
    let row = rows
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["id"] == first.as_str()))
        .with_context(|| format!("no row for {first}: {rows}"))?;
    assert_eq!(row["openedBy"], AGENT, "{row}");
    // The turn ran with the delegation's mode, and Claude was the harness.
    let args = hub.as_machine(&format!("cat {HOME}/calls/*-1.args"))?;
    assert!(args.contains("acceptEdits"), "{args}");
    assert_eq!(hub.state(&first)?, "running");
    let listed = hub
        .curl(AGENT, "GET", "/api/delegated/threads", None)?
        .json()?;
    assert_eq!(listed.as_array().map(Vec::len), Some(1), "{listed}");

    // (f) The scope: a workspace the delegation does not name, a repository
    //     that changed, and an issue of another repository.
    let unnamed = hub.curl(
        AGENT,
        "POST",
        "/api/delegated/threads",
        Some(&json!({ "workspace": "infra", "prompt": "hi" })),
    )?;
    assert_eq!(unnamed.status, 403, "{}", unnamed.body);
    assert!(unnamed.body.contains("does not name workspace infra"));
    hub.as_machine(&format!(
        "git -C {HOME}/web remote set-url origin https://github.com/owner/elsewhere.git"
    ))?;
    let moved = hub.curl(AGENT, "POST", "/api/delegated/threads", Some(&start))?;
    assert_eq!(moved.status, 403, "{}", moved.body);
    assert!(moved.body.contains("changed its machine or its repository"));
    hub.as_machine(&format!(
        "git -C {HOME}/web remote set-url origin https://github.com/owner/web.git"
    ))?;
    let foreign = hub.curl(
        AGENT,
        "POST",
        "/api/delegated/threads",
        Some(&json!({ "workspace": "web", "prompt": "hi", "issue": "owner/secrets#1" })),
    )?;
    assert_eq!(foreign.status, 403, "{}", foreign.body);

    // (g) The daemon supplies the mode, the model, the harness and the
    //     machine. A body that names one is refused, and so is a long prompt.
    for field in ["mode", "model", "harness", "machine"] {
        let mut body = start.clone();
        body[field] = json!("full-access");
        let named = hub.curl(AGENT, "POST", "/api/delegated/threads", Some(&body))?;
        assert_eq!(named.status, 400, "{field}: {}", named.body);
        let mut steer = json!({ "prompt": "hi" });
        steer[field] = json!("full-access");
        let path = format!("/api/delegated/threads/{first}/prompt");
        let named = hub.curl(AGENT, "POST", &path, Some(&steer))?;
        assert_eq!(named.status, 400, "{field}: {}", named.body);
    }
    let long = json!({ "workspace": "web", "prompt": "x".repeat(16 * 1024 + 1) });
    let too_long = hub.curl(AGENT, "POST", "/api/delegated/threads", Some(&long))?;
    assert_eq!(too_long.status, 413, "{}", too_long.body);

    // (h) A thread the owner opened is out of the agent's reach, on every
    //     thread route. The owner opens it with a `turn` frame.
    hub.chat(
        "/api/workspaces/web/chat",
        &token,
        "/tmp/owner.log",
        Some(&json!({ "type": "turn", "text": "the owners", "mode": "full-access" })),
    )?;
    hub.until("the owner's own thread", || {
        hub.chat_said("/tmp/owner.log", "thread.started")
    })?;
    let rows = hub
        .curl("yantra", "GET", "/api/machines/box/threads", None)?
        .json()?;
    let owners = rows
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["openedBy"].is_null()))
        .and_then(|row| row["id"].as_str())
        .with_context(|| format!("no thread of the owner: {rows}"))?
        .to_owned();
    for (method, tail, body) in [
        ("GET", "", None),
        ("POST", "/prompt", Some(json!({ "prompt": "mine now" }))),
        ("POST", "/stop", None),
        ("GET", "/wait?timeoutMs=1", None),
    ] {
        let path = format!("/api/delegated/threads/{owners}{tail}");
        let refused = hub.curl(AGENT, method, &path, body.as_ref())?;
        assert_eq!(refused.status, 403, "{method} {path}: {}", refused.body);
    }
    assert!(hub.working(&owners)?, "the owner's turn was not stopped");

    // (i) One table lists every route. As the delegate, every route outside
    //     decisions 7, 9 and 11 answers 403, and no route answers a
    //     permission request.
    for (method, path, reach) in ROUTES {
        let path = format!("/api{}", sample(path));
        let body = match (*method, path.as_str()) {
            (_, "/api/guest/join") => Some(json!({ "code": "0123456789abcdef0123456789abcdef" })),
            ("POST" | "PUT" | "PATCH", _) => Some(json!({})),
            _ => None,
        };
        let answer = hub.curl(AGENT, method, &path, body.as_ref())?;
        match reach {
            Reach::Closed => assert_eq!(
                answer.status, 403,
                "{method} {path} answered a delegate: {}",
                answer.body
            ),
            Reach::Lent | Reach::Open => assert!(
                !answer.body.contains(SCOPE),
                "{method} {path} is closed to a delegate: {}",
                answer.body
            ),
        }
    }
    for tail in ["answer", "revert", "mode"] {
        let path = format!("/api/delegated/threads/{first}/{tail}");
        let answer = hub.curl(AGENT, "POST", &path, Some(&json!({ "decision": "accept" })))?;
        assert_eq!(answer.status, 403, "{path}: {}", answer.body);
        assert!(answer.body.contains(SCOPE), "{}", answer.body);
    }
    // The owner sees those calls as refused.
    let listed = hub
        .curl("yantra", "GET", "/api/delegations", None)?
        .json()?;
    let agent = listed["delegations"]
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["account"] == AGENT))
        .context("the agent's row")?;
    assert_eq!(
        agent["refused"].as_array().map(Vec::len),
        Some(10),
        "{agent}"
    );
    assert_eq!(agent["uses"].as_array().map(Vec::len), Some(1), "{agent}");
    assert_eq!(agent["uses"][0]["promptBytes"], 13);
    assert!(
        !listed.to_string().contains("fix the build"),
        "no prompt in the log"
    );

    // (j) A request from the hub's own address on TCP is refused, with a
    //     delegation and without one.
    for user in [AGENT, OTHER] {
        let own_address = hub.tcp(user, "GET", "/api/delegated", None)?;
        assert_eq!(own_address.status, 403, "{user}: {}", own_address.body);
        assert!(
            own_address.body.contains("own address"),
            "{user}: {}",
            own_address.body
        );
    }

    // (k) A revoke refuses the agent's next request, ends its open wait and
    //     stops its running turn. The thread stays.
    hub.wait_in_background(&first)?;
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(hub.waited()?, "", "the wait is open while the turn runs");
    let revoked = hub.phone(
        "DELETE",
        &format!("/api/delegations/{AGENT}"),
        Some(&token),
        None,
    )?;
    assert_eq!(revoked.status, 204, "{}", revoked.body);
    hub.until("the wait's end", || Ok(hub.waited()? == "403"))?;
    hub.until("the turn's stop", || Ok(!hub.working(&first)?))?;
    let after = hub.curl(AGENT, "GET", "/api/delegated", None)?;
    assert_eq!(after.status, 403, "{}", after.body);
    let rows = hub
        .curl("yantra", "GET", "/api/machines/box/threads", None)?
        .json()?;
    assert!(
        rows.as_array()
            .is_some_and(|rows| rows.iter().any(|row| row["id"] == first.as_str())),
        "the thread stays: {rows}"
    );
    // The interrupt removed the hold, so the owner's turn ended too.
    hub.until("the owner's turn to end", || Ok(!hub.working(&owners)?))?;

    // (l) The budget: a fourth turn at one time, and a prompt past the daily
    //     count, are each a 429 that names its limit. A new approval starts
    //     the counts again.
    let made = hub.approve(&mut soft, &token, &web, &web)?;
    assert_eq!(made.status, 201, "{}", made.body);
    hub.hold(true)?;
    let mut running = Vec::new();
    for n in 0..3 {
        running.push(hub.start_thread("web", &format!("task {n}"))?);
    }
    let fourth = hub.curl(AGENT, "POST", "/api/delegated/threads", Some(&start))?;
    assert_eq!(fourth.status, 429, "{}", fourth.body);
    assert!(fourth.body.contains("`running`"), "{}", fourth.body);
    hub.hold(false)?;
    for thread in &running {
        hub.until("a held turn's end", || Ok(hub.state(thread)? == "idle"))?;
    }
    // Three prompts are spent. Two more pass, and the next is past the count.
    for thread in &running[..DAILY - 3] {
        let sent = hub.prompt(thread, "and the docs")?;
        assert_eq!(sent.status, 200, "{}\n{}", sent.body, hub.journal());
        hub.until("a prompted turn's end", || Ok(hub.state(thread)? == "idle"))?;
    }
    let past = hub.prompt(&running[2], "one more")?;
    assert_eq!(past.status, 429, "{}", past.body);
    assert!(past.body.contains("`daily`"), "{}", past.body);

    // (m) Removing the passkey that approved a delegation revokes it: the
    //     wait ends, the turn stops and the next request is refused.
    let made = hub.approve(&mut soft, &token, &web, &web)?;
    assert_eq!(made.status, 201, "{}", made.body);
    hub.hold(true)?;
    let sent = hub.prompt(&running[0], "keep going")?;
    assert_eq!(sent.status, 200, "{}", sent.body);
    hub.until("the last turn", || hub.working(&running[0]))?;
    hub.wait_in_background(&running[0])?;
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(hub.waited()?, "", "the wait is open while the turn runs");
    let removed = hub.curl("yantra", "DELETE", "/api/passkey/iPhone", None)?;
    assert_eq!(removed.status, 204, "{}", removed.body);
    hub.until("the wait's end", || Ok(hub.waited()? == "403"))?;
    hub.until("the turn's stop", || Ok(!hub.working(&running[0])?))?;
    let after = hub.curl(AGENT, "POST", "/api/delegated/threads", Some(&start))?;
    assert_eq!(after.status, 403, "{}", after.body);
    assert!(
        hub.listed()?.is_empty(),
        "no delegation outlives its passkey"
    );
    // The file holds no delegation row, and never held a prompt.
    let file = hub.sh(&format!("cat {FILE}"))?;
    assert!(!file.contains("[[delegation]]"), "{file}");
    Ok(())
}
