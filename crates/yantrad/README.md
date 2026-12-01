# yantrad

The Yantra control-plane daemon: machine inventory, workspaces, session state, placement. Every
client — CLI, web UI, hardware panel — talks to this and nothing else.

It serves `/healthz`, a read-only JSON API, the writes that act, and the dashboard itself. A
background task keeps machines, workspaces and sessions in memory with the age of each reading, so
no *read* ever waits on ssh. The CLI calls [`yantra-core`](../yantra-core/README.md) in-process and
keeps working with no daemon running — that is a decision, not a gap
([ADR-0012](../../docs/adr/0012-the-cli-and-the-daemon-are-two-callers-of-one-library.md)).

Every route below has a CLI equivalent, except `POST /api/viewing`, `GET /api/here` and the two `carry` routes, and that is the rule rather than a coincidence: anything the
web UI can do must be expressible in `yantra` first, which is what stops the daemon growing a richer
API the CLI cannot reach.

| Route | CLI equivalent |
| --- | --- |
| `GET /api/machines` | `yantra ls machines` |
| `GET /api/workspaces` | `yantra ls workspaces` |
| `GET /api/sessions` | `yantra ls sessions` |
| `GET /api/workspaces/{name}/status` | `yantra status <name>` |
| `GET /api/readiness` | `yantra doctor` |
| `GET /api/machines/{name}/readiness` | `yantra doctor <machine>` |
| `GET /api/attention` | `yantra ls attention` |
| `GET /api/readiness/github` | `yantra github status` |
| `GET /api/readiness/proxy` | — |
| `GET /api/github` | `yantra github status` |
| `POST /api/github/login` | `yantra github login` |
| `DELETE /api/github` | `yantra github logout` |
| `GET /api/repos` | `yantra ls repos` |
| `GET /api/repos/hidden` | — |
| `POST /api/workspaces` | `yantra new` |
| `PATCH /api/workspaces/{name}` | `yantra edit` |
| `POST /api/workspaces/{name}/up` | `yantra up` |
| `POST /api/workspaces/{name}/down` | `yantra down` |
| `DELETE /api/workspaces/{name}` | `yantra rm` |
| `DELETE /api/machines/{machine}/sessions/{session}` | `yantra kill` |
| `POST /api/machines/{machine}/probe` | `yantra probe` |
| `POST /api/machines/{machine}/dirs` | `yantra ls dirs` |
| `POST /api/placement` | `yantra why --repo` / `--path`. Both call `placement::ask`; the CLI has no `folders` override, so it finds each clone folder on the machine (Y-517) |
| `POST /api/workspaces/{name}/resume` | `yantra resume` |
| `POST /api/workspaces/{name}/logs` | `yantra logs` |
| `POST /api/workspaces/{name}/mentions` | **None**: a terminal cannot mean it. The Chat composer's `@` files and `$` skills, for `{harness, thread?}` (Y-562, a `POST` for ADR-0019's reason) |
| `POST /api/workspaces/{name}/commands` | **None**: a terminal cannot mean it. Claude's slash commands for the Chat composer's `/`, for `{harness, thread?}`; an ACP harness gets `[]`, since its list comes on the chat socket (Y-563, a `POST` for ADR-0019's reason) |
| `POST /api/workspaces/{name}/threads` | `yantra chat ls` (a `POST` because it asks the machine and GitHub, ADR-0019). Each thread answers `id`, `branch`, `worktree`, `issue`, `title`, `from`, `state`, `since` and `pr` |
| `GET /api/workspaces/{name}/threads` | The thread menu's live state: `[{id, state, since}]` for the threads the daemon holds, from memory with no ssh (Y-649) |
| `GET /api/threads?q=` | **None**: a terminal cannot mean it. The palette's thread search: `[{workspace, machine, id, title, status, seen}]`, the 20 newest whose title holds `q`, from the thread store with no ssh, so a thread of an offline machine is found. Home threads are left out until `/w/$name` opens them (Y-689, Y-699). `503` when the daemon keeps no store |
| `POST /api/workspaces/{name}/threads/new` | `yantra chat new --issue` |
| `POST /api/workspaces/{name}/threads/{thread}/message` | `yantra commit --draft` |
| `POST /api/workspaces/{name}/threads/{thread}/commit` | `yantra commit [-m MSG]` |
| `POST /api/workspaces/{name}/threads/{thread}/push` | `yantra push` |
| `POST /api/workspaces/{name}/threads/{thread}/pr` | `yantra pr open`; an optional `{"title", "body"}` body is `--title` and `--body`. Answers `{number, url, created, repo}`; `409` for no grant, an unpushed or diverged branch, a remote off github.com, a remote that names another repository than the thread's (the CLI does not check this), a repository the grant cannot see, or a GitHub `422` |
| `POST /api/workspaces/{name}/tokens` | `yantra tokens`; an optional `{"since": <RFC 3339>}` body is the dashboard's window and has no CLI flag (Y-354) |
| `GET /api/workspaces/{name}/repair` | — (`cat` the file the refusal names) |
| `POST /api/workspaces/{name}/repair` | `yantra repair` |
| `GET /api/about` | `yantra about` (the build; uptime, addresses, tailnet and whether a relay is held are the daemon's), and `yantra update --check` for `published` — the newest release, read hourly (Y-367) — and `update`, how far `yantra-update.service` has got, read from `/run/yantra-update` (Y-612) |
| `GET /api/ssh-identity` | `yantra ssh-identity` (the read half — a GET makes no key) |
| `GET /api/here` | no verb, because a terminal already runs on the machine it would name; names the tailnet machine the request came from, found by the caller's node id from `whois` and not by address (I-5, I-52); authorised like every route, and 503 when the last tailnet look is missing or failed |
| `GET /join` | `yantra join-script` (outside `/api`; makes no key, `yantra ssh-identity` does) |
| `POST /api/join` | `yantra ssh-identity --machine <m> --user <u>`, with the machine taken from the caller |
| `POST /api/join/forget-host-key` | `yantra forget-host-key <machine>`, with the machine taken from the caller |
| `GET /api/notifications` | `yantra ls notifications` (which says where the daemon's list is) |
| `GET /api/pulls` | no verb, because it reads the PR watch's memory and asks GitHub nothing: each watched PR's checks with their output, its reviews and its line comments, for the Chat's Checks (Y-512, Y-495) |
| `POST /api/machines/{machine}/dirs` with `make` | `yantra ls dirs --make` |
| `POST /api/machines/{machine}/clone` | `yantra clone`; after `git clone` exits 0, the daemon also records which github.com repository it cloned into the path |
| `POST /api/tasks`, `GET /api/tasks`, `GET /api/tasks/{id}`, `POST /api/tasks/{id}/steer`, `GET /api/tasks/{id}/wait`, `POST /api/tasks/{id}/stop`, `DELETE /api/tasks/{id}` | `yantra mcp`'s tools — `start_task`, `list_tasks`, `task_status`, `steer_task`, `wait_task`, `cancel_task`, `remove_task` (ADR-0033, Y-435, Y-454). The `GET`s read memory |
| `POST /api/mcp` | `yantra mcp`'s `room_send`, `room_read`, `room_info` and `room_status`, which forward here. MCP over HTTP for agents in a room: a Chat turn reaches it through `--mcp-config`, and a message wakes an idle Claude thread (ADR-0038, Y-534). An agent token reaches a room only when the room's file names its workspace, and cannot make one (Y-784). `GET` is `405` |
| `POST /api/rooms/{room}/resume` | `yantra room resume` (204; a room this daemon does not hold is `404`; the owner only, and an agent token is `403`, Y-783) |
| `POST /api/rooms/{room}/messages` | `yantra room post` (`{seq, delivered}`; the owner writes into a room, labelled `owner on <machine>`, and its count goes to 0; `404` for a room it does not hold, `400` for an empty text or one over 16 KiB; Y-536. An agent token's post counts as an agent's message, and a paused room answers it `409`; Y-783) |
| `GET /api/rooms`, `GET /api/rooms/{room}` | `yantra room ls` and `yantra room show`, and the dashboard's Rooms screens (Y-536, Y-550). The rooms with their budget, pause and members, and one room's messages and its members' `presence` (Y-551). Memory, owner-only |
| `GET /api/rooms/{room}/events` | no verb; the dashboard's long-poll. `?after=<seq>&wait=<s>` answers `{messages, presence, last}` when a message after `after` exists, a message arrives, presence changes or `wait` runs out. `wait` above 50 is `400`, a room it does not hold `404`, a daemon that shuts down `503`. Memory, owner-only (Y-551) |
| `POST /api/rooms` | `yantra room new` (201 with the summary; writes the room's definition, ADR-0039, Y-550). The body may list `workspaces`: more workspaces whose agent tokens reach the room (Y-784) |
| `PATCH /api/rooms/{room}` | `yantra room edit` (`{brief}`, where `null` clears it; an undefined room is `404`) |
| `DELETE /api/rooms/{room}` | `yantra room rm` (`{"removed": bool}`, as the workspace delete answers) |
| `POST /api/carry`, `POST /api/carry/{id}` | — (the browser keys a page on `:7717` hands to itself on `:8443`: an object of strings, at most 1 MiB, answered `{id}`; the second answers it and leaves it until it expires, so a take whose answer is lost can ask again, and an expired or unknown id is a JSON `404`. In memory only, at most 8 slots of 5 minutes, never logged, Y-652) |
| `GET /api/layout`, `PUT /api/layout` | `yantra layout show` and `yantra layout set` (the dashboard layout in `~/.config/yantra/dashboard.json`; a `PUT` at a stale `rev` is `409` with the current layout, ADR-0036, Y-515). The `GET` is not gated |
| `GET /api/machines/{machine}/chat` | `yantra chat new --home <machine>` starts one. A home thread: Claude in the joined account's `$HOME`, with no workspace, worktree or checkpoint (ADR-0046, Y-699). A bad machine name is `400` before the upgrade |
| `GET /api/machines/{machine}/threads`, `POST /api/machines/{machine}/threads/new`, `DELETE /api/machines/{machine}/threads/{thread}` | no verb for the list; `yantra chat new --home --daemon` for the `POST` (`{prompt}`, answered `{thread, machine}`). The store's threads of one machine, home threads among them with `workspace: null`; the `DELETE` removes a home thread's keeper, journals and row and no file in `$HOME`. A daemon with no store is `503` (ADR-0046, Y-699) |
| `GET /api/workspaces/{name}/chat` | **None yet for a turn**, which breaks the rule above: an open gap, not a decision. `yantra chat new` and `chat ls` open and list threads (Y-488). A WebSocket for the dashboard's Chat tab; each turn runs the thread's harness in its own worktree: `claude -p`, or an ACP agent (ADR-0026, ADR-0033, Y-356, Y-434). A keeper on the machine holds the turn, so it outlives the socket and the daemon (ADR-0035, Y-447) |
| `POST /api/update` | `yantra update` (202 with no body; the daemon creates the trigger `yantra-update.path` watches, and a box with no updater is `409`, ADR-0027 §3) |
| `GET /api/machines/{machine}/mic` | — (a WebSocket that carries push-to-talk audio into `pw-cat`, ADR-0031 §5) |
| `POST /heartbeat` | — (`yantra-agent` posts it every 10 s) |

The `/api/…` routes that write are authorised by Tailscale identity
([ADR-0016](../../docs/adr/0016-the-dashboard-writes-and-tailscale-identity-authorises-it.md)): the
source address is resolved live, and anything that is not this owner's own untagged node is refused
`403`. A `tailscale` that cannot answer is **`503`** — nothing was decided about the caller, so
blaming them would be a lie about which thing broke.

**Which address that is depends on the door**
([ADR-0042](../../docs/adr/0042-the-proxy-hop-is-proved-by-the-kernel.md)). The daemon also listens
on a Unix socket, `/run/yantra/yantrad.sock`, and `tailscale serve` proxies to it. On TCP the peer is
the caller and `X-Forwarded-For` is never read; a peer that is this machine's own address is a
**`403`** that names the socket. On the socket the kernel names the account. Root is the `serve` hop,
and its one forwarded address is the caller. The account `YANTRA_PROXY_ACCOUNT` names, such as `caddy`, is a
proxy with the same rules. The daemon's own account, or a member of the `yantra`
group, is this machine. Any other account may only join itself. A forwarded value that is not
exactly one address is a **`503`** — nothing was decided, and the caller did not write it.

`PATCH /api/workspaces/{name}` rewrites only the fields the body names, and answers the workspace as
it now reads — the same shape `POST /api/workspaces` answers with. `"startup": null` clears the
startup command and an absent `startup` leaves it alone; a body naming no field at all is a `400`.
It is also the one route that **refuses** on purpose: changing `machine` while a tmux session is open
on the machine being left is a **`409`**, because the session would stay behind where `down`,
`resume`, `status` and `logs` no longer look and each would report it as absent. A machine that could
not be asked is a **`503`** rather than a move — an unreachable machine can be holding that session
just as well as a reachable one, so a typo in `machine` is unfixable while its machine is asleep, and
there is no override.

```json
PATCH /api/workspaces/site   {"repo": "/home/<user>/code/site", "startup": null}
```

`up`, `down` and `resume` refuse in the same three shapes, and every error they can carry is named
one at a time (Y-135). A **`409`** is a refusal about state — the world already answers and a person
changes that answer: an agent holding at claude's trust dialog, one that is not logged in, a session
opened as a shell with no conversation to continue, a workspace that runs something of its own, a
`repo` the machine does not have. A **`503`** is nothing decided at all — ssh, tmux, terminfo, a
status that could not be read. A **`500`** is left for what is this daemon's own fault. Before this
every error but a workspace's fell through to `500`, and the dashboard reported a crash where a
human had simply not yet answered a dialog on their own machine.

`POST /heartbeat` answers **`204` with nothing in it** and
always will — a reply the agent could act on would make the agent something other than a reporter
([ADR-0013](../../docs/adr/0013-the-heartbeat-carries-only-what-placement-scores.md)). The body names
no machine: the beat is attributed to whichever peer holds the address it arrived from, and one from
an address no peer holds is refused with `403`.

`GET /api/machines` is where those beats are read back. Each machine carries the latest one and how
long ago it arrived, and a machine nothing has ever been heard from carries **`null`** rather than a
row of zeros — the two send a person to different places. The daemon names no display state: it
serves the age and Tailscale's `online`, and the dashboard turns those into ADR-0013 §7's four. The
beat is the one thing on this route that `yantra ls machines` cannot yet show. Each machine also
carries `hub`: `true` for the node that holds an address the daemon is bound to, which is the
appliance itself (Y-582).

```json
{"name": "cachyos-g14", "online": true, …,
 "heartbeat": {"age_seconds": 1, "arch": "x86_64", "labels": ["gpu", "podman", "tmux"],
               "free_ram_mb": 7866, "free_disk_mb": 361282, "cpu_busy_pct": 8, "power": "ac"}}
```

`GET /api/readiness` is [D2](../../docs/design/02-setup.md) §3.1's checks per machine, swept in the
background like every other read, and `GET /api/machines/{name}/readiness` is one machine of it. The
sweep asks the machines a workspace names and each online Linux or macOS machine you own on the
tailnet. The daemon keeps
the latest check of each machine in memory, with its own `age_seconds`, so a later sweep that skips
the machine or fails does not lose it. A restart empties that memory, so the daemon checks the hub
at each start, before the first sweep (Y-830). The first sweep waits for the first machines reading. A machine no check has reached is a `404` here even though
`yantra doctor <machine>` would go and ask it. Each check that ran a step carries `took_ms`,
and a check with no step leaves the key out.

**`heartbeat` is the one check these routes answer and the terminal cannot.** The library reports it
*unknown* from every caller it has, because the beats are in this process and nothing persists them;
here a beat that arrived is *present* with its age, a machine that has never beaten is *absent*, and
one the tailnet list does not hold stays *unknown* — the beats are keyed on the node id, and a report
names a machine the way a workspace does.

`GET /api/attention` is what is waiting for the owner on GitHub: pull requests wanting their review,
issues assigned to them, and the number of unread notifications. The daemon reads GitHub's REST API
with a grant of its own — an OAuth App token from the device flow, held in memory and written beside
the relay in `/etc/yantra/daemon.env`
([ADR-0023](../../docs/adr/0023-the-github-grant-lives-beside-the-relay.md)). **No grant is
`looked: "failed"` carrying the remedy**, never an empty inbox: nothing waiting is something a person
acts on, and the two must not read alike.

`POST /api/github/login` starts that device flow and answers the code to type at github.com; the
daemon polls, and `GET /api/github` says when the grant is live — `connected`, the login, the profile
image URL, the scopes, whether a sign-in is pending and `expiring` when the last one got a token that expires, never the token. `DELETE /api/github` removes it. `GET /api/repos`
is every repository the grant can see, swept every five minutes and filtered in the browser.
`GET /api/repos/hidden` names each organisation that owns none of them (Y-629). It reads `GET /user/orgs` and the public memberships from `GET /users/{login}/orgs`, because GitHub can leave out an organisation that restricts the app. A private membership in such an organisation stays unnamed.

**It is polled every five minutes rather than every thirty seconds**, which is the one read that
departs from the fleet's interval. The fleet poll pays for itself by keeping the ssh masters warm;
this one warms nothing and spends a quota that is not Yantra's — the owner's own `gh` and `git`
draw on the same token. GitHub asks for it directly: `/notifications` answers `X-Poll-Interval: 60`,
so the fleet's interval would poll it at twice the rate its own server requests.
An unreachable GitHub is read again after 5 s, doubling up to the normal interval, and an answer of
any kind waits the full interval (Y-731).
**One failed GitHub read does not replace the last good reading** (Y-745). The answer stays
`looked: "ok"` with the good read's `age_seconds`, and `retrying` carries why the newest read failed.
The second failed read in a row is `looked: "failed"`. No grant and a refused grant are `failed` at
once. The inbox, the repository list, the hidden organisations and the grant check follow this rule.
The journal has a warning with the reason for each kept reading. Why the owner's reads failed is not
verified: [`CLAUDE.md`](CLAUDE.md) says what is known.
`GET /api/readiness/github` is a check about **this** host (Y-175, Y-342): whether the grant the
daemon holds is present and still accepted. It is a route of its own rather than a tenth check on
every report, since an answer about this machine copied onto each machine's card claims something no
ssh session asked. Two of its answers are earned — no grant, and a grant GitHub refused — and every
other failure is *unknown*, because a GitHub that could not be reached says nothing about the grant.

```json
{"looked": "ok", "age_seconds": 3,
 "data": {"check": "github", "state": "present",
          "detail": "GitHub accepts the grant, signed in as octocat"}}
```

`GET /api/readiness/proxy` is the second check about this host (Y-777), with the same shape and
the name `proxy-admin`. It is *absent* when Caddy's admin API answers on `127.0.0.1:2019` while the
daemon trusts a proxy account, because any account on the box can then act as that proxy. The detail
names the fix: `admin off` in the Caddyfile's global block, and a restart of Caddy.

Every answer names which of three states it is in, so an empty list is never mistaken for a fault:

```json
{"looked": "ok",     "age_seconds": 6, "data": [ … ]}
{"looked": "failed", "age_seconds": 3, "error": "…"}
{"looked": "never"}
```

Run it with `yantrad`. It listens on **port 7717**, on the addresses Tailscale says this machine
holds, and refuses to start if it cannot learn them. There is no flag to change either: where it
listens is the first boundary. The second is the owner's passkey
([ADR-0044](../../docs/adr/0044-a-write-needs-the-owners-passkey.md)). A browser signs in once per
device and every `/api` request then carries a session cookie; with none it gets a **401**. On the
hub, `yantra passkey code` makes the code that enrols a device, and `yantra passkey list`,
`yantra passkey remove` and `yantra session revoke` manage them over the socket.

`yantra session read <name>`, or Settings, Devices in the dashboard, makes a session that only
reads. Its token shows once. It passes on a `GET` from the owner's own node for 30 days, and every
write, socket, MCP call, passkey route and session route answers **403**. The build loop keeps one
in `~/.config/yantra/walk-session`, mode `0600`, and reads the box's pages with it.

The passkey belongs to the dashboard's name, `https://<MagicDNS>:8443` by default. To serve it on
a name you own, set `YANTRA_ORIGIN=https://yantra.example.com` in `/etc/yantra/daemon.env`. It holds
one https origin with no path, and a bad value stops the daemon at start. **Changing it costs every
passkey**: each device enrols again on the new name.

`YANTRA_WEB` points it at a directory of built assets. Unset it and the API serves alone and `/`
says how; point it at a directory with no `index.html` and it refuses to start rather than answering
404 to everything, which reads as a broken dashboard instead of a typo in one variable. **A
directory that vanishes after that check is a `503` and a log line**, never a blank page and never an
exit: the API, the heartbeat and the terminal socket are still serving, and only the dashboard's
files are gone.

For the M7 appliance there is a second way, and it is a cargo feature that is **off by default**:
`just appliance-embedded` builds `yantrad --features embed-dashboard`, which compiles `web/dist`
into the binary so a Pi 5 gets one file to copy instead of a binary, a directory and a variable. The
default build is byte-for-byte unaffected and still needs no Node — R-24, and `just no-node` is the
check that keeps it true. **A directory that was named still wins, and a wrong one is still a
refusal**: the copy inside the binary cannot be mistyped and the variable can, so the fallible half
keeps the refusal rather than being quietly papered over by a stale dashboard.

`YANTRA_NTFY_URL` points it at a relay to publish session changes to, and `YANTRA_NTFY_TOKEN`
authenticates against one that is protected. Unset the first and the daemon sends nothing, which is
not an error; the token is read from the environment and from nowhere else — never a workspace field,
never a log line, never the API. `yantra notify` publishes to the same channel by hand, which is how
a box with no screen proves the topic works. See
[`docs/development.md`](../../docs/development.md).

**One file holds them on the appliance**, and it is the exception
[ADR-0021](../../docs/adr/0021-the-relay-is-written-to-an-environment-file.md) records rather than a
change to the sentence above: `/settings` and `yantra relay` write `/etc/yantra/daemon.env` — `0600`,
owned by the account this daemon runs as — and [`yantrad.service`](yantrad.service) hands it back
through `EnvironmentFile=`. The token is in plain text there, whoever can read that file has it, and
nothing reads it back over the API. The daemon takes a new relay **at its next start**.

It speaks **plain HTTP and always will**. TLS belongs to `tailscale serve`, which already holds and
renews a certificate for the machine's `*.ts.net` name — `just https` puts the dashboard on
`https://<machine>.<tailnet>.ts.net:8443/`, which is what a phone needs and what the PWA's secure
context requires. `GET /api/about` names that origin as `https`, and a dashboard opened on `:7717`
moves there once the origin answers (Y-652). The daemon does not redirect: agents post heartbeats to
`:7717`, and it cannot see whether `serve` runs. One caveat, measured: a proxied write arrives from the *proxy's* address, so
ADR-0016's identity check sees the machine running the proxy rather than the caller. See its
amendment and [`docs/development.md`](../../docs/development.md).

It keeps one file of state, `~/.local/state/yantra/threads.sqlite`: a row per Chat thread, so the
thread list and the titles work while a machine is offline ([ADR-0045](../../docs/adr/0045-the-hub-keeps-a-thread-store.md)).
A row also holds the thread's GitHub repository, and a second table records each clone that Yantra
completed. The PR routes write only that repository, whatever the remote in git config says.
It holds no message and no secret, and the daemon refuses to start when it does not open.

[tracker.md](tracker.md) collects what research already settled about it — SQLite handling, scheduling
determinism, PTYs. The SQLite rules bind [`src/store.rs`](src/store.rs). See [../../tracker.md](../../tracker.md) for
where this sits in the roadmap.
