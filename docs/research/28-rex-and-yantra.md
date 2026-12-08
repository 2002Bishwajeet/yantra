# R28 — Rex, a terminal from the Ghostty team, against Yantra

**Asked 2026-12-08 by the owner (Y-870):** "why does this feel like Yantra?" This note compares the
two tools so that the next decisions go where Yantra can be better. It follows the shape of
[R21](21-t3code-and-yantra.md), which did the same for T3 Code.

- **Read against:** the root [README](../../README.md), [architecture.md](../architecture.md),
  [`crates/yantra-core/src/status.rs`](../../crates/yantra-core/src/status.rs) and
  [`tracker.md`](../../tracker.md) on `main` at `93873790`.
- **What was read:** eleven pages of the Rex docs and the Rex home page, on 2026-12-08. The
  [Sources](#sources) list each one. Nothing was installed or run.
- **Every claim says one of:** *docs* (read on superlogical.com) or *Yantra* (read in this
  repository). Rex is new and moves fast, so read the docs again before you build on this note.

## Result

**Rex and Yantra solve the same problem at different layers.** Both keep an agent alive on a machine
while no one watches, and both let a phone pick the session up later. Rex is a terminal: a native app
on libghostty, with its own multiplexer and a server on each machine. Yantra coordinates tools that
already exist: one daemon reaches the fleet over the system `ssh`, and tmux holds each session.
Rex knows nothing about the work in a pane. Yantra has workspaces, the Chat, GitHub and the fleet
view. **Rex competes with the terminal half of Yantra, not with the rest.** Two Rex ideas are worth
taking: an agent that reports its own state, and a restore that brings every pane back with its
agent conversation.

## 1. Who makes it

- *docs:* the home page says "We're the team behind Ghostty, and Rex is built directly on
  libghostty." The footer says "Superlogical™ © 2026."
- **Not found:** the price, the licence, a source repository, a version number and a release date.
  The changelog and `/vision` pages were not read.

## 2. Feature by feature

| Area | Rex (*docs*) | Yantra (*Yantra*) |
| --- | --- | --- |
| What it is | "A new type of terminal." A native app plus a multiplexer. | A control plane for agents across a fleet. It coordinates `ssh`, `tmux` and `tailscale` (§B2). |
| Where the session lives | A Rex server on each machine keeps each terminal, its screen and its history. | A tmux session on each machine. Nothing of Yantra's runs there except the small `yantra-agent`. |
| Who holds the fleet | No one. Each client connects to each server. A client can hold several servers. | One daemon, `yantrad`, on the appliance. It reaches every machine over ssh. |
| Transport | The system `ssh`, recommended (`ssh://[USER@]HOST[:PORT][/SOCKET]`). Also built-in Tailscale, Tailscale Serve, plain HTTP. | The system `ssh` with ControlMaster (I-20), over the tailnet. |
| Clients | Mac, iPhone and iPad, Windows (alpha), the `rex` CLI. "A Linux client isn't available yet." | A web dashboard in any browser, built for 390 px, and the `yantra` CLI. |
| Agents | An agent is a program in a pane. `rex skill setup` installs a skill and a hook for Claude Code and Codex, and a skill for OpenCode and Pi. | Yantra starts agents in tmux, and the Chat drives Claude over stream-json and four harnesses over ACP (ADR-0026, ADR-0033). |
| Agent state | The agent reports it: OSC 7501 with `idle`, `working`, `done`, `blocked` (`permission`, `question`, `auth`) or `error`. It shows on tabs and in the session picker. | Yantra reads it from outside: the tmux pane, `claude`'s registry and, for the trust dialog, the screen (`status.rs`, I-49). |
| Restore | After a restart, sessions, tabs and panes come back. Claude Code comes back in the same conversation, as `claude --resume <id>` with the flags a rule keeps. | tmux keeps the session through a daemon restart. The Chat resumes Claude with `--resume` (ADR-0041). A machine reboot loses the tmux session. |
| Who may connect | "Rex trusts a caller based only on how they connect today." The docs call this a short-term limitation. | A write needs the owner's passkey (ADR-0044). |
| Several people on one machine | A root login server starts one Rex server per OS account, chosen by Tailscale login or uid. | One non-sudo account per agent, and guest links over Tailscale (ADR-0048). |
| Scripting | `rex` CLI with `--json`, Lua in `init.lua` with event hooks, and a Server API. | `yantra` CLI, the daemon's HTTP API and an MCP server. |
| Secrets | Saved restore commands are plain text, and the docs warn that one "can hold a secret". | Workspaces hold references only (§B4). |

## 3. What Yantra can take

1. **Agent state reported by the agent.** OSC 7501 is "a generic terminal protocol" with "no
   Superlogical-specific functionality." Yantra guesses the state from the pane and the registry,
   and `Verdict::Unclear` exists because the two can disagree. A Claude Code hook that writes
   OSC 7501 would put the state in the pane, where tmux can pass it on. This needs a test against a
   real tmux before anyone relies on it: tmux may drop an OSC that it does not know.
2. **Restore after a reboot.** Rex saves each pane's command and brings the agent back in the same
   conversation. Yantra loses a tmux session when its machine reboots. Yantra already keeps the
   Claude session id per thread, so the missing part is the restart, not the bookkeeping.
3. **What not to take.** Rex's own multiplexer and its native clients. Both conflict with §B2 and
   ADR-0004, and the owner reads Yantra from a browser on any device.

## 4. What Yantra keeps

- **One place for the fleet.** Rex has no view across machines. Yantra's daemon has one.
- **Work, not panes.** Workspaces, the Chat, checkpoints, commits and pull requests have no
  counterpart in Rex.
- **Authentication.** Rex trusts the connection. Yantra asks for a passkey.
- **No secret on disk in a workspace.** Rex stores restore commands in plain text.

## Sources

All accessed 2026-12-08.

- Rex home page — <https://www.superlogical.com/rex/>
- What is Rex — <https://www.superlogical.com/rex/docs/what-is-rex>
- Installation — <https://www.superlogical.com/rex/docs/installation.md>
- Remote access on Linux — <https://www.superlogical.com/rex/docs/linux/remote-access.md>
- The `rex` CLI — <https://www.superlogical.com/rex/docs/automate/cli.md>
- Agent skill — <https://www.superlogical.com/rex/docs/automate/agent-skill.md>
- Session restore — <https://www.superlogical.com/rex/docs/features/session-restore.md>
- Program Status Protocol — <https://www.superlogical.com/rex/docs/build/program-status.md>
- Login server — <https://www.superlogical.com/rex/docs/linux/login-server.md>
- Device policy — <https://www.superlogical.com/rex/docs/server/device-policy.md>
- Configuration — <https://www.superlogical.com/rex/docs/customize/config.md>
- Yantra: [README](../../README.md), [architecture.md](../architecture.md), `status.rs`, ADR-0004,
  0026, 0033, 0041, 0044, 0048, [R21](21-t3code-and-yantra.md), at `93873790`.
