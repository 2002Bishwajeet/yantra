# Local development

How to get Yantra building and running on your machine. For *how to contribute*
(branches, PRs, commit style) see `CONTRIBUTING.md`. For *what to work on*, see
[`../tracker.md`](../tracker.md) — always read that first.

## Prerequisites

Arch / CachyOS:

```bash
sudo pacman -S --needed rustup just zig mold podman shellcheck
rustup default stable
rustup target add aarch64-unknown-linux-musl
cargo install --locked cargo-zigbuild cargo-deny cargo-nextest
```

Other distros: same set, plus `rustup` from <https://rustup.rs>. The toolchain
version itself is pinned by `rust-toolchain.toml` — don't override it.

| Tool | Why it's needed |
| --- | --- |
| `rustup` | Toolchain. Distro `rust` packages can't add the musl target. |
| `just` | Task runner — every command below is a `just` recipe. |
| `zig` + `cargo-zigbuild` | Cross-compiles the appliance target without a container. |
| `mold` | Linker. Cuts the slowest part of the edit-compile loop. |
| `cargo-nextest` | Test runner with real per-test process isolation — needed because tests spawn actual `ssh` and `tmux`. |
| `cargo-deny` | Licence and advisory checks. |
| `podman` | Runs the sshd test fixture. Docker works too if you prefer. |
| `shellcheck` | Lints `install.sh` and `join.sh`. `just ci` runs it; CI pins 0.11.0. |

