# yantrad — working notes

**It serves, it looks, it answers, and it acts.** Y-069 made it an `axum` server, Y-070 gave it a
background read model, Y-071 put that model on the wire at `/api`, Y-108 added `POST /heartbeat`, and
Y-112, Y-116 and Y-126 gave it the writes a dashboard needs. The most useful thing you can do here is
still not write code before a milestone needs it.

Scoped to this crate; the root [`CLAUDE.md`](../../CLAUDE.md) still binds.

## What it will be — aspiration, not today

The control-plane daemon. Every client — CLI, web UI, hardware panel — talks to this and nothing
else; **no client ever talks directly to a managed machine.** It will own machine inventory,
workspace definitions, session state and placement.

[ADR-0012](../../docs/adr/0012-the-cli-and-the-daemon-are-two-callers-of-one-library.md) dates that
paragraph: it describes M6 onward. **Today the CLI does not go through the daemon**, and the ADR
records what would justify changing that — a client not on the operator's machine, state that must
not be derived twice, or a placement decision the CLI must also see.

## The bind address is the first boundary, and a passkey is the second

Q6 settled that Yantra is personal-first, so the bind address was once the whole security model
(R-22). It is still the first boundary, and it is why `listen_on` fails closed: every branch that
cannot prove an address belongs to this machine returns an error, because the only default
available is one that listens to the whole world.

**Since [ADR-0044](../../docs/adr/0044-a-write-needs-the-owners-passkey.md) every request also needs
the owner.** A tailnet address no longer proves it, because an agent account on any machine shares
that address. `write::gate` sits over the whole `/api` nest and asks `presented` who called: the
socket's peer uid (ADR-0042), a `__Host-yantra_session` cookie from a passkey sign-in, or a
`Bearer` agent token minted for one Chat turn. No cookie is a 401; a write whose `Origin` is not the
dashboard's is a 403; an agent token reaches only `write::agent_may`. `write::unchecked` is the
short list that answers with neither, and a new route belongs on it only if a caller the daemon
cannot name must reach it. The four ceremony routes are not on it: `write::owner_node` runs
ADR-0016's predicate on them with no cookie, so only the owner's own node starts a sign-in (Y-789).
Wrong codes count for each caller node, and a node holds at most 16 open ceremonies. `passkey.rs`
keeps the passkeys, the token hashes and the delegation rows in `passkeys.toml`, `0600`, and never a
token.

**A path under `/api/guest/` asks for a lease in place of the owner**
([ADR-0048](../../docs/adr/0048-a-guest-joins-a-live-session-by-link.md) decisions 3 and 5, Y-841).
`passes` sends it to `guest::admitted` before `identify`, so a passkey session and an agent token
count for nothing there. `POST /api/guest/join` is the one guest route that needs no lease, because
its code is the proof. A guest write gets the same `Origin` check, and a read-only session gets its
403 there too. `presented` never reads the guest cookie, so it passes no owner route. The section
*The routes that hold a guest* has the rest.

**A session may be read-only** (ADR-0044's note of 2026-11-24, Y-835). The build loop reads the box
with one. `POST /api/sessions/read/{name}` makes it for the owner and answers the token once, in the
body and in no cookie. `identify` names its caller `Who::Reader`. Three rules bind it:

- **The gate passes it on `write::reader_may` only**: a `GET` or a `HEAD` with no `Upgrade` header,
  on any path but `/mcp`, `/passkey…`, `/sessions/…` and `/push/key`. Everything else is a 403
  whose text starts *this session is read-only*, which the dashboard reads. The four ceremony
  routes, the two join routes and a login test with a join code skip `identify`, so `passes`
  refuses the cookie on them before they leave. `GET /api/about` still answers it.
- **`allowed` refuses it, and `reading` is the one check that passes it.** `POST
  /api/join/forget-host-key` skips `identify` in the gate and then asks `allowed`, so a handler does
  not rely on the gate. A handler that acts calls `allowed`, and only a `GET` that changes nothing
  calls `reading`. `tasks.rs` does the same with `seen`. A new `match` on `Who` does not compile
  until it decides for `Reader`.
- **Its row keeps SHA-256 of `passkey::READS` and the token, and a full row keeps SHA-256 of the
  token.** A daemon older than the field reads the row as a full session. `READS` ends in a NUL,
  which no cookie can hold, so no token matches the row there.

**A hub account may hold a delegation**
([ADR-0049](../../docs/adr/0049-the-owner-delegates-chat-threads-to-a-hub-account.md), Y-848).
`presented` passes another account on the socket as `Presented::Delegate` while a live row in
`passkeys.toml` names its uid and the account that uid resolves to. `identify` names it
`Who::Delegate`, and its caller is this machine. Three rules bind it:

- **The gate denies it by default.** `write::delegate_may` lists the `/delegated…` routes, and
  every other route and every upgrade is a 403 from `Refused::DelegateScope`. A new route is
  closed to a delegate until that list names it.
- **Every check of a caller refuses it**: `allowed`, `reading`, `allowed_socket`,
  `signed_in_socket`, `tasks.rs`'s `scoped` and `seen`, and each `match` on `Who` in `mcp.rs` and
  `passkey.rs`. A new `match` on `Who` does not compile until it decides for `Delegate`.
- **[`tests/common/routes.rs`](tests/common/routes.rs) lists every `/api` route** with who
  reaches it. A unit test in `write.rs` reads the router sources and fails on a route that the
  table does not hold, and `tests/delegation.rs` walks the table on the socket as a delegate.
  Add a route to the table in the change that adds the route.

The section *The routes that lend Chat threads* has the rest.

**The dashboard's origin is `https://<MagicDNS>:8443` unless `YANTRA_ORIGIN` names one** (ADR-0044,
amended 2026-11-12). `main.rs` reads it from `/etc/yantra/daemon.env` once at start, and
`passkey::configured_origin` accepts exactly one https origin with no path; anything else stops the
daemon. `write::dashboard_origin` is the one place both are chosen: the relying party id is its host,
the `Origin` check and the join command use it. **Changing it costs every passkey**, because a
passkey belongs to its relying party id.

**Do not add a `--bind` flag, a `--port` flag, or a config file for either.** A flag that can expose
the API is a flag someone eventually passes. The port is a constant with a test asserting it is one.

The addresses come from `inventory::Inventory::addresses`, which reports `Self` only — a peer's
address would be name resolution, which [ADR-0009](../../docs/adr/0009-machine-names-are-ssh-destinations.md)
declined.

**Test the refusal, not the bind.** A test asserting the daemon binds passes just as well when the
fallback is `0.0.0.0`. That is R-22's stated retire condition and the shape to keep.

## The refusal is the retry condition, and systemd is what waits

[`yantrad.service`](yantrad.service) sits beside this file (Y-142). At a prompt `listen_on`'s refusal
is a good error message; at boot it is a race, because `tailscaled` reports itself started when its
socket is up rather than when the netmap has arrived. So the unit is `Restart=on-failure` with a
`RestartSec` far enough apart that five refusals cannot reach systemd's ten-second start limit —
which would leave a headless box `failed` permanently — and `After=tailscaled.service`, which orders
the start and waits for no address. **Do not add an `ExecStartPre` that polls `tailscale status`**:
that is a second retry mechanism in front of one that already exists.

**It is a system unit, and `--user` with lingering lost on a measurement**: the user manager resolves
`After=` among *user* units, where `tailscaled.service` is `not-found`, so the ordering this is
written for would order against nothing. The price is paid in `ControlPath` — a system unit has no
`XDG_RUNTIME_DIR`, so `machine_at` falls back to `data_dir()` and the path is 38 bytes rather than
27, against I-28's 90.

**What no restart covers is an address that changes while the daemon is healthy**, because nothing
fails: I-58, recorded rather than fixed.

## The one write, and what it may not grow into

`POST /heartbeat` ([ADR-0013](../../docs/adr/0013-the-heartbeat-carries-only-what-placement-scores.md)
§4–§6) is the whole of it. Three rules bind anything that touches `heartbeat.rs`:

- **The response is `204` with an empty body, permanently.** A reply the agent acts on is a control
  channel, and a control channel is how `yantra-agent` stops being a reporter (R-12).
- **Identity is the source address, never a field in the body**, matched against the
  background-refreshed inventory. Do not call the LocalAPI per request, and do not add a machine name
  to the payload — a body that names its sender can name someone else's.
- **It writes to memory.** One row per machine, overwritten every beat, so a flood costs CPU and
  cannot fill a disk. `Beats` sits beside `Model` rather than inside `Snapshot`: a beat is not a look
  the daemon took and has no `Result` to carry.

