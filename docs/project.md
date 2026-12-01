# The project

Status, principles, layout, stack and the name. The [README](../README.md) is the short version.

## Status

🚧 **You can use Yantra from the CLI and from a browser, against real machines, with a real agent.**
M0–M5 and M11–M13 are closed. M14 rebuilt the dashboard in Material 3 Expressive and is not closed
yet ([`web/README.md`](../web/README.md)). M6 waits for one run at the Mac's own keyboard. M7 waits for
hardware that is not on the tailnet yet. The owner deferred M10 by choice.

`yantra up <workspace>` opens a tmux session in a repo on a machine that it reaches over SSH. The
command is idempotent: if you run it twice, it attaches and does not duplicate. With `--agent claude`
it starts Claude Code in that session. `logs`, `status` and `down` watch the session and stop it. We
verified all four end to end against a live Claude Code on a real machine, not a stub.

`yantrad` serves that same work to a browser. The page at `/` opens on what needs you. It shows the
pull requests and issues that GitHub waits on, and it reads them with a grant that the daemon holds
from the device flow ([ADR-0023](adr/0023-the-github-grant-lives-beside-the-relay.md)). It also
shows every tmux session on the fleet, whether a workspace names it or not. A workspace page carries
the agent's chat, a live terminal, the transcript and what the session spent. You can dictate into the
chat: hold the microphone button, and a local speech model on the box writes your words at the caret
([ADR-0043](adr/0043-dictation-runs-a-local-speech-model.md), [`yantra-stt`](../crates/yantra-stt/README.md)). The daemon listens on
this machine's Tailscale addresses and refuses to start anywhere else. Still ahead are the always-on
box, the hardware, and placement. Placement means that Yantra picks the machine for you, and you do
not tap one from a list.

**Start here → [`tracker.md`](../tracker.md).** It is the single source of truth for what is decided,
what is in progress, and what is still an open question.


## Principles

- **Orchestrate, don't reinvent.** SSH, tmux, Tailscale, Docker and ntfy already work. Yantra conducts them.
- **Workspace-first.** The unit of thought is a project you are continuing, not a host you are connecting to.
- **Walking skeleton first.** One thin end-to-end path that works badly beats four layers that work perfectly and never meet.
- **Local-first, over Tailscale.** No cloud dependency, no public exposure.
- **The CLI is the API's first client.** No UI until the CLI is good.
- **Hardware is earned.** The appliance comes after the software is boring.

## Layout

| Path | What |
| --- | --- |
| [`tracker.md`](../tracker.md) | **Project state** — milestones, task board, decisions, open questions |
| [`docs/vision.md`](vision.md) | The destination: full scope, first-class objects, 9-phase roadmap |
| [`docs/brainstorm.md`](brainstorm.md) | The founding intent document, archived unedited |
| [`docs/architecture.md`](architecture.md) | **How it fits together** — diagrams of the structure, the request path, the trust boundaries and the roadmap |
| [`docs/development.md`](development.md) | **Local dev setup** — prerequisites, daily commands, gotchas |
| [`crates/*/tracker.md`](../crates/) | **The invariants** — rules research proved the hard way, filed with the crate each one binds |
| [`crates/*/CLAUDE.md`](../crates/) | Per-crate working rules; `llms.txt` and `README.md` sit beside them |
| [`docs/adr/`](adr/) | Architecture decision records — immutable once accepted |
| [`docs/plans/`](plans/) | Per-milestone implementation plans, written before the code |
| [`docs/research/`](research/) | Dated research notes — what exists, what to reuse, what to build |
| [`docs/session-log.md`](session-log.md) | One line per working session, append-only |

## Stack

**Rust** for the daemon, CLI and per-machine agent · **TypeScript** for the web UI ·
`tokio` + `axum` · the system `ssh` binary as transport (with `ControlMaster` multiplexing) ·
tmux for persistence · Tailscale as the network · sherpa-onnx with NVIDIA's Parakeet-TDT-0.6B-v2
(CC-BY-4.0) for dictation · one SQLite file of Chat threads, clones and Web Push devices,
`~/.local/state/yantra/threads.sqlite` ([ADR-0045](adr/0045-the-hub-keeps-a-thread-store.md),
[ADR-0047](adr/0047-the-dashboard-gets-web-push.md)); the
rest of the state is declared, derived, or held in memory · appliance target `aarch64-unknown-linux-musl`.

The dashboard is React 19 with the compiler, TanStack Router, Query, Form, Table and Virtual. It uses
Material 3 Expressive, which we built by hand on Base UI. See [`web/README.md`](../web/README.md).

For the browser half, see [ADR-0024](adr/0024-the-dashboard-is-material-3-built-by-hand.md). For
the daemon, see [ADR-0004](adr/0004-rust-for-the-daemon.md) and its 2026-08-02 amendment on the
datastore.

## Name

**Yantra** (यन्त्र) is Sanskrit for *machine, instrument, apparatus*. Classically, it is a device that
harnesses and directs power. See [ADR-0002](adr/0002-project-name.md).
