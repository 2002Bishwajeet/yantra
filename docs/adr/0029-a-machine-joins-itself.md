# ADR-0029 — A machine joins itself

- **Date:** 2026-09-12
- **Status:** Accepted 2026-09-12, by the owner's rulings in the
  [QA walk-through](../plans/m15-qa-walkthrough.md) §2.5 and §3.5. [Y-387](../../tracker.md) builds it.
- **Reads against** [ADR-0009](0009-machine-names-are-ssh-destinations.md) for who owns the ssh
  config, [ADR-0016](0016-the-dashboard-writes-and-tailscale-identity-authorises-it.md) and
  [ADR-0017](0017-the-forwarded-address-is-the-caller-when-the-hop-is-ours.md) for who the caller is,
  [ADR-0013](0013-the-heartbeat-carries-only-what-placement-scores.md) §4 for `agent.env`, and
  [ADR-0028](0028-yantra-installs-the-bare-minimum-on-a-machine.md) for what crosses ssh.

## Context

On a first install no machine can go green. `ssh::machine_at` passes no user and no key, and leaves
both to the `yantra` account's `~/.ssh/config` (ADR-0009). `yantra ssh-identity` writes a `Host`
block only for a machine a workspace names, and a first install has no workspace. So ssh offers only
its default key names and logs in as `yantra`, which is an account no laptop has. The walk-through
measured this with `ssh -G` on 2026-09-12 (§2.2).

Yantra cannot know the account on the far side. A person can type it into the dashboard, but a typed
name is one more thing to get wrong, and the person must still go to that machine to place the key.

## Decision

**A person runs one command on the new machine, and the machine joins itself.**

1. **`GET /join` serves a POSIX `sh` script** that holds the daemon's own address, its public key
   and its version. The daemon **makes the key on first use**: generation is Yantra's (D2.10, closed).
   `yantra join-script` prints the same bytes.