You do **not** need to run `sshd` on your own machine. Integration tests use a
disposable container — see [Testing](#testing).

## Layout

```
crates/yantra-core     the orchestration logic - everything Yantra actually does
crates/yantrad         the control-plane daemon
crates/yantra          the CLI  (the daemon's first client)
crates/yantra-agent    per-machine heartbeat agent
docs/adr/              architecture decisions - immutable once accepted
docs/research/         dated evidence behind those decisions
tracker.md             single source of truth for project state
crates/*/tracker.md    the invariants binding each crate
```

`yantra-core` is a library; the other three are thin binaries around it. Two rules
apply inside it and nowhere else: it **never prints and never exits**, and its
`pub` surface stays small. See [ADR-0005](adr/0005-core-logic-in-a-library-crate.md).

## Daily commands

```bash
just              # list every recipe
just check        # the gate: fmt + clippy + tests + deny. Run before every push.
just ci           # everything CI runs: check + the arm64 cross-build + shellcheck + look-test
just fmt          # apply formatting
just test         # tests only
just deny         # licence + advisory audit
just pinned       # every GitHub action names a commit, and no file fetches install.sh from a branch
just shellcheck   # lint install.sh and join.sh (needs shellcheck 0.11.0, the version CI pins)
just look-test    # the build loop's look at the box installs its browser package, with stand-ins for npm and podman
just fixtures     # rewrite web/src/contract.gen.ts after a DTO moves
just appliance    # cross-compile the appliance binaries (arm64 by default)
just appliance-runtime  # idle RSS, idle CPU and CLI cold-start, on this machine
```

`just fixtures` is the one recipe you run *because* a test told you to: `just
test` compares `web/src/contract.gen.ts` against what `/api` now answers, and a
DTO that moved without it fails there. See
[`crates/yantrad/CLAUDE.md`](../crates/yantrad/CLAUDE.md).

`just ci` is exactly what CI runs — the workflow in `.github/workflows/ci.yml`
invokes these same recipes rather than its own copy of the commands, one recipe
per job, so the two cannot silently drift. If you add a check, add it to the
`justfile` first and give it a job second.

`check` is the fast subset to run before every push; `ci` additionally
cross-compiles for the appliance, which CI does on a runner anyway.

Every recipe builds into `target/` beside the `justfile`, whatever `CARGO_TARGET_DIR`
says in your shell. Cargo names a unit by its path relative to the workspace root, so
two checkouts sharing one target dir serve each other stale test binaries (Y-326).

## Running the dashboard

Two ways, and they are for different jobs.

**Developing the UI** — Vite, with hot reload, proxying the API across to the daemon:

```bash
cargo run --bin yantrad          # one terminal
npm --prefix web run dev         # another; open the URL it prints
```

A write through the Vite proxy on the daemon's own machine gets **403**. The proxy connects from this
machine's own address, and any account here could be behind it
([ADR-0042](adr/0042-the-proxy-hop-is-proved-by-the-kernel.md) accepts this cost). Reads still work.

**Looking at the dashboard from anywhere else**, which is what a phone needs — `yantrad` serves the
built assets itself, from one origin, so there is no CORS and no second process:

```bash
npm --prefix web run build
YANTRA_WEB=$PWD/web/dist cargo run --bin yantrad
```

`YANTRA_WEB` is a directory of **built** assets. Unset it and the daemon serves the API alone and
says so on `/`; point it somewhere with no `index.html` and it refuses to start rather than answering
404 to every request, which reads as a broken dashboard instead of a wrong path.

**A directory that vanishes *after* start is the same mistake one step later** — a `YANTRA_WEB`
pointing into a git worktree that was then removed, which is how M6's acceptance run found it. The
daemon keeps serving the API, the heartbeat and the terminal socket, and every request for the
dashboard answers **503** naming the path and saying how, with one line in the journal the first time
and another when the directory comes back.

**The default build embeds nothing**, and that is R-24: a build that wants `web/dist`
unconditionally makes every `fmt`, `clippy`, `test` and cross-build job depend on npm.

The M7 appliance is the one thing that wants a single file to copy, and it gets it from a cargo
feature that is **absent from `default`** (Y-140):

```bash
just appliance-embedded    # npm build, then yantrad --features embed-dashboard for the Pi 5
just test-embedded         # the feature's own tests; `just test` cannot reach them
```

Both need npm and neither is reachable from `just check` or `just ci`, the same rule the
`landing-*` recipes follow. **`just no-node` is what holds the line** — it is part of `check`, it
greps every recipe the Rust gate runs and `ci.yml` itself for the feature, for `--all-features` and
for npm, and it fails if the default dependency graph ever carries `include_dir`. A green build says
nothing about *which* jobs needed npm to get there, which is why the assertion is a negative one.

**`just build-without-node` is the other half, and it runs rather than reads** (Y-148). It writes
stubs for `node`, `npm` and `npx` that exit non-zero, puts them first on `PATH`, and runs `just build
lint` behind them, so a `build.rs` that shells out by name reds the build instead of passing quietly
on a runner that happens to ship Node. It is CI-only, like `test-ci` — `ci.yml` runs it on every pull
request and `no-node` fails if that job ever disappears — but it takes no arguments and no fixture,
so run it by hand whenever a build script or a proc macro is what you are changing.

**`YANTRA_WEB` still wins over the embedded copy, and a wrong one still refuses.** A binary that
carries a dashboard does not quietly serve it over a directory you named and mistyped — the variable
is the half a person can get wrong, so it keeps the refusal.

## Notifications

Two environment variables, read by `yantrad` at startup and by `yantra notify` per run:

```bash
export YANTRA_NTFY_URL=https://ntfy.sh/<topic>   # where to publish
export YANTRA_NTFY_TOKEN=tk_...                  # only if the topic is protected

yantra notify 'needs you' --title api --priority 4
```

`YANTRA_NTFY_URL` unset means no relay, which is not an error — the daemon runs exactly as it did and
sends nothing, and it says which of the two it got in its first few log lines, because a unit's
environment is not the shell's. Subscribe to the same topic in the ntfy app to receive them.

**The relay is a general publish channel, not the notifier's private wire.** Anything with something
to say can send a line — a session's status, *needs attention*, a workflow, a reminder — and the
fleet notifier is only the first caller. There is no message taxonomy: the body is whatever you
passed, and one channel per session is a second URL rather than a second feature.

**On the public server the topic name is the only password there is** — ntfy's own docs say so, and
anyone who knows a topic can read it and publish to it. So use a high-entropy topic, or run your own
ntfy and keep the body on the tailnet. **The token is read from the environment and from nowhere
else**: never a workspace field, never a file Yantra writes, never a log line and never the API
(§B4) — **with one exception, and it is the appliance's**: `/settings` in the dashboard and
`yantra relay <url> [--token T]` write `/etc/yantra/daemon.env`, which the unit reads with
`EnvironmentFile=`, and the token is in plain text in that file
([ADR-0021](adr/0021-the-relay-is-written-to-an-environment-file.md), Y-199). The file is `0600` and
owned by the account the daemon runs as, and the daemon takes a new relay **at its next start** —
`sudo systemctl restart yantrad`. On a development box neither surface applies: export the two
variables in the shell you start `yantrad` from, as above.

`yantra notify` is the diagnostic for a box with no screen: it proves the topic, the token and egress
in one command, and every refusal names the variable that would change it without printing its value.

## GitHub sign-in

`yantra github login`, `yantrad`'s own device flow, and the dashboard's connect sheet all need an
OAuth App's client id ([ADR-0023](adr/0023-the-github-grant-lives-beside-the-relay.md)). A release
build bakes one in (`.github/workflows/release.yml`), but a binary built from source has none, so
export it before you sign in:

```bash
export YANTRA_GITHUB_CLIENT_ID=Iv1....
yantra github login
```

The environment always wins over what a build baked in
([`crates/yantra-core/src/github.rs`](../crates/yantra-core/src/github.rs)). With neither set, the
flow refuses by naming the variable rather than failing at GitHub with no explanation.

**On the appliance, the same override is a write rather than an export**: `yantra github client-id
<id>` (or `--clear`) writes `YANTRA_GITHUB_CLIENT_ID` to `/etc/yantra/daemon.env`, beside the relay
and the grant, and Settings → Providers has the same field (Y-393). A client id is not a secret
(ADR-0023), so `GET /api/github` says which one is in use. It reaches a sign-in only once `yantrad`
restarts, the relay's own rule — `client_id()` rereads the environment rather than holding a value
live.

## Delegating from Claude Code

`yantra mcp` lets Claude Code, the main agent, hand a task to another harness on a fleet machine
([ADR-0033](adr/0033-other-harnesses-speak-acp-and-claude-delegates.md), Y-435). It works only inside
a Chat turn that `yantrad` started. The daemon mints an agent token for each turn and puts it in the
turn's environment as `YANTRA_AGENT_TOKEN`, and `yantra mcp` sends it as a `Bearer` header
([ADR-0044](adr/0044-a-write-needs-the-owners-passkey.md) decision 12, Y-687). Register it once, as
the account that runs the Chat turns on that machine:

```bash
claude mcp add yantra -- yantra mcp --daemon http://<appliance>:7717
```

Use the appliance's tailnet name or address. The token grants the task and room tools for the
turn's workspace and nothing else. `start_task` starts a task only on that workspace's machine, and
the other task tools see only the tasks that workspace started; anything else is 403. Outside a Chat
turn, `yantra mcp` has no cookie and no token, so every tool answers 401 on every machine
(decision 11). On the hub, a call to the hub's own address is refused before that.

The tools are `start_task`, `task_status`, `list_tasks`, `steer_task`, `wait_task`, `cancel_task` and `remove_task`. `steer_task` cancels a running turn and
sends its prompt as the next turn, and `wait_task` waits up to `timeoutMs` for the task to end. Each task runs in a new worktree at `~/.yantra/worktrees/<id>` on a
branch `yantra/<id>`, and `remove_task` deletes both. A task answers its agent's permission requests
with "allow once". The harness must already be logged in on that machine. The daemon keeps tasks in
memory, so after a restart it forgets them and their worktrees stay on the machine.

`start_task` takes five harnesses: `claude`, `codex`, `gemini`, `grok` and `opencode`. A `claude`
task differs from the other four (Y-849):

- Only the owner starts one. A Chat turn's token gets 403. `yantra mcp` sends no session cookie,
  so the daemon names it the owner only on the hub's socket
  ([ADR-0042](adr/0042-the-proxy-hop-is-proved-by-the-kernel.md)). `yantra mcp` speaks TCP today,
  so it needs a proxy to that socket, as the build loop's walk uses. Y-848 gives it the socket
  ([ADR-0049](adr/0049-the-owner-delegates-chat-threads-to-a-hub-account.md) decision 11).
- It is a Chat thread. The machine needs a workspace on the task's repository, and the answer
  names it as `workspace`. With no such workspace the answer is 400. Make the workspace first.
- Its worktree is the thread's, at `~/.yantra/worktrees/chat/<workspace>/<id>`.
- The daemon answers none of its permission requests. The owner answers each one in Chat, and the
  task stays `running` until then. With no Chat tab on the thread, each request sends the owner
  one notification.
- `steer_task` does not cancel the running turn. Its prompt waits for that turn to end.
- A later turn in the thread, also one the owner types in Chat, makes the task `running` again.
- `remove_task` removes the Chat thread.

## The dashboard over HTTPS

`yantrad` speaks plain HTTP and will keep doing so. TLS is `tailscale serve`'s job: it already holds
a publicly-trusted certificate for this machine's `*.ts.net` name and renews it, so terminating TLS
in `axum` would mean owning cert renewal to gain nothing (§B2).

A browser needs this for more than the padlock. Service workers do not register outside a secure
context, so the PWA (Y-114) cannot exist over HTTP, and `navigator.clipboard` already fails for the
same reason.

The proxy reaches the daemon on its socket, `/run/yantra/yantrad.sock`. systemd makes `/run/yantra`
for the unit. For `cargo run`, make it yourself after each boot, because `/run` is a tmpfs:

```bash
sudo install -d -o "$USER" /run/yantra
```

Run the daemon as above, then, **once**:

```bash
just https        # tailscale serve --bg --https=8443 unix:/run/yantra/yantrad.sock
```

Open **`https://<machine>.<tailnet>.ts.net:8443/`** from anything on the tailnet — a phone included.
A built dashboard opened on `:7717` moves itself there when that origin answers (Y-652), because the
microphone works only in a secure context. Each origin has its own browser storage, so the page
takes its prefs and drafts along. They go through the daemon's memory (`POST /api/carry`), and the
address holds only a short-lived id, because the browser records the moved-to URL in its history.
`npm run dev` does not move.
`--bg` makes it a stored `tailscaled` setting, so it survives reboots and outlives the shell; you set
it once per machine, not once per session. To undo it:

```bash
just https-off    # tailscale serve --https=8443 off
tailscale serve status
```

Three things about that command are deliberate, and two of them were measured rather than assumed.

**It proxies to the socket, never to an address.** On the socket the kernel names the account that
connected, and `tailscaled` runs as root. So uid 0 is the proxy, and its `X-Forwarded-For` is the
caller. Over TCP, a request from this machine's own address is refused, because any account here
could have sent it ([ADR-0042](adr/0042-the-proxy-hop-is-proved-by-the-kernel.md)). To put Caddy in front instead, name its account
in `YANTRA_PROXY_ACCOUNT` ([behind Caddy](appliance.md#behind-caddy-on-a-name-you-own)).

**Port 8443, not `/`.** `/` on this machine's HTTPS is code-server's and stays that way. A subpath
would have cost the PWA its service-worker scope — a worker's scope is its path — and made every
asset path relative for the rest of the project's life, so Yantra takes its own port instead. 8443 is
the conventional alternate-HTTPS port and is the one Tailscale's own `serve` and `funnel` help pages
use as their example.

**Not 7717.** `tailscale serve --https=7717` is accepted without complaint even though `yantrad`
already holds that address and port; `ss -lntp` then still shows the socket belonging to `yantrad`,
so `tailscaled` never got it and the HTTPS endpoint quietly does not exist. Keeping one meaning per
port avoids that: 7717 is the daemon's plain-HTTP listener that `yantra-agent` posts heartbeats to,
8443 is the browser's door.

### What the proxy does to caller identity

**Behind `tailscale serve`, `yantrad` cannot see who is calling**, and
[ADR-0016](adr/0016-the-dashboard-writes-and-tailscale-identity-authorises-it.md) authorises writes
by source address. Measured on 2026-08-03 with a listener standing in for the daemon: a request made
from `bishwajeets-macbook-pro` arrived from peer address `100.x.x.x` — *this* node — with the real
caller only in `X-Forwarded-For`, alongside `Tailscale-User-Login`. So every write through the HTTPS
port is attributed to whichever machine runs the proxy.

**Closed on 2026-08-05 by [ADR-0017](adr/0017-the-forwarded-address-is-the-caller-when-the-hop-is-ours.md)
(Y-118).** The daemon now takes the caller's address from `X-Forwarded-For` when — and only when —
the TCP peer is one of its own bind addresses, which is what a request that came through the proxy on
this machine looks like and what nothing off it can produce. Everywhere else the peer is the caller
as before, so a forged header on `:7717` still changes nothing, and a forwarded value that is not
exactly one address is refused rather than repaired. A tagged CI runner or a node shared in from
another tailnet is now refused on both ports.

**Changed on 2026-11-10 by [ADR-0042](adr/0042-the-proxy-hop-is-proved-by-the-kernel.md) (Y-680).**
The bind address proved nothing: any account on this machine opens a connection from it, with a
forged header or with none. The proxy now reaches the daemon on its socket, where the kernel names
the account. TCP never reads the header, and refuses this machine's own address.

## Testing

**Mocks lie about SSH.** Orchestration primitives are tested against a real
`sshd` and a real `tmux`, in a throwaway podman container. The container is a
truer stand-in for a remote machine than `ssh localhost` — separate filesystem,
separate user, real network hop — and it leaves nothing running on your box.

Unit-test pure logic (placement scoring, config parsing) freely. Anything that
touches SSH, tmux, or an agent CLI gets an integration test against the real thing.

The fixture is `crates/yantra-core/tests/common/mod.rs`. Its image is built from
`crates/yantra-core/tests/fixture/Containerfile` (Alpine + `openssh-server` +
`tmux`, plus opencode for the ACP test, whose binary alone is 196 MB, and
claude 2.1.291's musl build for the chat test, 243 MB, pinned by checksum) the first
time a test needs it, then reused. Each run generates
its own throwaway keypair and publishes sshd on an ephemeral loopback port —
your `~/.ssh` is never read — and the container is removed in `Drop`, so it goes
away even when a test panics.

`podman` picks that port, and it releases the number between choosing it and
binding it, so a parallel run can lose the race. The fixture then asks again, up
to five times, and a failure names every attempt.

```bash
just test                                   # the fixture runs as part of the suite
podman ps -a --filter label=yantra-fixture  # must be empty afterwards
```

Without `podman` the test prints `SKIPPED:` and passes, so a machine that cannot
run containers is not blocked. CI sets `YANTRA_REQUIRE_PODMAN=1` (via
`just test-ci`), which turns that skip into a failure — a silent skip there
would mean the test had stopped checking anything.

**A test that needs a real `claude` uses the owner's login** (owner, 2026-10-06; Y-356, Y-424). The
test copies `~/.claude/.credentials.json` into its throwaway container, read-only, and the container
is removed in `Drop`. The file never enters git, CI or another machine. Without the file the test
prints `SKIPPED:` and passes, and CI skips it even with `YANTRA_REQUIRE_PODMAN=1`, because CI has no
login. Each run spends a little of the owner's Claude plan. **`YANTRA_REQUIRE_CLAUDE=1` turns that
skip into a failure**, the way `YANTRA_REQUIRE_PODMAN` does for podman, so a run that must prove the
chat cannot pass by skipping it. `tests/claude.rs` is one such test
([R20](research/20-claude-stream-json-turn.md)), and `crates/yantrad/tests/chat_keeper.rs` is the
other. It sets the container's model to `haiku`, and the
image carries `bash` because claude's Bash tool refuses busybox `sh`.

**`crates/yantrad/tests/chat_keeper.rs` runs a real `yantrad` on your host** (Y-447,
[ADR-0035](adr/0035-a-chat-turn-outlives-its-ssh-pipe.md)). It gives the daemon a scratch `HOME`
and `XDG_RUNTIME_DIR` under `/tmp/ykc-<pid>`, and puts two shims first on its `PATH`: a `tailscale`
that names this host at 127.0.0.1, and an `ssh` that adds `-F` with a config naming the fixture.
The daemon binds `127.0.0.1:7717`, so its ten cases take a file lock and run one at a time. A
daemon of your own on the tailnet address does not collide with it. The idle-keeper case starts the
daemon with `YANTRA_CHAT_IDLE=15`, which only a debug build reads.

**There is a second container, and it runs a real `systemd`.** Its fixture is
`crates/yantrad/tests/common/mod.rs`, built from
`crates/yantrad/tests/fixture/Containerfile` (Fedora, because Alpine ships no
systemd), and two tests use it. `service_unit.rs` installs the appliance's units
under systemd as PID 1 and starts the real `yantrad` in a container that has no
`tailscale` — so it refuses exactly as it would while `tailscaled` is still
learning its address, and what the test watches is the supervisor retrying
instead of giving up. `installer.rs` runs [`../install.sh`](../install.sh) twice
as an unprivileged account through `sudo`, against a release served from inside
the container by `tests/fixture/release.sh` — `/etc/hosts` points github.com and
api.github.com at a local HTTPS server the container trusts, which is how a *corrupted* archive gets
served and refused. Both skip and label themselves the same way. `update.rs` uses the
same container, and so does `own_box.rs`, which also needs the `yantra` binary that a workspace run builds. `caddy_admin.rs` (Y-777) starts Fedora's Caddy there and asks its admin port as an account that is not `caddy`. One `installer.rs` test (Y-473) runs the script in a bare `debian:trixie`, which has no `curl`. `release.yml` runs its last test against the x86_64 archive it built (Y-483). What no
container can show is the boot ordering against a real `tailscaled`.

## Cross-compiling for the appliance

```bash
just appliance aarch64-unknown-linux-musl
file target/aarch64-unknown-linux-musl/release/yantrad
# ELF 64-bit LSB executable, ARM aarch64, statically linked, stripped
```

**Every `appliance*` recipe takes a target and defaults to `x86_64-unknown-linux-musl`**, because
[Q15](../tracker.md#6-open-questions) picked an x86_64 mini PC. `just appliance aarch64-unknown-linux-musl`
builds the Pi's, after one `rustup target add aarch64-unknown-linux-musl`.

Getting those binaries onto a box is `just appliance-install <host>`, which is also the update.
[`appliance.md`](appliance.md) is the runbook: what the box needs first, where the workspace TOMLs
come from, and why a running binary is replaced by a rename rather than a copy.

Statically linked, no runtime on the target. `just appliance-size` reports what
each one costs; measured on 2026-08-06 that is **3.4 MB** for `yantrad`, **2.4 MB**
for `yantra` and 432 KB for `yantra-agent`, or **4.1 MB** for the `yantrad` that
carries the dashboard — the one file the appliance copies. Both of the first two
grew by about 1.1 MB for the same reason, an HTTPS client with a bundled root
store: `yantrad` when Y-146 called it, `yantra` when Y-147 gave the CLI `notify`
([`yantra-core/CLAUDE.md`](../crates/yantra-core/CLAUDE.md) has the bytes either
side of each). Both are still inside ADR-0004's ~5 MB. If any of this stops
working, say so loudly — [ADR-0004](adr/0004-rust-for-the-daemon.md) chose Rust
partly on the strength of it.

## What the appliance costs at idle

Size is the number a cross-compile can report; the other three ADR-0004 owes M7
need a binary that runs, so they are measured on the musl target this machine
executes rather than on the one it builds for.

```bash
just appliance-runtime
```

Measured 2026-08-06 on `cachyos-g14`, `x86_64-unknown-linux-musl`, with `yantrad`
idle over an **empty workspace directory** and nothing running but its own
30-second refresh loops:

| | Measured | ADR-0004 |
| --- | --- | --- |
| Idle RSS | **3,780 kB**, of which 1,080 kB is anonymous — the rest is the binary's own pages. Three runs landed between 3,504 and 3,780 | ~15 MB |
| Idle CPU | **0.053 % of one core** over five minutes, and 0.050 of that is the `tailscale` the refresh loop spawns rather than the daemon itself | — |
| `yantra --version`, cold | **p50 4.0 ms**, p90 4.4 ms, max 10.5 (warm: p50 1.5 ms) | — |

**The ADR names all three and priced one**, so only the first row is a
comparison; idle CPU and CLI cold-start were promised as reports, not as targets.

RSS is `/proc/PID/status`, CPU is that process's own jiffies **plus the ones it
reaped** — leave the children out and a daemon whose idle workload is spawning
`tailscale` prices itself at almost nothing. *Cold* means the binary's page cache
dropped before every run with `posix_fadvise(DONTNEED)`, which needs no root; the
warm row is the same loop without it, so the pair prices the read rather than
guessing at it.

**Why the recipe uses a namespace.** `yantrad` refuses to start unless Tailscale
tells it which addresses this machine holds (R-22), and on the machine that
builds it 7717 is usually already bound by the developer's own daemon. So it runs
in a user + network namespace carrying this node's real addresses on `lo` — the
real `tailscale` answers over its socket, which crosses the namespace, so the
refusal is *satisfied* rather than worked around, and the bind is a real one on a
port nobody else holds. No root, and nothing of the daemon is stubbed.

**These are not the appliance's numbers.** Q15 picked an x86_64 mini PC, but this is
a laptop: slower cores would move cold-start most. It is a floor
in the other direction too — an empty workspace directory buys no ssh, and a
daemon holding a real fleet's snapshot costs more than this by whatever the
snapshot weighs.

## Gotchas that will cost you an afternoon

These are the short version. The full list with evidence is in the crate trackers —
mostly [`crates/yantra-core/tracker.md`](../crates/yantra-core/tracker.md) — and each
one is there because it already caught somebody out.

- **tmux:** create sessions with plain `new-session -d` and treat
  `duplicate session:` as success. `new-session -A -d` is broken when called from
  a non-TTY daemon, and `has-session || create` is a race.
- **tmux targets:** `=name` works for session-level commands but **not** as a pane
  target. Capture the `pane_id` (`%N`) at creation and address panes by that.
- **Never pipe an agent's stdout** (`claude ... | tee`). It destroys TTY detection
  and the agent silently switches to non-interactive mode. Log with `pipe-pane`.
- **`remain-on-exit on`**, always. Without it a crashed pane vanishes and "crashed"
  is indistinguishable from "finished".
- **SQLite:** set `busy_timeout` and `journal_mode = WAL` explicitly on every
  connection. Bindings default the timeout to 0, which surfaces as random
  `SQLITE_BUSY` that looks like a network fault.

## Optional: local agent skills

Rust reference skills can be installed for AI agents working in this repo:

```bash
npx skills add wshobson/agents@rust-async-patterns -y
npx skills add apollographql/skills@rust-best-practices -y
npx skills add affaan-m/everything-claude-code@rust-testing -y
```

They land in `.claude/skills/` and are **gitignored** — local tooling, not part of
the project. They are documentation only (no scripts), but skills run with full
agent permissions, so review anything you add.

## Cut a release

The owner approves each release. Then, in one PR named `Y-NNN: version X.Y.Z`:

1. Set `version` in the root `Cargo.toml`, and the six Yantra crates in `Cargo.lock`.
2. Change the current-release lines in `README.md` and the `install.sh` URLs in `docs/appliance.md`.
3. Change the `install.sh` URL in `box/payload/firstboot.sh`. The `own_box` test serves only this
   version's tag, so a stale URL fails CI (v0.13.0).
4. Move the rows the release ships from 🔵 review to ✅ done.

After the guard merges it, tag the merge commit `vX.Y.Z` and push the tag. The release workflow
builds, signs `SHA256SUMS` in its `sign` job ([ADR-0027](adr/0027-the-appliance-pulls-its-own-update.md)),
and publishes. If GitHub answers 500 on publish, rerun the failed job.