**The read side of it is `GET /api/machines`**, which joins the beats onto what Tailscale said,
keyed on the node id — the one field that route still does not serve. `null` there is **never heard
from**, and it is a different state from a beat that reports zero (I-47). The daemon names none of
ADR-0013 §7's four display states: it serves the beat's age and `online`, and the page decides, because
a state named in two places is a disagreement waiting to happen (§3's argument against shipping `os`).
`sent_at` is the one field of the seven not exposed — it feeds nothing, and no consumer has asked.

R-22 is unchanged as a boundary and larger as a blast radius — anything that reaches the tailnet can
now write, and the tailnet holds a phone and a tablet. What stops that mattering is that a heartbeat
is data for a score and never a path, name or command, so nothing in it reaches ADR-0006.

## The one check it can answer and the library cannot

`GET /api/readiness` and `GET /api/machines/{name}/readiness` (Y-168) serve
[`yantra_core::doctor`](../yantra-core/src/doctor.rs) — [D2](../../docs/design/02-setup.md) §3.1's
checks per machine. **`heartbeat` is why the routes exist.** The library answers it *unknown* from
every caller it has, and that is the architecture rather than a gap: the beats are in this process
and nothing persists them (Y-044), while ADR-0012 keeps the CLI out of the daemon. So `api.rs`
substitutes the check rather than the library changing its answer — *present* with its age where a
beat has arrived, *absent* where none has since this process started, and *unknown* where the tailnet
list holds no node of that name, because the beats are keyed on the node id (I-5) and a report names
a machine the way a workspace does (ADR-0009).

**No age threshold, deliberately — and it is not free.** Any beat that arrived is *present* carrying
how long ago. Which ages mean a dead agent is ADR-0013 §7's, and this daemon names none of those
states, the same rule that keeps `/api/machines` serving an age and `online` rather than a verdict.
**What differs here is that a check is already a verdict**: `/api/machines` hands the page a number
and `State::Present` hands it a green tick, so a machine whose agent died an hour ago is *present* on
this route while the machines table beside it reads *asleep or off*. **The card reconciles it and
this route must not**: `Readiness.tsx` draws the `heartbeat` row out of the machines reading through
`reporting()`, which already owns the threshold — so the state is named once, where every other
heartbeat state is named, and nothing here parses a detail or writes 30 s down a third time beside
`yantra-agent`'s `INTERVAL` and `columns.tsx`'s `FRESH_SECONDS`. A second consumer of this route
inherits the same obligation, and a test in `dashboard.test.tsx` is what says so out loud.

**`GET /api/readiness/github` is the other check the library answers from nobody useful** (Y-175,
Y-342), and it is the same argument pointed at a different fact: the grant the work inbox reads with
is the daemon's own ([ADR-0023](../../docs/adr/0023-the-github-grant-lives-beside-the-relay.md)),
held in memory and never the terminal's. It is a route rather than a tenth check on every report,
because an answer about this machine drawn on each machine's card claims something no ssh session
asked. Two answers are *absent* and both are earned — no grant, and a grant GitHub refused with a
401 — and **everything else is *unknown*, including an unreachable GitHub**, because a GitHub that
could not be reached says nothing about the grant. It has no `failed`: a look it could not take is
already *unknown* inside the check. `doctor::github` is a pure mapper over `GET /user`'s answer, and
`refresh.rs` is what asks — on the slow clock, since it spends the owner's quota like the inbox does.
**An accepted grant stays *present* through one read that could not ask** (Y-745). The envelope then
carries the failure as `retrying`, and the second such read in a row is *unknown*.

**`GET /api/readiness/proxy` is the second check about this host** (Y-777). Caddy's admin API
answers every local account on `127.0.0.1:2019`, and an account that changes Caddy's config there
speaks to the socket as the proxy account the daemon trusts. `refresh.rs` connects to that port on
the fleet's interval, with a 2 s limit, only while `main.rs` resolved a proxy account.
`doctor::proxy_admin` maps the answer: a connection is *absent*, a refusal or no proxy account is
*present*, and a timeout or any other error is *unknown*. The journal has a warning each time the
port is found open. No dashboard screen reads the route yet. It asks that one address only, so an
admin API on another port or on `::1` is not found.
An unreachable GitHub is read again after 5 s, doubling up to the normal interval, and an answer of
any kind waits the full interval (Y-731).
The look logs each change between accepted and refused, with the login and never the token (Y-648).

**The grant itself is `GET /api/github`, and it never carries the token.** `connected`, the login,
the profile image URL, the scopes, whether a device flow is pending and `expiring` (Y-695), read from `github::Grant` in memory. `POST
/api/github/login` and `DELETE /api/github` are in `write.rs` on the gate; `GET /api/repos` is the
repository list, a class on the same slow clock, and **the search box filters it in the browser** —
a typed box polls, and a read handler never awaits the network.

**The newest release is a class too** (Y-367, [ADR-0027](../../docs/adr/0027-the-appliance-pulls-its-own-update.md) §2).
`GET /api/about` serves it as `published`, and `refresh.rs` reads it once an hour, with the grant
when there is one and anonymously when there is not. A failed read is `failed`, and the page never
draws it as *current*. **The channel decides which release** (Y-662, ADR-0027's 2026-11-10
amendment): `/etc/yantra/channel` names `stable`, read through `/releases/latest`, or `nightly`,
read off the `nightly` release's title. About serves it as `channel`. `PUT /api/update/channel` in
`write.rs`, on the gate, rewrites that one word in place and wakes the release look. It never names
a version. **The unit installs a kept nightly** (Y-803, ADR-0027's second 2026-11-12 amendment):
this account can write `nightly`, so `install.sh` checks the nightly against the nightly key, and
About serves a refusal in `update`. **It answers after the look holds the new channel's release** (Y-735), at most 20 s, because
the page reads About again on that answer. The model keeps each release with its channel, and About
serves a release looked up on another channel as `never`.

**It is a class on the refresh sweep, not a handler that runs `doctor`.** Thirteen checks over ssh per
machine is the dearest look the daemon takes, and a browser polls whether or not anyone is looking.
It runs at the same `EVERY` as the other four, and **not** because a slower loop would pay a fresh
handshake — the machines, sessions and agents sweeps hold the `ControlPersist=300` masters open on
their own, so readiness rides them at any interval. It is the same constant because Q6 left nothing
to tune and because the load is already this daemon's shape: the agents sweep runs `claude agents
--json` on every machine every 30 s, and this adds the auth gate beside it. **A successful `up`,
`down` or `resume` wakes the agents sweep at once** (Y-639), so the browser's next poll shows the
verb's result and not a reading 30 s old. **The wake looks twice**: now, and `SETTLE` (5 s) later.
`up` and `resume` return before `claude` registers, so the first look can read the agent as
unclear, and the second look corrects it.

**The daemon keeps the latest check of each machine** (Y-579). The sweep asks the machines workspaces
name and each online tailnet peer that the dashboard's `runsSessions` counts: your own Linux or
macOS machines. A Windows, shared or tagged peer gets no check, because `presentOn` divides by
this list and such a peer is never counted. Each machine asked pays fourteen checks every 30 s, on the same `ControlPersist` masters as the sessions sweep (Y-176). The
candidates come from the last machines reading, so this adds no `tailscale` call. `Snapshot::checks`
holds one report per machine with its own age. **The sweep keeps each report when that machine
answers** (Y-832), so a slow machine holds back no other report. `refresh::settle` is where a sweep
ends: it records the sweep and keeps no report again, because a second keep would start each age
again. A failed sweep drops nothing, and a machine the sweep skipped keeps its report. An
`Ok` sweep drops a name that neither it nor a successful tailnet reading holds, because the `POST`
below takes any name. Both `GET`s read `checks`, so a poll cannot turn a result into `never`. A
report carries its own `age_seconds`, because a kept result for an offline machine can be old, and
the list's envelope carries the youngest. With nothing kept the list answers from the sweep. A
machine nothing has reached is a **404**, and asking a machine per *polled* request is the thing
this shape refuses. It is memory, so a restart empties it and the next sweep fills it again (Y-044).

**A sweep starts 30 s after the last start, or when the last sweep ends if it took longer**
(Y-832). `doctor::PROBE_LIMIT` ends each command after the login at 10 s, and the login has
`REACH_LIMIT`, 20 s. A machine that answers only its login ends its check at most 30 s later, so
that sweep takes at most 50 s. A report is then at most that old plus the time of its own check, which
is under 60 s for a machine that answers in its usual 2 to 3 s. The limit is for each command, so
a probe that sends several slow commands can take longer.

**A command that hangs is one process on its machine, not one for each sweep** (Y-832). The limit
ends the wait and not the far command (I-27). `Ssh::exec_within` keeps the local `ssh` until the far
command ends, and does not send that command to that machine again before then. Its check reads
*unknown* and says the command was not sent. A pressed Check that asks at the same moment as a
sweep can start a second one, and no more. While three commands of one machine are past the
limit, that machine is sent no more, so a sweep and a pressed Check stay within sshd's default
`MaxSessions` of 10. The list is memory. A restart of the daemon, or a connection that drops,
forgets a command that still runs there, and the next sweep can start it once more.

**The hub is checked at start, before the first sweep** (Y-830). New session hides a hub with no
report. So `look_at_hub` runs before each sweep and asks the hub alone when `checks` holds nothing
for it. Since Y-832 the sweep keeps the hub's report when the hub answers, so this look gains
little, and it stays. The hub is the node that holds a
bound address, and the rule is `runsSessions` without `online`, as the web's is. The update unit
ends in a restart, so an update takes the same path. The first readiness look waits for the first
machines reading, at most 10 s, so the first sweep also knows the tailnet peers. Until the hub's
report lands, `GET /api/readiness` says `never`, and New session draws the hub's chip as *checking*.

**`POST /api/machines/{name}/readiness` is where a person may ask anyway** (Y-197,
[ADR-0019](../../docs/adr/0019-a-probe-that-asks-a-machine-is-a-post.md)): someone who has just
installed `tmux` by hand needs the answer before the next sweep, and the `GET` beside it can only
serve one up to 30 s old. It lives in [`write.rs`](src/write.rs) with the probe, on the same
authoriser, and it answers the sweep's own envelope at `age_seconds: 0` so the page needs no second
type, and it keeps the report before it answers. **It takes any machine name and there is no 404** — ADR-0009 leaves this daemon no register of
ssh destinations to refuse one against, and a name nothing answers to is fourteen *unknown* checks like
any other machine that did not answer, because `doctor::machine` cannot fail (R-23). It costs a full
`ConnectTimeout` when the machine is asleep. **Nothing stops a client polling it** — ADR-0019 says so
of itself, and debounce belongs in the browser.

**A failed check ends fast and speaks plainly** (Y-585). A Tailscale SSH `check` rule stops at its
banner, and `REACH_LIMIT` bounds any other held login at 20 s. Each check carries `took_ms` where a
step ran. `sessions.rs` and `status.rs` send every error as `reached: no`, and only an error that
starts with `ssh::Error::Transport`'s words is an ssh failure. The web reads that prefix in one place
(`answerFailure`), and a `sessions.rs` test pins it. A tmux or local failure is never called an ssh or
key failure: it reads *could not list the sessions*, with its text behind *The full error*. On the
machine page an ssh sessions error decides the verdict only where readiness holds nothing, because the
sweep skips a machine no workspace names. Sessions then shows the title Readiness shows. An empty list
claims a tmux listing only where the verdict read tmux, because `sessions.rs` answers an empty list for
a machine with no tmux. Readiness, Sessions, the session page, Fleet, Machines, Setup and Add a device
each give a plain cause and next step, and ssh's own words sit behind *What ssh said*. Two readings
taken at different times can still differ for one sweep.

## The one thing it sends, and the two rules that keep it useful

`notify.rs` runs off the **agents** loop in `refresh.rs` and adds no poll, no ssh and no timer: two
consecutive readings are its whole input, and [`yantra_core::notify`](../yantra-core/src/notify.rs)
holds what a difference between them means. `Verdict` is the vocabulary — `AwaitingTrust` above all
(I-49), then a `Running` that stopped being one — and **never a telemetry threshold**, which
ADR-0013's non-goals rule out against this milestone by name.

Four rules bind anything that touches it:

- **The first look after a start says nothing.** Nothing is persisted, so a fresh daemon has no
  previous state — and a `None` read as *everything just changed* mails a report about every session
  on the fleet at every reboot. **A restart is therefore a hole**, recorded as I-58's neighbour in
  [`tracker.md`](tracker.md) rather than fixed.
- **A failed send drops that notification.** No queue, no retry, no replay. A queue is state on a box
  whose whole point is that it holds none, and `yantra-agent`'s `Log` is the precedent for the
  logging too: the first failure out loud, the rest swallowed until one lands.
- **A look that failed tells nobody anything.** An unknown fleet is not a changed one, and the same
  rule one level down is why a machine that could not be asked *keeps* the verdicts it had rather
  than reading as gone — otherwise a laptop that sleeps announces itself every night and then hides
  the crash it wakes up with.
- **The reading is in the model before anything is sent**, and the whole pass has a budget well under
  the refresh interval. A notifier that makes a browser wait on a relay is worse than one that drops.

**The body names the workspace and a phase-worded detail and nothing else**, and the `Title`
header is the phase's fixed headline (Y-451). A failed run's detail is the fixed string *The agent run
failed.*, and the body is cut at 160 characters. The event log keeps the full verdict. `Notification`
has no field for a machine or a repo, so widening what a public relay is told is an edit here. The
destination is a `Relay`, whose `Debug` is hand-written because both halves of it are secrets — the
token by §B4 and Q5, and the topic because on ntfy.sh the topic *is* the password. No error below it
carries either, which is why a failure that could quote the URL back is reported by kind instead.
A chat push names its thread by the store's title, never by its id, and its `Click` header links to the thread (Y-669).

**Q16 was answered wider than it was asked** (Y-147): the relay is a general publish channel and this
notifier is only its first caller, so a body is whatever the caller passed and Yantra composes
nothing into it. What binds this crate is unchanged — the fleet notification is still a workspace and
a verdict — and what changed is that this is now one caller's choice rather than the channel's limit.

**The relay comes from the environment**: `YANTRA_NTFY_URL` and `YANTRA_NTFY_TOKEN`, read once in
`main.rs` and handed to `refresh::spawn`. An absent URL is a daemon with no relay and is **not** a
refusal to start — it is every deployment but the appliance, and it is the one this crate's tests
run. The token is never a workspace field, never written to disk, never logged and never served,
which is ADR-0013 §4's rule for `YANTRA_DAEMON` applied to the first byte that leaves the tailnet.
The startup line saying which of the two it got is there because a unit's environment is not the
shell's, and a headless box has only the journal to say so. **No process the daemon starts receives
`YANTRA_GITHUB_TOKEN`, `YANTRA_NTFY_TOKEN`, `YANTRA_NTFY_URL` or `YANTRA_VAPID_KEY`** (Y-647): every spawn removes
`yantra_core::SECRETS`, and [`tests/secrets.rs`](tests/secrets.rs) reads a real child's environment
to prove it.

**The relay is settable now, and the read above is unchanged** —
[ADR-0021](../../docs/adr/0021-the-relay-is-written-to-an-environment-file.md), Y-199. `/settings`
and `yantra relay` write `/etc/yantra/daemon.env`; the unit reads it with `EnvironmentFile=`; this
process still takes both values out of its environment once, in `main.rs`. So a relay written now
reaches the daemon at its **next start**, and both surfaces say so rather than implying it is live.
That ADR bends §B4 and Y-044 on purpose and says what the exposure is; read it before moving either
value anywhere else. **The token is still never logged and never served** — no route reads the file
back, and `tracing` names the caller and never the topic. `GET /api/about` says only whether this
process started with a relay, as `relay: bool` (Y-388), so the setup checklist can tell a relay the
daemon uses from one saved for its next start.

**Nothing is pushed to a device that is being looked at** (D3 §13, Y-829,
[ADR-0047](../../docs/adr/0047-the-dashboard-gets-web-push.md) decision 6). `notify::Viewers` holds
when any dashboard last beaconed, and when each device that named its push endpoint did.
`POST /api/viewing` writes it, and `refresh` hands the notifier a `notify::Watched`. Web Push skips
only the devices that beaconed inside the window, so a laptop tab does not silence the phone. The
relay skips a look that any dashboard watched, because the daemon cannot tell which device a relay
reaches. A beacon with no body quiets the relay only. The map keeps at most 16 endpoints of at most
2048 bytes, and it never logs one. **The diff still runs when it is suppressed**: what a watched look
produced is dropped rather than held, so closing the tab does not deliver a backlog of things the
page already showed. It is in memory and a restart forgets it, which is Y-044 exactly as written —
that state is not the exception ADR-0021 carved.

**The PR watch is the second caller of the relay** (Y-494, [`watch.rs`](src/watch.rs)). It runs on
its own task in `refresh.rs` and keeps the agents notifier's rules through the shared `notify::Teller`:
remembered first, not pushed to a device that is being looked at, one 5 s budget, no retry, and the
quiet `Log`. Its notes are *Check failed*, *Checks passed* and *PR reviewed*. The body is
`{workspace}: PR #{n} …`, cut at 160 characters, with no repo, no check output and no review text.
**Its reads are conditional**: each sends the last `ETag` back as `If-None-Match`, so an unchanged PR
costs GitHub no quota, and a 304 reuses what the watch already holds.

**Every message also goes to the installed dashboards by Web Push** (Y-825,
[ADR-0047](../../docs/adr/0047-the-dashboard-gets-web-push.md), [`push.rs`](src/push.rs)).
`notify::told` is the one send: `Push::send` to every device in the store and, at the same time,
the relay when one is set. The agents notifier, the PR watch, the chat's waits and the rooms' pauses all call it, and
each keeps its own rules. The agents notifier and the PR watch leave out the devices that are being
looked at; the chat's waits and the rooms' pauses do not read the beacon. The payload is `{title, body, url}`, where `url` is `Message::path`, a path
in the dashboard. Four rules bind `push.rs`:

- **The crypto is composed here, and RFC 8291's example is the test.** No published Web Push crate
  passes `cargo deny` (the module's header says why), so `encrypt` and `Key::authorization` use
  `p256`, `hkdf`, `aes-gcm` and `sha2`, which `webauthn-rs` already brings. Do not add an `ignore`
  to `deny.toml` to swap in a crate.
- **The key is made once, on the first `GET /api/push/key`, and written before it is used.**
  `Push::public_key` takes `Fleet::env`, and `notify::write_vapid` takes the `flock`. A key that
  cannot be written is a 500 and is not kept. A new key removes every stored device.
- **The endpoint is never logged and never in an error.** It is a capability URL. A failure names
  a status or a kind, as the relay's does.
- **A 404 or a 410 from a push service removes the device.** Any other failure drops the push.

**The four routes have no CLI verb**: `GET /api/push/key`, `POST` and `DELETE
/api/push/subscriptions` and `POST /api/push/test`. A browser's push manager makes a subscription
for that browser, so a terminal has none to give, as with `POST /api/viewing`. Each calls
`allowed()`, so an agent token is 403 and no session is 401. No route reads the list back.

## The PR watch

The appliance watches each thread's open PR, so a check that fails while the laptop sleeps still
reaches the phone ([M16](../../docs/plans/m16-the-coding-loop.md) §3.6).

- **It keeps nothing on disk.** `Fleet::pulls` is memory, and ADR-0034 decision 3 is why: the PR is
  derived from the thread's upstream. At start, `watch::discover` rebuilds it, on the `ATTENTION`
  clock, from `thread::open_pulls` for every workspace. `pr open` adds the PR it answered at once.
- **The first look at a PR the start-up rebuild found says nothing.** It records a baseline, as
  the agents notifier does, so a restart does not repeat what was said before it. A PR added after
  that pass, by `pr open` or a later discover pass, starts with nothing told, so a check that ended
  before its first look is still said. A pass that could not reach GitHub does not end the
  rebuild, so the next pass is still the baseline (Y-731).
- **A failed look tells nobody anything.** Discovery removes nothing when a machine is asleep. A PR
  leaves the watch when it merges, when it closes, or after eight failed looks in a row, as T3 Code's
  does; discovery adds an open one back.
- **No grant, no look.** Both tasks read the grant at each pass and do nothing without one.

## It serves the dashboard, from a directory — and, for M7 only, from inside itself

`YANTRA_WEB` names a directory of **built** assets and `web.rs` serves it as the router's fallback,
so `/api`, `/healthz` and `/heartbeat` keep winning and everything else is the app. Unknown paths get
`index.html` rather than a 404, which is what makes a deep link work.

**Every answer carries the security headers** (Y-785, F-09 of the 2026-11-12 audit). `main.rs`'s
`secured` is the last layer on `app`, so it covers the routes, the gate's refusals, the JSON 404 and
the dashboard. It sends a `Content-Security-Policy`, `X-Content-Type-Options: nosniff`,
`X-Frame-Options: DENY`, `Referrer-Policy: same-origin` and `Cross-Origin-Opener-Policy: same-origin`.
It sends `Cache-Control: no-store` on `/api` and under it. The policy is
[`src/web/policy.txt`](src/web/policy.txt). `web::policy` adds the https origin About serves to
`connect-src`, the file's last directive, because the plain page asks that origin for `/healthz`
before it moves there. The layer fails closed: `web::policy` leaves out an origin that would add a
source or a directive, or that no header value holds, and still sends the policy.
`web/vite.config.ts` reads the same file, so the e2e suite runs every screen under the policy.

- **`Referrer-Policy` is `same-origin`, and not the audit's `no-referrer`.** `same-origin` sends no
  `Referer` to another origin. `no-referrer` makes a browser send `Origin: null` on some same-origin
  writes, and the gate refuses that.
- **`index.html` has no inline script.** `script-src` names no hash, so an inline script does not
  run. The theme script is `web/public/theme.js`, and `themeColor.test.ts` fails on an inline one.
- **Do not add `upgrade-insecure-requests`.** The plain page on `:7717` would stop working. The
  build has no eval and no wasm, so the policy has no `unsafe-eval`.

**Both halves answer `Accept-Encoding: gzip` with a file gzipped at build time** (Y-357).
`npm run build` writes a `.gz` beside every `.js`, `.css`, `.svg` and `.html` in `dist`; the directory half
reads it through `ServeDir::precompressed_gzip`, and the embedded half carries both files and picks
between them. **Do not add a `CompressionLayer`** — it would spend the appliance's CPU compressing
the same bytes on every request. A client that does not ask, and a file with no `.gz`, both get the
file itself.

**The embedded half answers a conditional request** (Y-372). Every answer carries an `ETag` that
hashes the bytes sent and `Vary: accept-encoding`. Files under `assets/` are `immutable`, because
Vite names them by content hash; everything else is `no-cache`, so the browser revalidates. A
matching `If-None-Match` gets a `304` with no body, compared weakly as `ServeDir` does. Before
Y-372 every open on the appliance cost the whole first load ([R16](../../docs/research/16-what-the-first-load-costs-a-phone.md) §3).

**A miss under `/api` is the one path that does not reach it** (Y-169, I-64). A nested router with no
fallback of its own hands the miss to the outer one, so an absent API route used to answer
`200 text/html` — indistinguishable from a served page. `api::router` therefore carries a fallback of
its own: a **JSON 404** in the `{"error": …}` shape every other error on this seam uses. The whole
tree is composed in `main.rs`'s `app`, apart from `serve`, so a test can drive both halves at once.

**The default build embeds nothing, and R-24 is why**: a build that wants `web/dist` unconditionally
makes every `fmt`, `clippy`, `test` and musl cross-build job depend on npm. Y-140 added the other
half for the appliance that wanted one file to copy, and every part of its shape exists to keep that
sentence true. The `embed-dashboard` feature is **absent from `default`**, `include_dir` is an
**optional** dependency, and [`web/embedded.rs`](src/web/embedded.rs) is behind a `#[cfg]` — so a
default build neither reads `web/dist` nor compiles the macro that would.

**Nothing in `just check` or `just ci` may turn it on, and `--all-features` is the specific thing
that must never appear.** `just lint` and `just test` do not pass it today, and one added later for
tidiness would put npm on clippy, on the test job and on the cross-build at once, silently.
**`just no-node` is that omission made into a red build**: it is part of `check`, it greps every
recipe the Rust gate would run and `ci.yml` itself, and it fails if `include_dir` ever reaches the
default dependency graph. The one job that *does* build with the feature is
[`.github/workflows/embed.yml`](../../.github/workflows/embed.yml) — a workflow of its own, because
`ci.yml` has no path filter and a Node step there runs on every Rust pull request.

**`YANTRA_WEB` wins over the embedded copy, and a set-but-wrong one still refuses.** That is Y-140's
one real decision and it is about which of the two may be silently wrong: the embedded dashboard is
fixed at build time and has nothing to mistype, while the variable is typed by a person at deploy
time. Falling back would leave someone editing the directory they pointed at while a stale copy
ignored them — R-23's confident lie, which is what the refusal exists to prevent.

Three failure shapes, deliberately different. **Unset** is a normal deployment — the API serves alone
and `/` says so *and says how*, or serves the embedded copy when the binary was built with one.
**Set but wrong** refuses at startup, because a `ServeDir` over a missing directory answers 404 to
everything, and that reads as a broken dashboard rather than a typo in one environment variable.
**Right at startup and gone afterwards** is the same 404 that the startup refusal exists to prevent,
arriving too late for it: M6's acceptance run had `YANTRA_WEB` pointing into a git worktree that was
then deleted, and the daemon went on answering `/` with an empty 404 and said nothing. It is now a
**`503` naming the path and saying how**, plus a log line said once and another when the directory
comes back. **Do not make it an exit** — the API, the heartbeat and the terminal socket are still
serving, and a daemon that dies because a directory vanished is worse than one that reports it. The
check hangs off the 404 path rather than the request path, because while the directory is there the
SPA fallback means almost nothing 404s. **The embedded half cannot have this failure**: its files are
a table the compiler built.

One thing the tests record because it is not obvious: a path that climbs out of the root answers
**200 with the app**, not 403 or 404. `ServeDir` refuses the climb and the SPA fallback then treats
the path as one the app routes, so a traversal attempt and a deep link are indistinguishable by
status. Assert on the body. **The embedded half answers it identically**, and its tests say so —
there the climb needs no guard at all, because a lookup in a table the compiler built has no
directory to walk.

## The routes that act

`POST /api/workspaces`, `PATCH /api/workspaces/{name}`,
`POST /api/workspaces/{name}/{up,down,resume,tokens,logs,repair,threads,threads/new,mentions,commands}`,
`POST /api/workspaces/{name}/threads/{thread}/{message,commit,push,pr,pending,merge,terminal}`,
`DELETE /api/workspaces/{name}/threads/{thread}`, `POST /api/relay`,
`GET /api/workspaces/{name}/threads` (Y-649: each held thread's `{id, state, since}`, read from memory, no ssh),
`POST /api/machines/{machine}/clone`, `POST /api/machines/{machine}/install`, `POST /api/github/login`,
`DELETE /api/github`, `POST`/`DELETE /api/github/client-id`, `POST /api/rooms`,
`PATCH`/`DELETE /api/rooms/{room}`, `POST /api/rooms/{room}/resume`,
`POST /api/rooms/{room}/messages`, `PUT /api/layout`, `POST /api/join/forget-host-key` and
`POST /api/update` — **the CLI's own
verbs and nothing more**, being `yantra new`, `edit`, `up`, `down`, `resume`, `tokens`, `logs`,
`repair`, `chat ls`, `chat new` (Y-488), `chat terminal` (Y-498), `commit --draft`, `commit`, `push` (Y-492), `pr open` (Y-449), `pr merge`, `chat rm` (Y-496), `relay`, `clone`, `install`, `github login`, `github logout`, `github client-id` (Y-393),
`room resume` (Y-534), `room post` (Y-536), `room new`, `room edit`, `room rm` (Y-550), `layout set` (Y-515),
`forget-host-key` (Y-621) and `update` (Y-368). The daemon may do
what `yantra` can already do, which is what stops it growing a richer API the CLI cannot reach. A new
verb here starts in the CLI, and `yantra relay` was written before this route was.

**`PUT /api/layout` replaces the dashboard layout** (Y-515,
[ADR-0036](../../docs/adr/0036-the-dashboard-layout-syncs-through-the-daemon.md)), in
`~/.config/yantra/dashboard.json` through [`layout`](../yantra-core/src/layout.rs). The body names
the `rev` it read. A different `rev` on disk is **409** with the current layout as JSON, a bad shape
is **400**, and a file that cannot be written is **500**. The save goes to `dashboard.json.tmp` and is
renamed over the file, at the next `rev`. A lock makes the read, the compare and the write one step.
`GET /api/layout` is a read and is not gated; no file is the default at `rev` 0, and a file that is
not a layout is logged and read as the default. [`tests/layout.rs`](tests/layout.rs) is the proof.

**`install` answers before its work is done too** (Y-386,
[ADR-0028](../../docs/adr/0028-yantra-installs-the-bare-minimum-on-a-machine.md) §4). It answers
`202` with no body and runs [`install.rs`](../yantra-core/src/install.rs) in a task the daemon owns.
`?mic=true` adds the microphone ([ADR-0031](../../docs/adr/0031-the-microphone-reaches-a-machine-as-a-virtual-source.md),
Y-417), read from the URI as `force` is; a `POST` with no query installs the basics alone.
Yantra stops waiting after 15 minutes, and the event then says the install may still be running:
dropping the future kills only the local `ssh` (I-27). The result is an `installed` or
`install_stopped` event in the ring, whose `commands` carries each command left for a person
verbatim, and then the readiness sweep runs early. **The name is checked before anything
else**: dot-separated labels of letters, digits and `-`, none starting with `-`, at most 253
characters, which is PR #302's label rule with dots allowed. A name outside it is a `400` and
nothing is spawned, because the name reaches `ssh`'s argv. **One install per machine at a time**,
keyed on the lowercased name: a second `POST` while one runs is a `409`, and a drop guard gives the machine
back on every path out of the task. It is not a tmux session, because `tmux` can be the thing being
installed.

**`update` asks and does nothing else** ([ADR-0027](../../docs/adr/0027-the-appliance-pulls-its-own-update.md)
§3, Y-368). It creates the empty file `/home/yantra/yantra-update.requested` and answers `202` with no
body. `yantra-update.path` sees it and starts `yantra-update.service`, which runs as root, installs
the current release and restarts this process. **The daemon fetches nothing and names no version**:
the account it runs as may ask for *the current release* and nothing else. A box with no
`/usr/local/bin/yantra-update` — one `just appliance-install` set up — is a `409` naming `install.sh`.
The paths are `Facts` fields, so a test names a scratch directory. `tests/update.rs` is the proof that
a restart leaves the far tmux session running and the terminal socket reconnects.

**`GET /api/about` reads how far the unit has got** (Y-612). This account cannot read the root unit's
journal, so `install.sh` writes its step and its stderr to `/run/yantra-update`, the unit's
`RuntimeDirectory`, and downloads the archive there. `about` reads that directory with
`update::progress` on a blocking thread (I-13) and answers `update`: `null`, or the step with the
bytes received, or `failed` with the unit's last 20 stderr lines. It still fetches nothing and
applies nothing. A file it cannot read is `null` and a warning in the journal.

**`POST /api/join` is `yantra ssh-identity --machine <m> --user <u>` with the machine taken from the
caller** ([ADR-0029](../../docs/adr/0029-a-machine-joins-itself.md), Y-387). The body is `{user}`
under `deny_unknown_fields`, so a `machine` field is a `422`: the name comes from `whois` joined to
the tailnet list on the stable id (I-5, I-52), and a machine can only join itself. A config that
already names the machine is left alone and answers `kept: true`. **`logs_in_as` is what `ssh -G`
resolves**, and the owner ruled the page must say when it is not `user` — a kept block, or an
owner's `Host *` above the new one, wins. The route adds a `joined` event that says the same, and
spawns a readiness re-check that records only a refused reach. **One join at a time**:
`Fleet::joins` is held around the key-making and the append, because two first fetches would
both run `ssh-keygen` on one path. **`POST /api/join/forget-host-key` is `yantra forget-host-key`
for the caller** (Y-621). It names the machine as `/api/join` does, so a machine forgets only its own
line, and it answers `{machine, removed}`. `join.sh` calls it after `tailscale set --ssh=false`,
because sshd's host key is not Tailscale SSH's. It holds `Fleet::joins` too, and it adds no field to
`/api/join`'s body. **The script's login test sends the code too**, in `X-Yantra-Join-Code` on
`POST /api/machines/{machine}/readiness`: the `/api` gate lets that request through, and the
handler accepts the code only for the machine it joined (ADR-0044 decision 13). **`GET /join` sits beside
`/healthz`, not under `/api`**, because `curl …/join | sh` is what a person types. It is
`yantra join-script`, authorised like a write, and **the one `GET` that may make the key** — the
owner ruled that generation is Yantra's and happens on first use. **On the socket another account
may join itself** ([ADR-0042](../../docs/adr/0042-the-proxy-hop-is-proved-by-the-kernel.md) §3): the
two join routes call `joining`, which admits that account for `GET /join` and for a `POST /api/join`
whose `user` is its own name. Every other route refuses it. A script fetched on the socket by an
account other than root carries the socket's path, and `join.sh` sends its daemon calls there. uid 0
is the `serve` hop, so its script names no socket: the machine that runs it is another one. The login
test and `forget-host-key` call `allowed`, so that other account gets a 403 on them, and `join.sh`
says the test did not run and points at the dashboard's Check.

**`clone` is one of the writes that answer before their work is done** (Y-344). `git clone` runs as the
startup command of a tmux session on the machine and the route answers `202` with the session's name;
nothing awaits the clone, progress is that session's terminal socket (ADR-0022) and completion is the
probe. Both values are checked in [`clone.rs`](../yantra-core/src/clone.rs) before ssh, and a URL
carrying a credential is refused: it would sit in the pane's start command for as long as the session
lives (ADR-0023 §4). **The clone record is written when `git clone` exits 0, and never when it starts**
(Y-782): a clone that git refused leaves the folder as it was, and a record of it binds every later
thread to a repository the folder does not hold. A task the daemon owns follows the pane after the
`202`. A restart or a clone longer than an hour leaves no record, and those threads take `origin`.

**`GET /api/notifications` and the ring behind it are
[ADR-0025](../../docs/adr/0025-the-daemon-remembers-what-it-pushed.md)** (Y-343), proposed rather than
accepted: [`events.rs`](src/events.rs) holds the last 50 events in memory, `notify.rs` fills it before
any send and whether or not a relay exists, the machines sweep adds `unreachable`, and `POST
/api/relay` adds `relay-test`. A restart empties it, and that is what the route says.

**`github login` is the other write that answers before it is done** (Y-342, ADR-0023 §3). It
answers the code to type at github.com and polls in a task the daemon owns, because the person is on
their phone and nothing here should wait on them; the grant is live in memory the moment GitHub
returns it, and the line in `/etc/yantra/daemon.env` is for the next start. **One flow at a time**:
a second `POST` while a code is waiting is a `409`, since two would race for one file. A daemon with
no `YANTRA_GITHUB_CLIENT_ID` is a `500` naming it — this deployment's own fault — and a GitHub that
refused or could not be reached is a `502`.

**`github client-id` is not live the way `github login` is** (Y-393): `client_id()` rereads the
process environment on every call, and nothing here holds an override in memory, so a value this
writes reaches a sign-in only once systemd restarts the unit and hands it a new one — the relay's
rule (ADR-0021 decision 3), not the token's. The id itself is not a secret (ADR-0023), so
`GET /api/github` says which one is in use rather than hiding it. A value outside the conservative
charset [`yantra_core::github::valid_client_id`] holds is a `400` naming the rule.

**`Fleet::env` is the lock around every write to `/etc/yantra/daemon.env`**, added when review found
that `relay`, `logout`, `set_client_id`, `clear_client_id` and `github::sign_in`'s own write are five
places in this daemon that all reach it, plus the CLI verbs in another process. `notify::rewrite`'s
own `flock` — one file handle, held from the read to the write — is what makes the read-modify-write
itself safe against the CLI; `Fleet::env` is what stops that turning into several tokio workers
blocked on the same syscall, since a task already waiting on it `await`s instead. Any new writer of
this file must take both: the daemon's `Mutex` for its own workers, and `rewrite`'s `flock` for the
one it does not control. `Push::public_key` is the sixth writer, and it takes both (ADR-0047).

**`POST /api/viewing` is a write with no verb behind it**, and it is not an exception to that
rule so much as a thing a keyboard cannot mean: it says *a browser is showing this page now* (D3
§13), which no CLI can say truthfully. It is authorised like the rest because it silences
notifications.

**`GET /api/here` is the second, for the same reason.** It names the tailnet machine the request came
from (Y-589). A terminal already runs on the machine it would name, so a CLI verb would answer a
question nobody asks.

**`POST /api/carry` and `POST /api/carry/{id}` are the third** (Y-652). A dashboard on `:7717` hands
its browser keys, drafts among them, to itself on `:8443`, because the two origins share no storage.
[`carry.rs`](src/carry.rs) holds at most 8 slots of 5 minutes in `Fleet`. A take leaves the slot until it expires, because
`:7717` has already removed its copy and a lost answer must not lose the drafts. Nothing reaches a disk or a log, because a draft is the owner's words.

Authorisation is [ADR-0016](../../docs/adr/0016-the-dashboard-writes-and-tailscale-identity-authorises-it.md):
the caller's address is resolved **live** through `whois`, and anything that is not this owner's own
untagged node is refused. *Which* address that is, is ADR-0042's — see the proxy section below.
Three rules that are easy to get subtly wrong:

- **A `tailscale` that cannot answer is `503`, never `403`.** Nothing was decided about the caller,
  and blaming them is a lie about which thing broke.
- **Tags are checked even when the owner matches.** A tagged node *is* owned by the tailnet, so the
  user check alone would let a CI runner through.
- **Identity never comes from the body**, for ADR-0013 §5's reason: a body that names its sender can
  name someone else.

`POST /api/workspaces` is the odd one: it touches no machine, and its interesting failure is a name
already taken, which is **`409`** rather than `400`. The caller asked for something reasonable that
the world already answers, and telling them to fix their request would send them looking for a
mistake they did not make.

**`PATCH` is the one that refuses**, and the refusal is [`edit.rs`](../yantra-core/src/edit.rs)'s
rather than a guard added here (Y-126). Moving `machine` while a tmux session is open on the machine
being left is **`409`**: the session would stay where nothing looks for it and every later verb would
report it as absent (I-30), and `yantra down` is what clears it. A machine that could not be asked is
**`503`** — R-23's shape, and the same reason a `tailscale` that cannot answer is not a `403`.
**Absent and `null` are different on this route**: `"startup": null` clears the command and no
`startup` key leaves it alone, which serde folds together unless the field is read into an
`Option<Option<_>>` by hand — getting that wrong is how a `PATCH` blanks a field nobody named. A body
naming no field is a `400`, exactly as `yantra edit` with no flags is a usage error.

**`up`, `down` and `resume` name every variant they can refuse with, and none of them has a
wildcard** (Y-135). Before this each mapped a workspace error and sent *everything else* to `500`, so
a state the daemon had correctly identified reached the dashboard as *the verb ran and failed*: an
agent holding at claude's trust dialog (I-49), and — far commoner — one that cannot read the macOS
login keychain (I-44). The rule the mappers apply is the one `from_create` and `from_edit` already
wrote down. **`409`** is a refusal about state: the world already answers and a person changes that
answer, which covers the trust dialog, an agent whose credential the gate did not find, a session
opened as a shell, a workspace that runs something of its own, a `repo` the machine does not have,
and — since Y-151 — a macOS machine with **no tmux server** that
[ADR-0018](../../docs/adr/0018-the-tmux-server-carries-the-macos-login-session.md) §1 lets Yantra
start. Since Y-632 that means no one is logged in at its screen, and a person fixes it by logging in. **`503`** is
nothing decided at all — ssh, tmux, terminfo, a status that could not be read, and a `resume` whose
two sources disagree (R-23). **`500`** is left for what is genuinely this daemon's: no state
directory, and a session id it could not generate. **Adding a variant to `up::Error`,
`down::Error`, `resume::Error`, `agent::Error` or `status::Error` will not compile until it is given
one of the three**, which is the whole point of the shape.

**A workspace written this way is not in the read model yet.** `refresh.rs` looks every 30 s, so
`GET /api/workspaces` keeps answering without it for up to that long — measured at 15 s on the first
try. The `201` and the `PATCH`'s `200` carry the whole workspace back for exactly this reason: a
client that re-reads the list to find what it just wrote will draw what was there before.

**`tokens` is the one that writes nothing** (Y-199). It is here because it asks a machine on demand
and nowhere else fits — ADR-0019 again. Two properties of the answer are the library's and must not
be flattened here: [`tokens.rs`](../yantra-core/src/tokens.rs) sums on the far machine and ships
**numbers rather than records**, so `Spend` has no field a conversation could arrive in (Y-181); and
[`price.rs`](../yantra-core/src/price.rs)'s `AS_OF` travels beside the figure, because a table
written into a binary reports wrong money the day a rate changes. **An unpriced model is `null` and
never `0`**, a fast-mode session withholds every dollar and keeps every token, and a session that
has spent nothing has no figure at all. `render_tokens` in the CLI is the list to check against.

**`logs` opens the same file and writes nothing either** (Y-307,
[D5](../../docs/archive/design/05-workspace-page.md) §9). It is a `POST` for the reason `tokens` is, it sits
on the same authoriser and it shares `from_logs` — so the **two empty cases are `409`** and a machine
that could not be asked is `503` carrying the ssh chain, which names the machine and what ssh said.
The body is `{lines, before}` and both are optional; no body is the first fifty **records**, which
measured as forty-one turns. The projection is the library's: who spoke, when, the text, and one
`Call { name, target }` per tool. **The tool results never cross the wire** (I-46), and the target is
capped on the far side, so widening either is an edit to
[`logs.rs`](../yantra-core/src/logs.rs) rather than to this route.

**`threads` lists a workspace's chat threads, and `threads/new` opens one from an issue** (Y-488,
[ADR-0034](../../docs/adr/0034-the-coding-loop-writes-to-github.md)). Both sit in the `remembered`
router, because both read the grant in `fleet.github`. The M16 plan says `GET …/threads`, but the
list awaits ssh (`git worktree list`) and one GitHub read per thread with an upstream. A person asks
for it and nothing polls it, so it is a `POST`, as `logs` is
([ADR-0019](../../docs/adr/0019-a-probe-that-asks-a-machine-is-a-post.md)). Each thread carries
its issue and a `pr` whose `state` is `none`, `open`, `closed`, `merged` or `unknown`; `unknown`
says why. With no grant the list still answers. `threads/new` takes `{issue}` as `owner/repo#n`.
A bad issue is `400`, an issue GitHub does not have is `404`, no grant is `409` naming
`yantra github login`, GitHub's own failure is `502`, and a machine that could not be asked is
`503`, as in `from_logs`. The issue's title and body are never logged (ADR-0034 decision 4); the log
says `threads {name} for {node}` and `thread new {name} for {node}`.

**`mentions` is what the Chat composer offers after `@` and `$`** (Y-562). A terminal cannot mean
it, so it has no CLI verb. The body is `{harness, thread?}`, with no other field. The answer is
`{files, truncated, skills}`: git's tracked and untracked files, cut at 5000, and each skill's
`{name, description, scope, mention}`. The skill roots per harness are in
[`mention.rs`](../yantra-core/src/mention.rs). An unknown harness is `400`. A directory that is not a
repository and an unknown thread are `409`. A machine that could not be asked is `503`.

**`commands` is what the Chat composer offers after `/`** (Y-563). It takes the same body as
`mentions` and answers `{commands}`, each `{name, description, hint?}`. For Claude it asks the machine
([`command.rs`](../yantra-core/src/command.rs)). An ACP harness is answered `{commands: []}` at once,
because its agent sends its list on the chat socket as `thread.commands.updated`. An unknown harness
is `400`. A directory that is not a repository, an unknown thread and a machine with no claude are
`409`. A machine that could not be asked is `503`.

**`message`, `commit` and `push` are `yantra commit --draft`, `commit` and `push`** (Y-492,
[ADR-0034](../../docs/adr/0034-the-coding-loop-writes-to-github.md) decisions 2 and 5). They sit in
the `remembered` router for the chat registry: a turn or a revert in the thread is `409` (Y-544).
None reads the grant: git on the machine commits and pushes with the machine's own identity and
credential. `message` answers `{message}`, which `claude -p` wrote there.
`commit` takes `{message?}` and answers `{commit, subject}`; with no message it drafts one first,
and an empty one is `400`.
`push` answers `{remote, branch}`, the remote's name and never its URL. A thread the workspace
does not have is `404`; no git identity, nothing to commit, no `origin` and a refused push are
`409`, and so is a Mac with no tmux server; a `claude` that could not answer is `502`; ssh and tmux
are `503`; five minutes on the machine is `504`; any other git failure is `500`. `from_commit` has
no wildcard (Y-135). The log names the workspace, the thread and the caller, and never the message
or the diff (Q5). A refusal is `Refused::Unlogged`, logged by its status alone, because its text can
hold hook output.

**`pr` is `yantra pr open`, and it reads the grant** (Y-449,
[ADR-0034](../../docs/adr/0034-the-coding-loop-writes-to-github.md) decisions 1 and 3). It sits in
the same router for the grant. A turn or a revert in the thread does not refuse it, because it
reads refs and writes GitHub and touches no worktree. It takes `{title?, body?}`; an absent or blank
one takes the tip commit's, and no title anywhere is `409`. It answers `{number, url, created}`.
`created` is `false` when a PR from the branch is already open, and that is checked before the tip,
so a commit made after the PR does not hide it. A `422` "already exists" from a lost race is
answered the same way (§B4). No grant is `409` naming `yantra github login`, before any machine is
asked. These are `409` too: no upstream (`NotPushed`), a remote off github.com (`NotGithub`), a
branch ahead of, behind or diverged from its upstream (`Ahead`, `Behind`, `Diverged`), a repository
the grant cannot see (`Unseen`, GitHub's `404`, never the `404` of a missing thread), and any other
`422`, such as no commits between the branches. Every other GitHub failure goes through
`from_github`. The log says `pr open {name} {id} for {node}` and never the title or the body (Q5).

**`repair` is the one that writes bytes this daemon did not compose**, and
[ADR-0020](../../docs/adr/0020-a-raw-write-only-from-broken-to-valid.md) is the only reason it may.
Every other write here renders a `Workspace` the library has already checked; this one takes a whole
file, because `update` loads before it writes and so no verb could reach a workspace file that will
not parse. Two refusals hold it: a file that **already loads** is `409`, and bytes that **still will
not** are `400` carrying the next error rather than a summary — the caller is answering the one it
was shown. `from_repair` exists for that second one, because `from_workspace` sends `Malformed` and
`Blank` to `500` and is right to: there they are this daemon reading its own files, here they are the
bytes the caller sent. **The `GET` beside it is in `write.rs` too, on the same authoriser**: a file's
raw bytes are the one thing `GET /api/workspaces` does not publish, and it answers the same `409`, so
asking for the file *is* the question whether it is broken.

**These handlers await ssh, and that is deliberate.** The rule below is about a browser polling
reads whether or not anyone is looking; a write happens when a person taps a button, once. Do not
generalise the exception — a *read* that awaits ssh is still the bug that rule exists to prevent.

## The route that hands a terminal over

`GET /api/workspaces/{name}/terminal` and, since
[ADR-0022](../../docs/adr/0022-a-socket-may-address-a-session-rather-than-a-workspace.md),
`GET /api/machines/{machine}/sessions/{session}/terminal` upgrade to a WebSocket carrying
[`pty::Terminal`](../yantra-core/src/pty.rs) (Y-129). **An upgrade is a `GET`, so it does not inherit
the check above — and it is the route that most needs one.** `terminal.rs` calls `allowed()` by name
before the upgrade rather than leaving a reader to notice: `up` starts a process Yantra chose, and a
terminal runs whatever the person on the other end types.

**Two addresses, one bridge, and the second is not a second terminal.** A workspace was only ever
read for the machine and the session it names, so a caller holding both needs no workspace: the
routes share `allowed()`, the protocol, the ping and `pty::Terminal`, and what differs is the
`Target` a socket carries and the name a log line says. **It attaches and never creates**, so a
session that went away between the list and the tap is refused by name. Read that ADR before
narrowing it — a check on whether a workspace claims the session is the alternative it refuses, and
`allowed()` is deliberately the whole of the protection.

**A third address is a one-off terminal, and it runs only what an install left**
([ADR-0030](../../docs/adr/0030-a-one-off-terminal-runs-only-a-command-an-install-left.md), Y-394).
`GET /api/machines/{machine}/install/{index}/terminal` names a place in the `commands` the latest
install on that machine left, which `Fleet::left` holds in memory, and never a command: nothing a
caller writes can run. **It also names the install it read, as `?at=` the event's time**, and a newer
install on the machine is refused by name, so the page never names one command while this runs
another. It calls `allowed()` first, refuses a name outside the ssh-destination rule
with a `400` before the upgrade (I-63), and refuses an index outside the list by name after it. The
pty runs `ssh -tt <machine> 'TERM=… /bin/sh -c …'` with no tmux, because `tmux` can be what the step
installs. **It ends when the command does**: the daemon sends `{"exit": n}` as a text frame and
closes, and the browser never reopens it, because a reopened socket runs the command again. **A
step that starts with `sudo` is refused by name, before ssh runs** (Y-778, ADR-0030's note of
2026-11-12). This route runs as the joined account. An agent controls that account's login files and
`PATH`, so a password typed there reaches a shell the agent controls. The owner terminal below takes
a sudo step. **No password is typed on this route now, and Q5's rule below still binds its stream**:
a test drives a real `ssh` under a real pty and asserts that neither what was typed nor what was
printed reaches the log.

**A fourth address is the owner terminal, and it runs no command**
([ADR-0046](../../docs/adr/0046-the-owner-types-sudo-in-an-owner-terminal.md) decision 2, Y-701).
`GET /api/machines/{machine}/owner/terminal?as=<admin>` opens `ssh -tt <admin>@<machine>`, the
admin account's login shell, with no tmux. It calls `signed_in_socket()`, not `allowed_socket()`:
only a live session cookie passes, so the socket's own account is 401 and an agent token is 403.
The machine and `as` reach `ssh`'s argv, so each is a `400` before the upgrade (I-63). It ends on
`{"exit": n}` as the one-off does, and Q5 binds it as hard: sudo's password is typed there.

**The frames carry no envelope, because the protocol already carries two kinds.** Binary is terminal
bytes, in both directions. Text is control: from the browser it is `{"rows":…,"cols":…,"term":…}`,
and it must arrive **before** anything else, because a pty is opened with a window and a terminal and
nothing else tells the daemon how big a browser is or which one it is; from the daemon it is the
reason a terminal could not be opened, which a close frame cannot hold — that reason is capped at 123
bytes and an ssh diagnosis is longer. The size is in `contract.gen.ts` beside every other shape on
this seam, and is the first entry there that the *browser* writes rather than reads.

**`term` is the caller's and this crate names none of its own** (Y-130). I-36 refuses a *user's*
`TERM` as an input, and this is not one: it is a constant in the dashboard's own code, `xterm-256color`
for the xterm.js it runs, and `terminfo::choose` probes it against the far side regardless. One
message does both jobs, so it arrives again on every resize and is not read there — a caller cannot
become a different terminal without opening another socket.

**Do not log the stream, and do not buffer it.** Q5 closed *reference-only, always* and names a
terminal stream in the sentence that closed it, so a resolved secret can be on this one. Log the
lifecycle; never the payload, not truncated and not at debug. **Reconnect needs no buffer here**
(Y-132): a browser whose socket dropped opens another, this route opens another pty, and the tmux on
the far side draws the pane's current contents for whichever client attaches — measured, alternate
screen included, in [`tests/pty.rs`](../yantra-core/tests/pty.rs). A window of the last N bytes would
be a second copy of what tmux already has, and it is the copy Q5 is about.

**The daemon originates a ping, and a peer that stops answering loses the socket** (Y-134). Nothing
else here is on a timer, so before this a socket whose peer vanished held the `ssh` child, the pty
master and the tmux client on the far side until a `send` failed — and a send needs the far side to
print first, which an agent thinking quietly never does. **A timer measured on traffic is the wrong
instrument in both directions**: output in progress is not idleness, and silence is not death. Only
the pong separates them, and it is a protocol frame rather than the stream, so Q5's line above is
untouched — nothing reads what is on it. Two consecutive unanswered pings twenty seconds apart end
the socket, which drops the `Terminal`; a pong resets the count, so a terminal that prints nothing
for an hour is never closed. The ping starts at the upgrade rather than at the pty, because the
socket outlives the terminal at both ends and a caller that never sends a size holds a task too.
`MissedTickBehavior::Delay` is load-bearing: `pty::open` can outlast an interval, and the default
burst would deliver catch-up ticks as misses the peer was given no chance to answer.

This route is authorised on every door (ADR-0042), and its test is the refusal that proves it: a TCP
peer that is this daemon's own address does not get an upgrade, with a forged header or without. That
the peer must be a real one is why these tests bind a **real `TcpListener`** —
`WebSocketUpgrade` strips `OnUpgrade` during extraction, so a `tower::oneshot` never reaches the
handler and would assert a status the authoriser never produced.

## The route that carries a voice

`GET /api/machines/{machine}/mic` is the dashboard's push-to-talk
([ADR-0031](../../docs/adr/0031-the-microphone-reaches-a-machine-as-a-virtual-source.md) §4–6, Y-418).
**The mic is a write.** `mic.rs` calls `allowed()` by name before the upgrade, as the terminal routes
do, and then refuses a name outside the ssh-destination rule with a `400` (I-63).

The upgrade starts [`yantra_core::mic`](../yantra-core/src/mic.rs)'s `pw-cat` at once, so the pipe
holds the first frames while ssh connects. **Binary frames are audio**: 16 kHz mono s16le, copied to
`pw-cat`'s stdin. There is **no pty**, because a pty changes bytes, and **no buffer** beyond the pipe.
A text frame from the browser carries nothing and is ignored. From the daemon a text frame is the
reason the writer could not start, stopped taking audio or exited, and a close follows it. That is
the terminal protocol.

**Closing the socket ends `pw-cat`.** The close closes stdin, and `pw-cat` exits on EOF (§6). The
route reuses `terminal.rs`'s ping: a phone that vanished mid-press would otherwise hold `pw-cat` open
and keep playing nothing into the sink.

**No audio byte is logged, and no count of bytes either** (Q5, §5). The log says
`mic on {machine} for {node}`, `mic on {machine} ended`, and the reason a stream stopped. A test
captures a TRACE subscriber and asserts that a marker sent as audio is not in it. The route has no
JSON shape, so `contract.gen.ts` does not change.

## The route that turns a voice into text

`GET /api/dictate` is the Chat's dictation
([ADR-0043](../../docs/adr/0043-dictation-runs-a-local-speech-model.md) §4, Y-682). **It is a write**,
so `dictate.rs` calls `allowed()` before the upgrade and checks the workspace name there too.

**This route keeps a buffer, and the mic does not.** The model needs the whole utterance, so the audio
stays in RAM until `end`, capped at 60 seconds. It goes with the function on every path. Do not log a
frame, a count, the text or a hotword: the TRACE test fails on any of them (§7). Errors name a status
and never the URL, because the query holds the hotwords.

**`main.rs`'s `unlogged` filter drops every record from `ureq`, `tungstenite` and `tokio_tungstenite`,
whatever `RUST_LOG` says.** At TRACE they write each byte they send and receive, so `RUST_LOG=trace`
would put the audio, the hotwords and the text in the journal, and a terminal's keystrokes too. The
TRACE test installs a global subscriber with `log` bridged, because ureq logs from the blocking
thread, and it fails without the filter. A new crate that logs a request's bytes goes in `UNLOGGED`.

`a_real_clip_comes_back_as_text_through_the_route` is ignored: it sends a real clip through the route
to a running `yantra-stt`, with the hotwords of a real workspace. Set `YANTRA_STT_URL`,
`YANTRA_STT_CLIP` (raw 16 kHz mono s16le) and `YANTRA_STT_WORKSPACE`, then run it with
`cargo nextest run -p yantrad --bins --run-ignored only -E 'test(a_real_clip)'`.

## The route that holds a chat

`GET /api/workspaces/{name}/chat?thread=<id>&after=<cursor>` ([`chat.rs`](src/chat.rs), Y-356,
[ADR-0026](../../docs/adr/0026-the-chat-is-a-stream-json-bridge-in-the-daemon.md)) upgrades to a
WebSocket after `allowed()`, as the terminal does. The turn that opens a thread names its harness
(Y-434, [ADR-0033](../../docs/adr/0033-other-harnesses-speak-acp-and-claude-delegates.md)), and the
thread keeps it. A Claude turn is a [`claude::Turn`](../yantra-core/src/claude.rs) in the thread's
worktree. Any other harness is one [`acp::Agent`](../yantra-core/src/acp.rs), and
`thread::remember` keeps its name and session id in the repository's git config. Without
`?thread=` the first turn calls `thread::open` and says `thread.started{thread, harness}`; with it,
the route finds the thread, says `thread.started` too, and replays it.

**`GET /api/machines/{machine}/chat?thread=<id>&after=<cursor>` is a home thread**
([ADR-0046](../../docs/adr/0046-the-owner-types-sudo-in-an-owner-terminal.md) decision 1, Y-699),
ADR-0026 decision 3's session-addressed form. It runs `claude` in the joined account's `$HOME`,
which the far shell expands, with no workspace, worktree or checkpoint. `chat::Home` is a second
`Machine`, not a second bridge: `tracked()` is false, so a turn keeps no checkpoint and sends no
diff, and `revert` and `diff` get `badFrame`. The thread store holds it, with an empty workspace,
branch and worktree. A home thread never resumes the newest transcript, because every home thread
shares one project directory; a new one starts fresh. The route answers `400` before the upgrade
for a machine name that is not an ssh destination (I-63), and a daemon with no store refuses it.

**A turn outlives its socket, its ssh pipe and this daemon**
([ADR-0035](../../docs/adr/0035-a-chat-turn-outlives-its-ssh-pipe.md), Y-447). Each agent runs in
a keeper on its machine ([`keep.rs`](../yantra-core/src/keep.rs)): the tmux session
`yantra-keep-<ws>-<thread>`, which journals the agent's stdin and stdout under
`~/.yantra/keep/<ws>/<thread>`. A home thread's keeper takes `keep::HOME`, `yantra-home`, in the
`<ws>` slot. The session is also the thread's lock.

- **`chat::Registry` owns the turns, and a socket owns nothing.** It sits in `Fleet::chats`. Each
  live keeper has one task that reads it, reconnects the reader when ssh drops, answers what the
  turn's mode answers, and keeps the checkpoint at the turn's end. A socket subscribes to the
  keeper, so **a socket that closes detaches** and the turn goes on. Only `cancel` and the
  thread's removal stop a turn; a cancelled turn that has not ended in 10 s is killed.
- **Each event carries a `cursor`**, `<run>:<line end>:<part>`, its place in the keeper's `out`
  journal. `?after=` is the last cursor the browser drew. `thread.started` answers with the cursor
  the socket continues from, or with none when it replays the whole run, and then the browser
  starts its timeline again. No event with a cursor reaches one socket twice. The daemon makes
  the `turn.completed` of a turn whose `out` ended with no `result`, so an attach makes it again.
  An attach also makes the last turn's `turn.diff.updated` again, until the next turn or a
  revert, and the timeline draws one card for each turn.
- **One turn at a time in a thread, across every tab and every restart.** A second `turn` while
  one runs is queued (Y-561), and every socket of the thread gets
  `{"type":"queue","threadId","texts"}`, the list as it is now. A tab that attaches gets it too,
  an empty list included, so a tab that was away while the queue drained clears it. A turn holds
  the thread from its start until its checkpoint is kept. When the turn ends, the queue goes as
  one prompt, the texts joined with a blank line, in the last one's mode, model, effort and context length, before any room prompt.
  It goes to the same agent, Claude's or ACP's, or to the next keeper when this one closes. A
  turn that Claude opens with no prompt, a wake, holds the thread too, so a prompt sent during it
  waits for its `result` (ADR-0041 decision 7). `cancel` empties the queue. A socket follows its thread's next keeper, so a tab sees a queued or a room-woken
  turn. A turn that loses a start race is queued behind the winner; it tries again for up to
  60 s and only then is `busy`. A keeper that already runs on the machine is adopted, not
  started again.
- **One task reads a keeper.** A task claims the thread before it starts or adopts a keeper. The
  claim goes however the task ends, and a keeper started under a claim that no task took is
  killed. A tab that attaches during a start waits for it. A keeper that a failed start left is
  replaced by the next start, and an adoption kills it: its pane never got the script, or its
  agent waits on an empty `in` (`keep::stale`, Y-541).
- **`refresh.rs` adopts what a restart left.** The sessions sweep lists `yantra-keep-` sessions,
  and each one the registry does not hold is adopted, on the machine that listed it. A
  `yantra-home` keeper is a home thread's, and its row in the store finds it. A keeper whose workspace is gone is warned
  about once and looked at again on each pass (Y-542). A keeper whose thread is gone is killed
  once its agent has ended. The session
  listing hides them, and `validate_name` refuses the prefix and `yantra-home` to a workspace.
- **A guest's socket is not somebody attached** (Y-842). `Registry` counts the guest sockets of
  each thread, and `Registry::watched` is true only when the keeper has more sockets than guests.
  So a request that only a guest sees still notifies the owner, and a guest does not keep an idle
  ACP agent. A guest counts from its upgrade, so the error is one notification too many.
- **A Claude task's thread starts with no socket** (Y-849). `chat::start_task` runs the first turn
  in `Supervised`, so the daemon answers no request and the owner answers in Chat. The task takes
  no subscription, because a subscriber counts as somebody attached and would stop the
  notification below. `chat::steer_task` sends a follow-up prompt at `cap` of the thread's last
  mode, as a room's turn runs, because an agent sent it.
- **A request nobody is attached to see sends one notification** (Y-451), titled with
  `Phase::WaitingForApproval`'s headline. A Claude turn that ends with nobody attached, a wake
  included, sends one in `Phase::Completed` (ADR-0041 decision 3). The body names the workspace
  and the thread, and nothing of the request or the turn.
- **A Claude keeper holds the thread's `claude` across turns**
  ([ADR-0041](../../docs/adr/0041-a-claude-keeper-holds-the-thread.md), Y-658). Each turn is a
  user line on the same stdin, and a new mode is a `set_permission_mode` request on it. A turn
  Claude opens itself when a background task ends is the next turn, with its checkpoint and diff.
  The keeper closes stdin after 30 minutes with no turn and no background task. A task pins it,
  and every line Claude writes restarts the pin; 4 silent hours close it. Past half the journal
  cap it is replaced between turns, unless a task runs, and so is a keeper whose turn failed
  "Not logged in", because a running `claude` may not see a later `/login` (Y-815). The thread keeps Claude's `session_id`
  under `branch.<branch>.yantraClaudeSession`, and a new keeper resumes that id. A debug build
  reads `YANTRA_CHAT_IDLE`, in seconds, in place of the 30 minutes, for `tests/chat_keeper.rs`.
- **An ACP keeper stays for the next turn** and stops after 15 minutes with no turn and no tab, or
  once `out` passes half the journal cap. While its agent ends, it takes no turn, and the next
  turn waits for a new keeper, which calls `session/load`. An agent that has not ended 10 s after
  its stdin closed is killed (Y-542).
- **`cancel` stops the turn and leaves background tasks running.** `stopTask{taskId}` sends Claude
  `stop_task` for one task, and a task that does not run is a `stopTask` failure. `stopAll` stops
  every task and the turn, then closes the keeper. On an ACP thread `stopAll` is a `cancel`.
  Claude's task list reaches the browser as `thread.background.updated{tasks}`, each
  `{taskId, kind, description}`, which is not T3 Code's event. An attach replays it from `out`.

The rules from before the keeper still hold:

- **The text frames are JSON both ways.** The browser sends `turn`, `answer`, `cancel`,
  `stopTask`, `stopAll`, `revert`, `diff` and `ping`; the daemon answers a `ping` with `{"type":"pong"}`, sends protocol pings itself and
  ends a chat socket after two misses (Y-668). The daemon sends `ThreadEvent`s, `queue` and one `{"type":"error","kind","said"}`, whose kinds are
  `unknownThread`, `busy`, `badFrame`, `unreachable`, `notLoggedIn`, `checkpoint`, `diff` and `stopTask`. `notLoggedIn`
  adds `harness`, `machine`, the `command` to run there and, when `ssh -G` names it, the `account`
  the agent runs as. An account that is not the daemon's own makes the command start with
  `sudo -iu <account>`, which the person runs from their own account (Y-815). All are in `contract.gen.ts`, with
  `chatQuery`.
- **Each turn ends in a checkpoint** (Y-448, [`checkpoint`](../yantra-core/src/checkpoint.rs)).
  Before a turn starts, the route keeps checkpoint 0 if the thread has none, and a turn without it
  does not start. When a turn ends, the keeper's task keeps the tree and sends
  `turn.diff.updated{turn, unifiedDiff, truncated}`, whether a socket is attached or not.
  `revert{turn}` puts the files back as checkpoint `turn` kept them and answers
  `thread.reverted{turn}`; it is `badFrame` with no thread, and `busy` while a turn starts, runs,
  keeps its checkpoint or waits in the queue (Y-542, Y-561). While a revert runs, no keeper
  starts, no turn queues and no ACP turn is sent: one registry lock decides both. The conversation is not rewound. A git that refused, or did not
  answer in 60 s, is a `checkpoint` failure, except after a turn that failed: the turn's own
  error stays, and the log has the checkpoint's. No diff is logged.
- **`diff` asks for the thread's whole-branch diff** (Y-490,
  [`checkpoint::branch`](../yantra-core/src/checkpoint.rs)). It answers one
  `{"type":"branchDiff","threadId","base","files","filesTruncated","unifiedDiff","truncated"}`, a
  reply like an image's and not a `ThreadEvent`. `base` is the newest commit the thread shares
  with its start or the repository's `HEAD`, and the diff holds committed and uncommitted work.
  Each of `files` is `{path, from?, added?, deleted?}`: `from` is a rename's old path, and a binary
  file has no counts. The list and the diff are each cut at 256 KiB. It is `badFrame` with no
  thread, and `busy` while a revert runs in the thread, as a turn is. It reads through a private
  index, so a running turn does not refuse it. It runs in a task of its own and its reply comes
  back through the socket's loop, so a slow git holds no turn event and no `cancel` (Y-543). A
  failure is a `diff` failure. The log says `branch diff sent`, and no path, no diff and no git
  error.
- **A binary frame is an image** (Y-424). The upgrade's limit is 16 MiB a message and a frame, so a
  10 MB screenshot fits. The route sends the bytes through
  [`image::Images`](../yantra-core/src/image.rs) to `images/` in the thread's keeper directory,
  outside every repository and worktree, under a name the daemon generates. It writes nothing on
  the appliance. Each frame is awaited inline for up to 60 s and gets exactly one reply, in order:
  `{"type":"attached","path"}` or `{"type":"notAttached","kind","said"}`, whose kinds are
  `notAnImage` and `unreachable`. Every Claude keeper makes the directory and gets `--add-dir` on
  it at its start, since its process outlives the turn. A new keeper keeps `images/`, and `thread::remove` deletes it with the thread. The log
  says `image attached` and never a byte or a size.
- **A `turn` may carry `model`, `effort` and `contextLength`** (Y-564, Y-663). A keeper's first Claude turn passes them
  as `--model`, `--effort` and `--autocompact`. A later turn that changes one sends `set_model` or
  `apply_flag_settings` to the live process first (ADR-0041 decision 5). A room's turn keeps the
  model, effort and context length the live process runs with. An ACP turn ignores the model and effort. A Codex
  keeper starts with the length of the turn that starts it, as `-c model_auto_compact_token_limit=N`; a later change
  does not reach a running `codex-acp`. A model outside `[A-Za-z0-9._[]-]`, over 64
  characters or starting with `-`, an effort outside `low` to `max`, and a length outside 100k to 1M tokens, are `badFrame`.
- **A thread keeps its harness.** An unknown name, or a name that differs from the thread's, is
  `badFrame`. An ACP event is relayed under the worktree's thread id, and ACP's own
  `thread.started` is dropped. A browser's decision is answered with the option the agent offered.
- **Login state is reactive.** The route sends `notLoggedIn` when an agent refuses with
  `acp::Error::is_auth()`, or a Claude turn fails "Not logged in". It probes no harness up front. An
  ACP thread whose agent never started is removed, so it is not read as a Claude thread later.
- **Q5 binds it as hard as the terminal.** The lifecycle is logged; no prompt, reply or tool output.
- **A turn has no CLI verb yet**, and [ADR-0012](../../docs/adr/0012-the-cli-and-the-daemon-are-two-callers-of-one-library.md)
  asks for one. No ADR exempts the chat, so this is an open gap and not a decision. The gap is
  partly closed: `yantra chat new` and `chat ls` open and list threads (Y-488).
- **It holds ssh after the upgrade has answered**, as the terminal does, so it is not a read handler
  that awaits ssh.
- The calls it makes of a machine sit behind a `Machine` trait, so the tests drive the socket and
  the registry against scripted keepers, and the real things run in `yantra-core/tests/keep.rs`,
  `tests/claude.rs`, `tests/acp.rs`, `tests/thread.rs` and `tests/image.rs`.
  [`tests/chat_keeper.rs`](tests/chat_keeper.rs) is ADR-0035's done test: a real `yantrad` against
  the podman fixture, through a cut pipe, a closed socket and a killed daemon. Its ADR-0041 cases
  prove that a background task outlives its turn and wakes the thread, and that an idle keeper
  closes. Its Y-815 case runs the real `claude` with no login on an account that is not the
  daemon's own: the refusal names that account, the keeper goes, and after the login the next turn
  completes.

## The route that holds rooms

`POST /api/mcp` ([`mcp.rs`](src/mcp.rs), Y-534,
[ADR-0038](../../docs/adr/0038-rooms-and-guest-devices.md)) serves the four room tools,
`room_send`, `room_read`, `room_info` and `room_status` (Y-551), to live agents, and [`room.rs`](src/room.rs) holds the rooms in `Fleet::rooms`.
[`yantra_multiplayer::room`](../yantra-multiplayer/src/room.rs) decides every rule; this crate holds the store,
the wait and the wakes.

- **A small MCP subset.** POST takes one JSON-RPC message and answers JSON: `initialize`, `ping`,
  `tools/list` and `tools/call`. A notification or a response is `202` with no body. A batch is
  `400`, because 2025-06-18 removed batches. `GET` is `405`, which the spec allows for the event
  stream. `initialize` issues an `Mcp-Session-Id`, and a call with no thread is that session's
  member, so two TUIs on one machine, or two `yantra mcp` processes, each read every message. A
  thread ignores the id, because a Chat turn's session ends with the turn.
- **`allowed()` comes first, so only the owner reaches a room in this row.** A guest is Y-535's.
  A non-owner is `403`, and a `tailscale` that cannot answer is `503`. After that check, a tool's
  failure is a `tools/call` result with `isError`, so the agent reads it.
- **The label comes from identity.** The machine is `whois` joined to the tailnet list on the
  stable id, as `/api/join` does. `X-Yantra-Thread: <workspace>/<thread>` adds ` · chat <thread>`
  only when that workspace's machine is the caller's machine; any other header is ignored. The
  workspace's `machine` is an ssh destination (ADR-0009), so it matches when its host, without
  `user@`, is the node's name, its DNS name or a name whose first label is the node's, or one of its
  addresses, and else when the host `ssh -G` resolves it to matches. A field in the body never sets
  the label.
- **A Chat turn gets the server by `--mcp-config`.** `chat::Registry` holds
  `join::daemon_address` of the bound set, which is the address `agent.env` already reaches, and
  each Claude turn names its own thread in the header. The server is `yantra-room`, apart from a
  `yantra` stdio server a person may have added. `--allowedTools` lets a woken turn use all four tools
  without a prompt, and a test keeps that list equal to `room::TOOLS`.
- **`room_read` waits in memory, never on ssh**, up to 50 s on a `watch` that every message bumps.
  It answers an `isError` result when the daemon begins to shut down.
- **`room_info` and `room_status` read and write memory only** (Y-551). `room_info` answers the
  room and each member with its presence as JSON text. `room_status` takes one line of at most 120
  characters and answers `{"ok":true}`. Both refuse a room this daemon does not hold.
- **Each member has a presence**: listening while a `room_read` waits, working, idle, or away
  after 90 s with no call. An away member stays a member. For an owner thread,
  `chat::Registry::activity` says whether a turn runs and which tool it uses, and that wins over
  the thread's own calls.
- **`room_send` never awaits ssh.** It takes each member thread's unseen messages under the
  store's lock and queues them for that thread. **One task per thread** sends its queue to
  `chat::wake`, one wake at a time, so a thread gets its messages in seq order. The wake finds the
  thread and starts a Claude turn at `chat::cap` of the person's last mode, or `Supervised` when
  this daemon has not seen one. A thread with a live keeper queues the prompt, and the keeper's
  task sends the queue as one prompt when its turn ends; the queue leaves the registry under the
  same lock as the keeper. A wake resolves only when a turn starts or cannot. A delivered message
  moves that thread's cursor, so a message reaches a thread once. A wake that starts no turn, a
  queued one included, gives the messages back, and the thread's next read or wake has them first.
  A revert in the thread fails the wake before it takes a checkpoint. An ACP thread or a thread
  that is gone is never woken again, and its messages wait for a read.
- **The budget is 20 agent messages.** The 20th pauses the room and wakes nothing. Later sends are
  refused, and the owner gets one ntfy notification that names the room and no text. `POST
  /api/rooms/{room}/resume`, behind `allowed()`, sets the count to 0; an unknown room is `404`.
  Only the owner resumes: an agent token gets `403` from the gate and from the handler (Y-783).
- **A person's post also sets the count to 0** (Y-536). `POST /api/rooms/{room}/messages` takes
  `{text}`, and the label is `owner on <machine>` from identity. It never makes a room, and the
  dashboard never joins one, so every member counts as delivered and every member thread wakes. An
  unknown room is `404`, and an empty text or one over 16 KiB is `400`.
- **An agent token's post is an agent's message** (Y-783). It goes through `Rooms::scoped` and
  `send`, as `room_send` with no thread does: it adds 1 to the count, the label is `<machine> ·
  <workspace>`, and a paused room answers `409`. It never sets the count to 0.
- **The dashboard reads rooms through `GET /api/rooms` and `GET /api/rooms/{room}`** (Y-536). Both
  are behind `allowed()`, both read memory, and both drop expired members first. Each summary
  carries the room's `workspace`, `brief` and `base`, `null` for a room an agent made, and each
  message a `kind`, `text` or `system`. One room also carries its members as `presence` (Y-551).
- **`GET /api/rooms/{room}/events?after=<seq>&wait=<s>` is the dashboard's long-poll** (Y-551),
  behind `allowed()`. It answers `{messages, presence, last}` at once when a message after `after`
  exists. Otherwise it answers when a message arrives, presence changes or `wait` runs out. It
  waits on the room's `watch`, on `chat::Registry::changed`, and until the next member turns away.
  A `wait` above 50 is **400**, a room it does not hold **404**, and a daemon that shuts down
  **503**.
- **A room may have a definition** (Y-550, [ADR-0039](../../docs/adr/0039-a-room-is-a-shared-project.md)
  decision 2): `~/.config/yantra/rooms/<name>.toml`, through
  [`room_file`](../yantra-multiplayer/src/room_file.rs). `POST /api/rooms` takes
  `{name, workspace, brief?, base?, workspaces?}` as application/json only, and answers **201** with
  the summary. A bad field is **400**, a workspace or a listed workspace that does not load **404**, an existing file **409**, and a
  file that cannot be written **500**. `PATCH /api/rooms/{room}` takes `{brief}`, where `null`
  clears it, and an undefined room is **404**. `DELETE /api/rooms/{room}` answers
  `200 {"removed": bool}`, as the workspace delete does. Each writes the file first and then
  changes memory, under the store's lock. A defined room never expires.
- **An agent token reaches a room only when the room's definition names its workspace** (Y-784,
  ADR-0044 decision 12): as `workspace`, or on `workspaces`, which only the owner writes. Every
  other room tool call is **403**, a room that does not exist too, so a token makes no room and
  learns no name. The owner can still make a room with no definition; it stays in memory only.
  **The store asks again under its lock with each act**, and on each pass of a `room_read` wait
  (`Rooms::scoped`). The owner can end a room, or define its name for another workspace, while a
  token's call waits. That call then makes and joins no room, and ends with a tool error.
- **A restart reloads each definition with one system message** that says when yantrad restarted.
  It spends no budget and wakes no thread. Every message, member, cursor, count, pause and queued
  wake is lost, and so is every room with no definition. A file that does not load is logged by
  name and skipped. The threads and keepers stay on their machines.
- **Q5.** The log names a room, a seq, a node and counts. It never names a message's text, and the
  pause notification carries none.
- [`tests/rooms.rs`](tests/rooms.rs) is the done test: two fixture machines, a wake in
  `acceptEdits`, a waiting read, the pause and the resume. No real `claude` calls the route there,
  because a fixture cannot reach the host's loopback.

## The routes that hold a guest

[`guest.rs`](src/guest.rs) (Y-841, Y-842,
[ADR-0048](../../docs/adr/0048-a-guest-joins-a-live-session-by-link.md) decisions 2 to 5) makes
the guest link, keeps the lease and shows the guest one thread. [`yantra_multiplayer::lease`](../yantra-multiplayer/src/lease.rs)
decides every rule. This crate holds the store in `Fleet::guests`, asks who calls, and sets the
cookie.

- **The owner makes a link with `POST /api/workspaces/{name}/threads/{thread}/invite`**, behind
  `allowed()`. The body is `{"hours": 1 | 4 | 8}`, and the answer is **201** `{id, url}`. The `url`
  is `write::dashboard_origin` and `/join/<code>`. Other hours are **400**. A thread with no row in
  the thread store is **404**, and the route never asks ssh. An origin the daemon does not know yet
  is **503**. A home thread has no invite route.
- **`GET /api/workspaces/{name}/threads/{thread}/guests` lists who holds a link or a visit** (Y-845),
  behind `reading()`. The answer is **200** `[{id, opened, since, left}]`, the oldest first, with
  both times in whole seconds. `opened` is `false` for a link that nobody opened. It reads memory
  only, so a thread with no guest is `[]`, and so is a thread the store has not seen. It holds no
  code and no token.
- **`DELETE /api/guests/{id}` is *End***, behind `allowed()`. It ends the lease, or the link when
  nobody opened it, and answers **204**. An id that names neither is **404**.
- **A `POST` opens a link, and a `GET` never does.** A chat app fetches a link's preview from the
  sender's phone, which is the owner's node. So `GET /join/<code>` is the dashboard and changes
  nothing, and the page there sends `POST /api/guest/join` with `{code}`. The answer is **204** with
  `__Host-yantra_guest`, which is `Secure`, `HttpOnly`, `SameSite=Strict`, `Path=/` and lasts the
  cap. Every code that does not open is one **403** with one text.
- **A thread holds 5 guests** (decision 4, Y-842). A sixth open is a **403** with its own text,
  *five guests already watch this session*, and no cookie. It spends no code, so the link opens
  when a seat is free, inside its 30 minutes.
- **The caller is named before the code is read.** The address comes from `write::calling_from`,
  which is ADR-0042's rule with no cookie. `Chat::identity` then asks `whois`. A tagged node or an
  address no node holds is **403** and spends no code. A `tailscale` that cannot answer is **503**
  and spends no code.
- **`guest::admitted` is the one check of a guest request.** It needs the cookie and a live lease
  whose node and user are the caller's. The gate asks it, and each guest handler asks again, as an
  owner handler asks `allowed()`. A new guest route goes under `/api/guest/` and calls it.
- **`POST /api/guest/heartbeat` keeps the lease**, and answers **204**. A lease ends after 5 minutes
  with no heartbeat, at its cap, at *End*, or when the daemon restarts. Each is then a **403**.
- **`GET /api/guest/visit` answers `{title}`**, the thread's title from the store or `null`, and
  nothing else of the row. A store that cannot answer is `null`, because its error names a path.
- **`GET /api/guest/chat?after=<cursor>` is the guest's socket** (decision 4, Y-842). The thread is
  the lease's, and no query names one. The gate checks the `Origin`, because it is an upgrade. The
  handler asks `admit` again and hands the socket to `chat::watch`. The socket asks `admit` every
  5 s and closes when the lease ended, so *End* closes it. The socket is not a heartbeat: the page
  still sends the `POST`. A frame over 1 KiB closes the socket.
- **A guest's socket only reads.** `chat::Watcher` passes a `ping` and drops every other frame and
  every binary frame with no reply. It sends each `error` frame again as `{type, kind, said}` with
  a fixed text for each kind, and `notLoggedIn` becomes `unreachable`. A failed turn also
  sends an `unreachable`, on a socket that stays open, so the page reads one as "cannot be reached"
  only when a close follows it. A `turn.completed` loses its `message`. So no ssh or git text, no
  machine, no account and no command reaches a guest. What the agent wrote passes unchanged. A new
  `Kind` does not compile until it has a guest text.
- **The log names a lease id and a node.** It never names a code or a token. A cookie that another
  node sends is a warning with both.
- **The invite and *End* have no CLI verb yet**, and
  [ADR-0012](../../docs/adr/0012-the-cli-and-the-daemon-are-two-callers-of-one-library.md) asks for
  one. This is an open gap and not a decision, as it is for a chat turn.
- **The answers, the list and both bodies are in the contract.** `guest::answers()` gives
  `contract.rs` the `{id, url}` and `{title}` answers, the list, and the `{hours}` and `{code}`
  bodies. `web/src/api.ts` types them as `GuestInvited`, `GuestVisit`, `Guest[]`, `GuestInvite` and
  `GuestJoin`. In `web/src/multiplayer/`, the owner's sheets read the invite, the list and *End*
  (Y-845), and the guest page reads `GuestJoin` and `GuestVisit` (Y-842).
- The tests are in `main.rs`, over the whole `app` and the real gate, with a paused clock. One
  test upgrades the guest's socket on a real listener. The `Watcher`'s tests are in `chat.rs`.

## The routes that lend Chat threads

[`delegation.rs`](src/delegation.rs) (Y-848,
[ADR-0049](../../docs/adr/0049-the-owner-delegates-chat-threads-to-a-hub-account.md)) lets the
owner lend one hub account *start*, *steer* and *stop* on Chat threads in named workspaces. The
name is *delegation*: `tasks.rs` and `yantra_core::delegate` are ADR-0033's delegated tasks.

- **The row is in `passkeys.toml`**, as `[[delegation]]`: the account, its uid, the passkey that
  approved it, when it was made and when it ends, the permission mode, and each workspace with
  the machine and the GitHub repository it had at approval. It holds no secret. An account holds
  one row, and a new approval replaces it. Removing a passkey drops each row it approved.
- **An approval needs a full session cookie and a fresh passkey assertion.**
  `POST /api/delegations/approve/start` takes `{account, workspaces, days, mode}` and answers a
  passkey prompt. `passkey::Ceremony::Delegate` holds those terms beside the challenge, for 5
  minutes. `POST …/approve/finish` takes `{ceremony, credential, terms}`. Terms that differ from
  the ceremony's are a **400**, and so is an assertion that does not verify. The socket's owner
  class has no cookie, so it gets a **403** that names the dashboard. No CLI verb makes a row.
- **The start checks the account and each workspace first.** The account exists, and it is not
  root, the daemon's own account, the proxy account or a member of the `yantra` group
  (`Authoriser::delegable`, on a blocking thread). The days are 1, 7 or 30. Each workspace
  loads and has a GitHub repository, which the daemon reads over ssh. No ADR-0040 grant exists
  until Y-693, so that exclusion has nothing to check.
- **`GET /api/delegations` lists the rows** with each one's last 50 uses and last 10 refused
  calls, behind `reading()`. `DELETE /api/delegations/{account}` revokes behind `allowed()`, with
  no fresh tap. They are `yantra delegation list` and `yantra delegation revoke`.
- **The delegate's routes are under `/api/delegated`**, and each handler asks `delegate()`
  itself: `GET /delegated` (its own delegation), `GET` and `POST /delegated/threads`,
  `GET /delegated/threads/{thread}`, `POST …/prompt`, `POST …/stop` and `GET …/wait`. The owner
  class gets a **403** there. They are `yantra chat new --prompt`, `chat send`, `chat stop` and
  the task tools of `yantra mcp` on the socket.
- **Each use is checked again.** The workspace is in the row and still has the row's machine. A
  start also reads the repository again, and a thread's store row must name the row's machine and
  repository. A thread is in reach only when its store row's `opened_by` is the account. Every
  other thread, the owner's and a missing one, gets one **403** with one text. A home thread is
  never in reach. An `issue` must be in the workspace's own repository, because the daemon reads
  it with its own grant.
- **The body names a workspace or a thread, and a prompt.** Each body is read under
  `deny_unknown_fields`, so a mode, a model, a harness or a machine is a **400**. A prompt over
  16 KiB is a **413**. The daemon supplies the rest: Claude, the row's mode, no model.
- **A prompt enters `chat::lend`**, which reaches `chat::begin` as a `turn` frame does, so the
  turn is an ordinary Chat turn. A prompt to a thread whose turn runs is held, as the composer's
  queue holds one. `chat::joined` gives held turns the narrowest mode held when one of them is a
  delegate's.
- **The budget is in memory.** One lock reserves a prompt before any await: 3 turns at one time
  and 30 prompts in 24 hours for each account. Past either is a **429** that names `running` or
  `daily`. A prompt that started no turn gives its place back. A debug build reads
  `YANTRA_DELEGATION_DAILY` to lower the 30, for `tests/delegation.rs`.
- **A task follows each prompted thread**, and it is the one place here that reads a machine
  after a prompt. When no turn runs or waits in the thread, it reads the last assistant message
  and the pull request of the thread's branch, and keeps both in memory. `GET …/threads/{thread}`
  and the wait read that memory and the store, never ssh (ADR-0019). A restart forgets the
  budget, the uses and each last message.
- **A revoke drops the row first.** Then it forgets the account's memory, which ends each open
  wait with a **403**, and it sends `stopAll` to each thread the account opened. The threads and
  the worktrees stay. `passkey::removed` calls the same function. A row that ends by date leaves
  the file in `main.rs`'s one-minute sweep, and a running turn is left to finish.
- **One push for each change, none for each use.** `notify::told` sends *Delegation approved*,
  *revoked* or *ended*. The body names the account and a count, and never a workspace.
- **Q5.** One line for each use names the account, the action, the workspace, the thread, and
  the prompt's length and SHA-256. No line and no route holds the prompt.
- **A thread row on the wire carries `openedBy`**, and the Chat shows *started by biswa on
  yantra-box* from it.
- [`tests/delegation.rs`](tests/delegation.rs) is ADR-0049's done test: `yantrad` under its unit
  in podman, with the hub as its own machine, four accounts and a soft authenticator.

## The dashboard's types are checked against these routes, not trusted to match

`contract.rs` (Y-124) drives the real `api::router()` over a fake snapshot and commits every answer
to [`web/src/contract.gen.ts`](../../web/src/contract.gen.ts) as TypeScript that `satisfies` the
types in `web/src/api.ts`. **Move a DTO here and `just test` goes red**, saying `just fixtures`;
regenerate without moving `api.ts` and `tsc` goes red instead. Before this the two sides were kept in
step by convention, and a renamed field left every test green and the dashboard blank.

TypeScript rather than JSON because an imported JSON module has its string literals widened to
`string`, which none of `api.ts`'s discriminated unions accepts — the assertion has to sit where the
literal is written. The write answers are serialised from their DTOs rather than fetched, since those
handlers authorise a live tailnet caller and then await ssh; what that leaves unchecked is status
codes, headers and every refusal body, none of which is JSON.

**`/api/attention` is in it since Y-322**, and what it cost is the lesson. Y-173 shipped the route
with `attention: None` because an entry has to `satisfies` a type in `web/src/api.ts` and no file
read the route yet. Y-314 wrote those types by hand nine rows later, and Y-322 was a whole row to
join them up. **Land a DTO and the type that checks it in one change**, which is why Y-307's
`Transcript` arrived with its own entry rather than with a comment deferring one.

**`/readiness/github` is in it since Y-623**, as `githubReadiness` (accepted) and `githubRefused`
(a 401), both `Looked<Check>`. Settings and Setup read the route, so the entries have a type to
satisfy. **`/api/github`, `/api/repos` and the `Device` answer are in it since Y-342**, with their
types appended at the end of `api.ts` in one block.

**`terminalSize` is the entry travelling the other way** — a shape the *browser* writes and the
daemon reads (Y-129). `satisfies` checks the same thing about it, which is that the two sides spell
one message identically; that the daemon then accepts it is `terminal.rs`'s own test. `guestInvite`
and `guestJoin` travel the same way since Y-841.

## TLS is not this crate's job, and the kernel proves the proxy

Y-111 put the daemon behind `tailscale serve` on port 8443 (`just https`,
[`docs/development.md`](../../docs/development.md)). §B2: Tailscale already holds and renews a
publicly-trusted certificate for the machine's `*.ts.net` name, so **do not terminate TLS here, and do
not add a cert crate** — the daemon speaks plain HTTP, and that is the whole design.

**There are two doors.** TCP on 7717, on the tailnet addresses `listen_on` bound, and a Unix socket,
`$RUNTIME_DIRECTORY/yantrad.sock` (`/run/yantra/yantrad.sock` under the unit, which sets
`RuntimeDirectory=yantra`). `tailscale serve` proxies `:8443` to the socket. A missing directory is a
warning and TCP alone: a missing socket removes a door and opens none. The socket is `0666`, because
the peer's uid is the gate.

**[ADR-0042](../../docs/adr/0042-the-proxy-hop-is-proved-by-the-kernel.md) decides the caller**
(Y-680, amending [ADR-0017](../../docs/adr/0017-the-forwarded-address-is-the-caller-when-the-hop-is-ours.md)).
`Authoriser::hop` is the lookup and `caller_address` is the one pure decision:

- **TCP never reads `X-Forwarded-For`.** The peer is the caller. **A peer that is one of the bound
  addresses is a 403** that names the socket and the `serve` command: any account on this machine
  opens a connection from that address, with a header or without one.
- **uid 0 on the socket is the `serve` hop**, because `tailscaled` runs as root. Its header must be
  exactly one address: absent is a 403, a list or junk is a 503 (nothing was decided about the
  caller), and an address this daemon bound is a 403, because the account that opened the first
  connection is unknown. Any other address goes through ADR-0016's predicate.
- **The account `YANTRA_PROXY_ACCOUNT` names gets exactly uid 0's rules** (ADR-0042, amended
  2026-11-11, Y-727), so Caddy can proxy to the socket. `main.rs` resolves the name once at start;
  unset, empty or unknown trusts nobody. A join script that a proxy fetched does not name the socket.
  The proxy's admin API must be off, and `GET /api/readiness/proxy` says when it is not (Y-777).
- **The daemon's own uid, or a member of the group `yantra`, is this machine.** The caller is `whois`
  of the first bound address. The header is ignored. Membership is the primary gid or the group's
  member list, read with `nix` on a blocking thread (I-13); a lookup that fails refuses.
- **Any other uid, or none, is a 403** on every route but the two join routes. The one exception
  is an account that holds a delegation (ADR-0049): it reaches the `/api/delegated` routes, and
  its 403 on every other route says so. The refusal of an account with no delegation names
  Settings, Delegations.

Three costs follow, and each is ADR-0042's. A Chat turn or a session on this machine reaches
`/api/mcp` as its own account, so it is refused until ADR-0040. A Vite proxy on this machine gets 403
on every write. A member of the `yantra` group lends its trust to every server it runs.
**`POST /heartbeat` stays on TCP**: it is attributed by the source address, so a socket peer is a 400.

## Nothing expensive happens on the request path

`ssh.rs` sets `ConnectTimeout=10`, so one asleep machine costs ten seconds. A browser polls whether
or not anyone is looking, so a handler that calls `sessions::list` per request turns one open tab
into a permanent ssh storm. `refresh.rs` looks on its own schedule; a handler clones the snapshot and
reads memory. **Never `await` ssh inside a handler.**

**Fifteen things hold ssh anyway, and each says so where it does it.** `write.rs` awaits it because a
person tapped a button once. `terminal.rs` holds a connection open for as long as someone is looking
at a terminal — and pays for it *after* the upgrade has answered, in a task belonging to the socket
rather than to a request. **`write.rs`'s probe route is the third, and it is a read**
([ADR-0019](../../docs/adr/0019-a-probe-that-asks-a-machine-is-a-post.md)): the answer depends on a
path nobody has typed yet, so no snapshot can hold it, and it is reached over a `POST` rather than
given a `GET` that would await ssh.

**Y-197 and Y-199 add two more reads on that same licence, and both are `POST`s in `write.rs`.**
The readiness re-check asks a machine a person named; `POST /api/workspaces/{name}/tokens` opens the
agent's transcript, which is the **dearest** read this crate has — a file that grows all session, on
a machine over ssh. Neither may be swept and neither may be polled. D3 §11.4 is the same rule stated
as a design: money lives on a tab somebody opens, because a `$` on a fleet row would put that read
into the 5 s loop.

**Y-300 is the sixth, and it is the cheapest of the three reads.** `POST /api/machines/{machine}/dirs`
lists **one level** of a machine's filesystem so a form can walk to a directory rather than trust one
that was typed. [D4](../../docs/archive/design/04-workspace-creation.md) §2 is why it may sit here at all: a
whole-home `find` measured 8.5 s on this fleet's Mac and one level measured 0.23 s, which is what the
probe beside it already costs. **A sweep would have needed an ADR** — eight seconds inside a handler
is a different decision from a probe's — so the shape is the licence, and widening it to recurse
would spend a ruling that was never given.

**Y-307 is the seventh, and it reads the file `tokens` reads.** `POST /api/workspaces/{name}/logs`
carries a window of the transcript to the page, and D5 §4.3 spends the licence the same way: landing
on the transcript tab is the request, `Older` and `Refresh` are the only other reads, and nothing
polls. §2.2 measured the far-side filter free over 15 MB and the ssh round trip at 0.33 s, so **the
round trip is the whole cost** — which is the argument for reading a window on request and against
reading one on a timer.

**Y-435 is the eighth: `/api/tasks` holds ssh on its writes and never on its reads**
([`tasks.rs`](src/tasks.rs)). `yantra mcp` calls it for the main agent, and an agent polls
`GET /api/tasks/{id}` until a task ends — so that route fails ADR-0019's second half and reads memory.
A task takes its own diff summary when its turn ends, and `POST /api/tasks/{id}/stop` takes it again.
`GET /api/tasks/{id}/wait` (Y-454) awaits that summary in memory, never ssh. It answers `503` when
the daemon begins to shut down, because a graceful shutdown waits for every request in flight.
Starting, stopping and removing a task await ssh, because each is a write sent once. A steer only
queues its prompt in memory; a steer the task ended before sending shows as `steerDropped`.

**A task with the `claude` harness is a Chat thread, and only the owner starts one** (Y-849).
`Harness` still has no Claude ([ADR-0033](../../docs/adr/0033-other-harnesses-speak-acp-and-claude-delegates.md)
decision 1), so `tasks.rs` takes another path for it:

- **The thread needs a workspace, and the daemon makes none.** `delegate::workspace_on` asks git on
  the machine, in one round trip, which workspace there has the asked repository's top level. Two
  workspaces on one repository give the first by name. No match is a `400` that says to make a
  workspace.
- **An agent token gets `403`.** A Chat turn's token could start Claude threads with no count
  limit, and no ADR says which mode a token's task runs in. The four ACP harnesses are unchanged.
- **The task id is the thread's id**, and the answer adds `workspace`. `chat::start_task` opens
  the thread and starts its turn with no socket.
- **A follower task keeps what it last saw of the thread.** It waits on `chat::Registry::changed`
  and reads `Registry::turn`, both in memory. So `GET` and `wait` still read memory, and they still
  answer after the keeper closes. The follower takes the summary over ssh when a turn ends. A later
  turn in the thread makes the task `running` again.
- **A steer is held behind the running turn**, as a turn a person sends is. A thread with no
  keeper starts one, and that awaits ssh. `stop` cancels the turn and leaves the keeper. `DELETE`
  cancels the turn and removes the thread through `write::remove_thread`, as `chat rm` does.

**Y-418 is the ninth, on `terminal.rs`'s licence**: `mic.rs` holds one ssh for as long as a button
is held, and only after the upgrade has answered.

**Y-488 is the tenth, and it is a read on the probe licence.** `POST /api/workspaces/{name}/threads`
lists worktrees over ssh and asks GitHub for each upstream's PR. The page reads it when it opens
and on Refresh, and nothing polls it.

**Y-517 is the eleventh, and it is a read on the probe licence.** `POST /api/placement`
([`placement.rs`](src/placement.rs)) asks each machine with a fresh beat whether it holds the
repository or folder a person picked, for at most 5 s each. The new-session page asks once when it
opens and once when a source is picked, and nothing polls it. A machine that does not answer in time
scores 0 on that term and is never filtered out.

**Y-562 is the twelfth, and it is a read on the probe licence.**
`POST /api/workspaces/{name}/mentions` runs one script in the thread's worktree, or in the
workspace's repository before a thread opens. It lists git's files and the harness's skills. The
composer asks once when a person types `@` or `$`, and holds the answer for five minutes. Nothing
polls it.

**Y-563 is the thirteenth, on the same licence.** `POST /api/workspaces/{name}/commands` runs one
bounded `claude -p` that answers `initialize` and exits. The composer asks once when a person types
`/` at the start of a prompt, and holds the answer for five minutes.

**Y-782 is the fourteenth, and no request awaits it.** After the clone route answers `202`, a task
reads the clone session's pane every 3 s until `git clone` ends, for at most an hour. A person
started that clone, and the task ends with it.

**Y-848 is the fifteenth, on the tasks licence.** `POST /api/delegated/threads` and
`POST …/prompt` await ssh, because each is a write that a delegate sends once. A task reads the
thread's last message and pull request when its turn ends. The delegated `GET`s and the wait read
memory and the store.

**`room_read` waits beside the tasks licence, and holds no ssh at all** (Y-534). Its wait is in
memory, it ends at 50 s or when the daemon shuts down, and a `room_send` spawns its wakes as tasks
rather than awaiting them.

None of the fifteen licenses a **read handler** that awaits ssh, which is still the bug this module
exists to prevent. ADR-0019 sets the test for the next candidate, and it is two halves rather than
one: **a person initiated it, and nothing polls it.** A route a page calls on a timer fails the
second half however it is spelled, and choosing `POST` does not rescue it.

The interval is a constant for the same reason the port is. `ControlPersist=300` means anything under
five minutes keeps every ssh master warm, so the poll makes the fleet *faster* — and because the
`ControlPath` is per-user, a running daemon speeds the CLI up too.

**`ssh` is not the only thing this rule is about, and GitHub is the proof** (Y-172). `GET /api/attention`
reads a `Forge` reading the sweep took; a handler that read GitHub would make three round trips per
browser poll, which is the ssh storm with a different wire in it. **What is different is the
interval, and the GitHub classes are the ones that do not run at `EVERY`.** The fleet poll pays for
itself — `ControlPersist` again — while a GitHub poll warms nothing and is spent from the owner's
own quota, which their `gh` and their `git push` draw on too. GitHub asks for the slower poll itself:
`/notifications` answered **`X-Poll-Interval: 60`** on 2026-08-10, so `EVERY` would poll it at twice
the rate its server requests. `ATTENTION` is five minutes, and the freshness that costs is a field
rather than a lie — the reading carries its own age like every other. **A change to the grant wakes
those classes early** (Y-342), which is the one exception to that clock: a sign-in that showed its
repositories five minutes later would read as a sign-in that failed.

Two measurements from that day worth keeping, because both invert what the obvious worry would be.
`gh search` spends the **GraphQL** budget (5000 points/hour) and **not** the REST search budget —
which is 30 per *minute* and would have been the tight one. **Since Y-342 the two searches are REST
`/search/issues`, which does spend that budget**: two calls per five minutes against thirty a minute.
`/notifications` is `core`, and `/rate_limit`'s own `core.used` field does not move for it; the
response header does. **Read `X-Ratelimit-Used` off the call, not the `/rate_limit` endpoint**, if
this is ever measured again.

**Four states, not three**, and folding any two together is the bug this module exists to avoid:
nobody has looked (`None`), a look succeeded, a look succeeded and a machine within it did not answer,
and *the look itself failed*. I-47 is the same mistake one layer down. All four reach `/api` by name
(`looked` and `reached`), because a client that has to infer a state from a missing field will infer
the wrong one.

**A failed look replaces the previous good one, and that is Y-071's decision rather than an
accident.** Every class-level error here is local and persistent — `tailscale` missing, no config
directory — so retaining a stale reading would hide a fault the operator has to fix, and go on
hiding it. The transient case is a *machine* that did not answer, and that already survives inside a
successful reading. **A malformed workspace file is no longer one of them** (Y-141): it is an entry
of `data` saying `loaded: "no"` with its reason, and the class stays `ok`.

**The GitHub classes are the exception since Y-745.** On 2026-11-12 the owner saw GitHub fail on the
dashboard and work again a few refreshes later. **The cause of those failed reads is not verified.**
Before Y-745 the daemon wrote no journal line for a failed read of the inbox or the repository list,
so no record says which failure the owner saw. The code shows two things, and neither is a cause:

- `github.rs` builds a new `ureq::Agent` for each request, so each request does its own DNS lookup
  and TLS handshake, and one look at the inbox sends three requests. A short network fault has more
  chances to hit a look. That does not make a request fail.
- A 5xx answer from GitHub is a `Status` error. A new `ureq::Agent` for each request does not
  explain one.

The rule treats one failed read as a fault that can pass. So `refresh.rs` keeps the inbox, the
repository list, the hidden organisations and the grant check through **one** failed read:

- The kept reading carries the failure (`Reading::outlive`). The envelope says `looked: "ok"` with
  the failure as `retrying`, and `age_seconds` is still the age of the good read.
- The mark is set once, so the second failed read in a row replaces the reading with the failure.
- No grant and a 401 replace the reading at once. An earlier account's data must not stay.
- The journal has one warning for each kept reading, with the reason and never the token. It
  contains `keeps its last reading through one failed read`. Read those lines on the box to name the
  cause.
- The release read is not kept: a failed release read stays failed
  ([ADR-0027](../../docs/adr/0027-the-appliance-pulls-its-own-update.md) §2).

It needs no counter and no clock. Y-731 reads an unreachable GitHub again after 5 s, so an
unreachable GitHub that stays shows after 5 s. A status error that stays shows one interval later.

## What is already decided

- **The CLI does not go through this.** [ADR-0012](../../docs/adr/0012-the-cli-and-the-daemon-are-two-callers-of-one-library.md):
  `yantra` keeps calling `yantra-core` in-process and keeps working when no daemon is running. The
  aspiration below — every client talking to the daemon — describes M6 onward, not today.
- **The logic is not written here.** `yantrad` becomes an HTTP surface over
  [`yantra-core`](../yantra-core/CLAUDE.md), which already holds the orchestration. If a handler is
  about to contain a decision, that decision belongs in the library, where the CLI can reach it too
  ([ADR-0005](../../docs/adr/0005-core-logic-in-a-library-crate.md)).
- **The CLI is the honesty check.** Anything the web UI can do must be expressible in `yantra`
  first. That is what stops the daemon growing a second, richer API that the CLI cannot reach.
- Stack: `axum` and `tokio`, both in use since Y-069. **One store, and only one**: `src/store.rs` keeps
  a row per Chat thread and a row per clone that Yantra completed in `~/.local/state/yantra/threads.sqlite` ([ADR-0045](../../docs/adr/0045-the-hub-keeps-a-thread-store.md),
  Y-688). It answers the first question about the past, which threads a machine had and what they
  were called, and the store wins over git config for a session id and for the GitHub repository (Y-782). Only `DELETE …/threads/{thread}`
  forgets a row: the web's *Forget thread* and `yantra chat rm --daemon` send it for a `gone` thread. A third table,
  `push_devices`, holds each device that gets Web Push ([ADR-0047](../../docs/adr/0047-the-dashboard-gets-web-push.md)). `rusqlite` with hand-written SQL,
  every call on a blocking thread, and the pragmas on every connection (I-12, I-13, I-14). The daemon
  refuses to start when the store does not open. Everything else is still declared in the workspace
  TOML, derived from tmux, or held in memory and re-read every 30 s.
- **Never store secrets.** Workspaces hold references; the daemon resolves them at launch and never
  writes a value to SQLite, a log, the API, or a terminal stream (root §B4).

## Before writing anything here

M4 is the milestone that needs it. Read [`tracker.md`](../../tracker.md) first — the daemon's shape
depends on decisions that are still open, including the telemetry ADR (Y-020) and whether a session
store is needed at all.