2. **The script runs as the person, and asks before each root step.** It turns on `sshd`, adds the
   key to that account's `authorized_keys`, offers `tmux` and `git`, and offers `yantra-agent` with
   its unit and an `agent.env` it writes only when absent. On a Mac it cannot turn on Remote Login
   (`systemsetup` needs Full Disk Access), so it names the System Settings step.

   > **2026-09-29, [Y-413](../../tracker.md):** a machine can answer ssh with no `sshd`. Tailscale
   > SSH takes port 22 on the tailnet address inside `tailscaled`, so nothing listens there, and
   > the appliance reaches the machine over the tailnet. When `tailscale debug prefs` shows
   > `RunSSH` and `WantRunning`, the script says so and skips the `sshd` step. Turning `sshd` on
   > there would open port 22 on the LAN for nothing. Tailscale SSH does not read
   > `authorized_keys`, so the key the script places is unused and harmless. The tailnet's SSH
   > policy decides whether the appliance may log in
   > ([Tailscale SSH](https://tailscale.com/kb/1193/tailscale-ssh), read 2026-09-29).

   > **2026-10-31, [Y-574](../../tracker.md):** that policy can be a `check` rule, which waits for
   > a browser sign-in the appliance cannot give. A real appliance then timed out on every call.
   > The script still leaves Tailscale SSH alone at first, then tests a real login from the
   > appliance. Only when Tailscale refuses it does the script offer `sshd`, the key and
   > `tailscale set --ssh=false`, in that order. The port 22 cost above then applies, and the
   > script says so. A machine whose policy allows the appliance changes nothing.
3. **The account is whoever ran the command.** The script sends `POST /api/join` with `{ "user" }`
   and nothing else.
4. **The machine is named from the caller's address, never from the body.** The route is behind
   `allowed()`, and it takes the name from `whois` joined to the tailnet list on the stable id. A
   body with a `machine` field is refused, so a machine can only join itself.
5. **The daemon appends `Host`, `User`, `IdentityFile` and `IdentitiesOnly`** to the `yantra`
   account's config. A config that already names the machine is left as it is, whoever wrote it.
   The join is an event in the notifications ring, and a readiness re-check follows it.

`yantra ssh-identity --machine <m> --user <u>` writes the same block from a terminal.

**A re-join says which account wins** (owner, 2026-09-12: *"dashboard should say it"*). The reply
carries `kept` and `logs_in_as`, the account `ssh -G` resolves for the machine. When that is not the
account that joined, the script warns and exits 1, and the event says the same. The block stays as
it was. A block `yantra ssh-identity` wrote earlier with no `User` therefore stays wrong until the
owner edits it.

**`yantra-agent` runs as a systemd `DynamicUser`** (owner, 2026-09-12). Its unit carries
`DynamicUser=yes`, not `User=yantra`, so no machine gains an account for it. The agent writes
nothing to disk, and systemd reads `/etc/yantra/agent.env` as root before it drops privileges. The
appliance keeps its `yantra` account, because `yantrad` runs as it.

> **2026-11-08, [Y-665](../../tracker.md):** [ADR-0042](0042-the-proxy-hop-is-proved-by-the-kernel.md) amends decision 3 for a join on the hub: an account on the hub joins through the socket. Since agent sessions run on the hub under their own account, a local process is no longer the owner, so the kernel, not the address, proves the `tailscale serve` hop.

## Consequences

- **The daemon writes a second file.** ADR-0004's amendment says it writes one. That file is
  configuration, and so is this one: the `yantra` account's `~/.ssh/config`, which ADR-0009 already
  made the authority on every name.
- **A `GET` can make a key.** `GET /join` is authorised like a write for that reason.
- **Nothing crosses ssh.** The person runs the script in their own terminal, so ADR-0028 §6 stands.
- **A machine joined twice under two accounts keeps the first.** The config already names it, so
  the second account is reported and not written. The owner edits the file to change it.
- **The command is `curl -fsSL https://<name>.<tailnet>.ts.net:8443/join | sh`**, on the port
  `install.sh` gives `tailscale serve` (Y-384), or `http://<tailnet address>:7717/join`.
- **The macOS half is not measured.** Remote Login detection and the LaunchAgent for `yantra-agent`
  were written from Apple's documentation, and no Mac has run them yet.

> **2026-11-09 ([Y-681](../../tracker.md)): a join from another machine carries a code.** Decision 3
> trusted any caller from the owner's node, and an agent account on that node is not the owner. So
> [ADR-0044](0044-a-write-needs-the-owners-passkey.md) decision 13 adds a one-time code from a
> signed-in *Add a machine* screen. Decisions 3 and 4 otherwise stand. The hub's own join keeps
> ADR-0042's socket path, with no code.

> **2026-11-09 ([Y-667](../../tracker.md)): a Mac also gets a LaunchAgent for its tmux server.**
> [R24](../research/24-decision-and-practice-audit.md) found that this ADR does not record it. Since
> Y-632, `tmux::login_server` writes `~/Library/LaunchAgents/io.github.2002bishwajeet.yantra-tmux.plist`
> where it is absent or differs, and loads or kickstarts it in `gui/<uid>` over ssh, without root.
> [ADR-0018](0018-the-tmux-server-carries-the-macos-login-session.md)'s 2026-11-09 note puts its
> server on the socket `-L yantra` and sets `ProcessType` to `Interactive`.

> **2026-12-01 ([Y-819](../../tracker.md)): an owner's join may replace the account, and the agent
> account's Claude tools come in two layers.**
>
> **Status:** accepted by the owner 2026-12-01.
>
> **What changed upstream.** When this ADR was written, the account that joined was the account that
> did the work. Since 2026-11-04 the owner wants agents to run as an account with no sudo, and the
> laptop had already joined as the owner's own admin account. Decision 5 keeps the first account, so
> the *account without sudo* Fix had no step to give. Decision 5 was right for its time. Its premise,
> one account for each machine for good, no longer holds.
>
> **1. A join with an owner's code may replace the account.**
>
> - The owner asks for the replacement on a signed-in screen, and the code carries that request
>   ([ADR-0044](0044-a-write-needs-the-owners-passkey.md) decision 13). The body is still `{ "user" }`
>   and the code. A machine cannot ask for the replacement by itself.
> - A code from *Add a machine* does not replace. With that code, the re-join rule above stands: the
>   hub keeps the first account, warns, and the script exits 1.
> - The hub's own join has no code (ADR-0042), so it replaces nothing.
> - The daemon changes the `User` line of the `Host` block that names the machine, and no other
>   line. It does this also when the owner wrote the block, because the owner's sign-in asked for
>   it. This is the one exception to "a block the owner wrote is never rewritten"
>   ([ADR-0009](0009-machine-names-are-ssh-destinations.md)). A block with a pattern, and `Host *`,
>   are not touched.
> - The reply still carries `logs_in_as`. When ssh does not resolve the new account after the
>   change, the script warns and exits 1, as before.
> - `yantra ssh-identity` does not change. It still rewrites nothing.
>
> **2. The old account's work stays where it is.** The join moves nothing and ends nothing.
>
> - A workspace whose path is in the old account's home keeps that path until the owner moves it.
>   The new account cannot read it. The dashboard says that the workspace is on the old account, and
>   it does not start it.
> - A live session keeps running in the old account's tmux server. The hub now logs in as the new
>   account, so it cannot see or attach to that session. The screen that gives the code names the
>   live sessions on that machine before the owner copies the command. The owner ends them, or
>   attaches from the old account by hand.
> - A Chat thread keeps its row and its path. The dashboard says that the thread is on the old
>   account, and it runs no turn on it.
> - The hub's key stays in the old account's `authorized_keys`. The hub does not use it after the
>   change.
>
> **3. The Claude tools come in two layers, and nothing is copied between accounts.** Owner: *"a
> centralized thing that each and every Claude can use"*, with *"global and localized or per user
> tools"*. The paths below are from Claude Code's
> [settings documentation](https://code.claude.com/docs/en/settings), read 2026-12-01. Check them
> again before the build (§B0).
>
> - **The machine layer.** The Y-819 command writes it once, with sudo, and every account on the
>   machine reads it. A second run changes nothing that the first run wrote.
>   - Settings: `/etc/claude-code/managed-settings.json` and `managed-settings.d/*.json` on Linux,
>     `/Library/Application Support/ClaudeCode/managed-settings.json` on a Mac. They can hold
>     `enabledPlugins`, `extraKnownMarketplaces`, `permissions`, `env` and `hooks`.
>   - Skills: `/etc/claude-code/.claude/skills/<name>/SKILL.md`.
>   - Instructions: `/etc/claude-code/CLAUDE.md` on Linux,
>     `/Library/Application Support/ClaudeCode/CLAUDE.md` on a Mac.
>   - MCP servers: the `managedMcpServers` key in the managed settings. It adds servers, and it
>     takes remote `https` servers only. Yantra does **not** write `managed-mcp.json`. That file is
>     exclusive, so it would block each account's own servers.
> - **The account layer.** Each agent account's own `~/.claude` adds what only that agent has: its
>   own MCP servers, extra plugins and skills. A local `stdio` MCP server goes here, because the
>   machine layer cannot hold one.
> - **Plugins are enabled once and fetched by each account.** A managed `enabledPlugins` entry
>   enables a plugin for every account. Each account still fetches its own copy into
>   `~/.claude/plugins/`. The documentation describes no shared install, so Yantra does not rely on
>   one.
> - **No credential goes in the machine layer** (§B4). The command writes no token, no login file and
>   no plugin data. Each account signs in itself. The command installs every plugin, then prints one
>   login line for each plugin or MCP server that asks for a sign-in. The owner accepted this rule in
>   place of a list of plugins that need a sign-in.
> - **The machine layer binds every account on the machine, the owner's own account too.** An
>   account cannot override a managed scalar key. So the layer holds additions only: skills,
>   plugins, `CLAUDE.md` and remote MCP servers. It holds no restrictive policy.
>
> **4. The command runs with sudo, and it is not the join script.** This is a new trust step.
> Decision 2 stands for the script that the hub serves: it runs as the person, and `join.sh` still
> refuses root. The Y-819 command is a separate command. The owner runs it by hand on the machine,
> from a Yantra binary that the owner installed there. The hub does not serve it, and nothing pipes
> it into a root shell. It creates the account and writes the machine layer as root. It then runs
> the join as the new account, so decision 3 holds: the account is whoever ran the join.
>
> **Not decided.**
>
> - What fills the machine layer on the first run: the `~/.claude` of the account that runs the
>   command, or a list that the owner gives.
> - How the dashboard learns the name of the old account. The daemon keeps no fleet state (§B1), and
>   the new account possibly cannot read the old home to ask who owns a path.
> - Whether the command removes the hub's key from the old account's `authorized_keys`. Until then
>   the key stays.
> - How the owner moves a workspace or a Chat thread to the new account. Today the owner does it by
>   hand.
> - Which file the command writes on a Mac. On Linux it can write its own file in
>   `managed-settings.d/` and leave a person's `managed-settings.json` alone. The Mac's skills path
>   and a Mac `managed-settings.d/` were not checked, and no Mac has run this.
> - One machine layer for the whole fleet. This amendment writes one layer on each machine.
>   [Y-821](../../tracker.md) decides shared memory, and Y-819 copies no memory.
> - A way for the hub's own join to replace the account on the hub.
