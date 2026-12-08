# Research notes

Dated evidence gathered before writing code. Each note answers a specific question that blocks a
decision, and ends with sources and access dates.

**Research is evidence, not eternal truth.** These tools (especially the AI agent CLIs) change
monthly. Re-verify anything version-sensitive before relying on it. If a note turns out to be wrong,
correct it in place with a note about what changed and when.

**The `Blocks` column links to ADRs and never names them.** An ADR's subject is written down in exactly
one place — its filename — because this table has now drifted from the ADR numbers twice
([Y-080](../../tracker.md)), both times by carrying a hand-written title that quietly became someone
else's decision. A number with no label cannot say the wrong thing, and a link that stops resolving
is a broken build rather than a reader's problem.

| # | Topic | Blocks | File |
| --- | --- | --- | --- |
| R1 | Tailscale / Headscale machine inventory | [ADR-0013](../adr/0013-the-heartbeat-carries-only-what-placement-scores.md), Q3 | [01-tailscale-inventory.md](01-tailscale-inventory.md) |
| R2 | tmux session control & terminal streaming | M1 tmux primitive, M6 web terminal | [02-tmux-sessions.md](02-tmux-sessions.md) |
| R3 | AI coding agent CLIs — launch / resume / logs | [ADR-0011](../adr/0011-claude-code-runs-as-a-tui-in-tmux.md), Q7, Q9 | [03-ai-agent-clis.md](03-ai-agent-clis.md) |
| R4 | Workspace prior art — Coder, DevPod, devcontainers | [ADR-0007](../adr/0007-workspace-schema-v1.md), Q1 | [04-workspace-prior-art.md](04-workspace-prior-art.md) |
| R5 | Scheduling & placement | M5 | [05-scheduling.md](05-scheduling.md) |
| R6 | Pi 5 feasibility: SSH, PTY, SQLite, hardware I/O | I-12, I-14, I-18, I-19, I-20, M8 hardware | [06-runtime-feasibility.md](06-runtime-feasibility.md) |
| R7 | SSH exec over the system binary | [ADR-0006](../adr/0006-ssh-exec-transport.md) | [07-ssh-transport.md](07-ssh-transport.md) |
| R8 | React + React Compiler + Vite — what "latest" means today | [ADR-0014](../adr/0014-react-with-the-compiler-for-the-web-ui.md), Y-072 | [08-react-and-the-compiler.md](08-react-and-the-compiler.md) |
| R9 | Component libraries, judged on whether the look is swappable | [ADR-0014](../adr/0014-react-with-the-compiler-for-the-web-ui.md), Y-072 | [09-component-libraries.md](09-component-libraries.md) |
| R10 | Claude Code credentials on macOS — is the store a setting? | I-44, Y-122 | [10-claude-code-credentials-on-macos.md](10-claude-code-credentials-on-macos.md) |
| R11 | The appliance's hardware — microcontroller, PCB, or only a printer? And which box, at what price? | Q15, M8, M9 | [11-appliance-hardware.md](11-appliance-hardware.md) |
| R12 | A custom domain over the tailnet, and the certificate Tailscale will not issue | Y-154, M7 | [12-custom-domain-tls.md](12-custom-domain-tls.md) |
| R13 | Everything from the dashboard, and the credential a `git clone` needs | [ADR-0004](../adr/0004-rust-for-the-daemon.md), [ADR-0016](../adr/0016-the-dashboard-writes-and-tailscale-identity-authorises-it.md), Q5 | [13-dashboard-revamp-and-github.md](13-dashboard-revamp-and-github.md) |
| R14 | What Material 3 Expressive is in numbers, and how to build it on the web without a component library | Y-332, D3 §0 | [14-material-3-expressive-on-the-web.md](14-material-3-expressive-on-the-web.md) |
| R15 | T3 Code — what a streaming Chat tab can take from it, and what the licence asks in return | [ADR-0026](../adr/0026-the-chat-is-a-stream-json-bridge-in-the-daemon.md), Y-356 | [15-t3code-for-the-chat.md](15-t3code-for-the-chat.md) |
| R16 | What the first load costs a phone, and the target a byte ceiling should come from | [ADR-0024](../adr/0024-the-dashboard-is-material-3-built-by-hand.md), Y-370 | [16-what-the-first-load-costs-a-phone.md](16-what-the-first-load-costs-a-phone.md) |
| R17 | A microphone that reaches the remote machine, for Claude Code's voice dictation and any other program | Y-415 | [17-remote-microphone.md](17-remote-microphone.md) |
| R18 | One conversation history on every device and every agent harness: a store, Syncthing, ssh reads, a sync tool, or a shared search layer | Y-425, Y-426 | [18-one-conversation-history.md](18-one-conversation-history.md) |
| R19 | Driving every agent harness through ACP — support per harness, session lifetime over ssh, agent-calls-agent tools, and what T3 Code's chat needs | Y-427, Y-428 (no ADR yet) | [19-acp-for-every-harness.md](19-acp-for-every-harness.md) |
| R20 | One chat turn with `claude -p` over stream-json — a permission answered on stdin, interrupt, resume from the newest transcript, and Bash refusing busybox `sh` | Y-356 | [20-claude-stream-json-turn.md](20-claude-stream-json-turn.md) |
| R21 | T3 Code with T3 Connect, its phone apps and its background service, against Yantra feature by feature — where T3 Code is ahead and where Yantra can be better | Y-445 (no ADR yet) | [21-t3code-and-yantra.md](21-t3code-and-yantra.md) |
| R22 | claude-mem as a shared memory across machines — on 2026-10-19 it could not be self-hosted as one shared worker; since 2026-11-20 its server runtime runs on yantra-box with no cmem.ai login (§10) | Y-518, Y-821 (no ADR yet) | [22-claude-mem-shared-memory.md](22-claude-mem-shared-memory.md) |
| R23 | How Coolify, Portainer, Proxmox VE, Home Assistant, Tailscale, Vercel and T3 Code answer five questions (first run, own host, machine page, vocabulary, empty state), and the changes that follow for the Machines, Fleet, setup and Access screens | Y-577 (no ADR) | [23-fleet-dashboards.md](23-fleet-dashboards.md) |
| R27 | Tailscale guest invite links: the device-invites API, its credential, `whois` for a shared-in node, the 443-only policy, Funnel, and what the friend needs | [ADR-0048](../adr/0048-a-guest-joins-a-live-session-by-link.md), Y-838 | [27-tailscale-guest-invite-links.md](27-tailscale-guest-invite-links.md) |
| R28 | Rex, a terminal from the Ghostty team: what it shares with Yantra, where it differs, and the agent-state protocol and restore worth taking | Y-870 | [28-rex-and-yantra.md](28-rex-and-yantra.md) |

> **Note on R6.** It was written on day 0 to answer a language question that
> [ADR-0004](../adr/0004-rust-for-the-daemon.md) settled the same day. What survives is the part that
> was never about a language: SSH multiplexing mechanics, the controlling-terminal requirement for a
> PTY, the SQLite-binding traps behind I-12 and I-14, and the Pi 5 hardware findings that make M8
> smaller than planned.

## The question behind all of it

> What already exists? What should be reused? What should become a plugin?
> **What is Yantra uniquely responsible for?**

R4 is the one that can kill or reshape the project — if Coder already does this well enough for a
personal multi-OS setup, that needs to be said out loud rather than discovered in month four.
