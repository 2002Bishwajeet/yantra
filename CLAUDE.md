# Yantra — working agreement for AI agents

Part A is general engineering behaviour. Part B is what is specific to this project.
Part A biases toward caution over speed; for trivial tasks, use judgement.

---

# Part A — Behaviour

## 1. Think before coding

**Don't assume. Don't hide confusion. Surface tradeoffs.**

Before implementing:

- State your assumptions explicitly. If uncertain, ask.
- If multiple interpretations exist, present them — don't pick silently.
- If a simpler approach exists, say so. Push back when warranted.
- If something is unclear, stop. Name what's confusing. Ask.

## 2. Simplicity first

**Minimum code that solves the problem. Nothing speculative.**

- No features beyond what was asked.
- No abstractions for single-use code.
- No "flexibility" or configurability that wasn't requested.
- No error handling for impossible scenarios.
- If you write 200 lines and it could be 50, rewrite it.

Ask: *"Would a senior engineer call this overcomplicated?"* If yes, simplify.

> **Yantra caveat.** Exactly one abstraction is mandated in advance, and it is not speculative:
> SSH, tmux, telemetry and hardware each sit behind a narrow interface (§B2). That is a paid-for
> decision with a written rationale, not flexibility-for-its-own-sake. Everything else obeys this rule.

## 3. Surgical changes

**Touch only what you must. Clean up only your own mess.**

When editing existing code:

- Don't "improve" adjacent code, comments, or formatting.
- Don't refactor things that aren't broken.
- Match existing style, even if you'd do it differently.
- If you notice unrelated dead code, mention it — don't delete it.

When your changes create orphans:

- Remove imports/variables/functions that *your* changes made unused.
- Don't remove pre-existing dead code unless asked.

The test: every changed line should trace directly to the request.

## 4. Goal-driven execution

**Define success criteria. Loop until verified.**

Turn tasks into verifiable goals:

- "Add validation" → "Write tests for invalid inputs, then make them pass"
- "Fix the bug" → "Write a test that reproduces it, then make it pass"
- "Refactor X" → "Ensure tests pass before and after"

For multi-step tasks, state a brief plan:

```
1. [Step] → verify: [check]
2. [Step] → verify: [check]
```

Strong criteria let you loop independently. Weak criteria ("make it work") force constant
clarification. In this project, "verify" means what §B3 says it means.

## 5. Comment sparingly

**Comment only what the code cannot say. One or two lines, never more.**

- Explain **why**, never **what**. If a comment restates the line below it, delete it.
- No banner comments, no section dividers, no ceremony around obvious code.
- Good reasons to comment: a non-obvious invariant, a workaround for someone else's bug, a
  deliberate choice that looks wrong (`// I-21: pane targets must use %id, not =name`).
- Doc comments on public items follow the same rule — say what a caller cannot infer from the
  signature, then stop.

If a block needs a paragraph to explain it, the block is wrong. Fix the code, not the comment.

## 6. Write plainly

**Simplified Technical English (ASD-STE100) for the prose. Zinsser's four principles for the
judgement.** Owner's instruction, 2026-08-10.

This binds documentation, ADRs, research notes, `tracker.md` rows, commit messages, PR bodies and
replies in the session. It does not bind code, quoted material, or prose you are not changing (§A3).

- One idea per sentence. Keep instructions under 20 words and description under 25.
- Use the active voice. Name who does the thing.
- One word, one meaning. Do not vary a term for variety — a *workspace* is never a *project*.
- Use simple tenses. Keep the articles and the relative pronouns; do not stack nouns to save space.
- Delete the words that carry nothing: *simply*, *just*, *of course*, *very*, *in order to*.

Then apply Zinsser: **simplicity, brevity, clarity, humanity**. The fourth one is why the list above
is not enough on its own — STE alone produces correct prose that no one wants to read. Write for a
person. Give the reason. Say what you do not know.

> **What is not binding: STE's approved vocabulary.** ASD-STE100 was written for aircraft
> maintenance manuals and its dictionary has no entry for most of what this repo talks about.
> The sentence discipline above is the part that transfers. Do not use the word list to argue that
> *orchestrate* or *idempotent* is banned.

---

# Part B — Yantra

## B0. Read this first

1. **[`tracker.md`](tracker.md) is the source of truth for project state.** Read it before doing
   anything; update it when you finish. Never start work that isn't represented there — add the task
   first if it's missing. It holds milestones, open tasks, decisions, questions and risks; closed
   tasks are in [`docs/archive/`](docs/archive/) and the session log is
   [`docs/session-log.md`](docs/session-log.md).
2. **[`docs/adr/`](docs/adr/) holds settled decisions.** Do not re-litigate an accepted ADR. If you
   think one is wrong, say so and propose a superseding ADR (that is §A1 applied) — do not quietly
   build something else.
3. **Each crate has its own [`CLAUDE.md`](crates/), `tracker.md`, `llms.txt` and `README.md`.** Read
   the ones for the crate you are changing — the root documents are the map, not the territory, and
   the crate files hold the rules that actually bind the code in front of you. **The invariants live
   in the crate trackers**, not in the root one. Each `CLAUDE.md` has an `AGENTS.md` symlink beside it, and `just agents` enforces it. [`llms.txt`](llms.txt) at the root indexes
   everything.
4. **[`docs/development.md`](docs/development.md) is the local setup + daily-command reference.**
5. **[`docs/research/`](docs/research/) holds dated evidence.** Notes reflect the world on their
   access date. Re-verify anything version-sensitive before relying on it.

## B1. Runtime

**Rust** for the daemon (`yantrad`), the CLI (`yantra`), and the per-machine agent (`yantra-agent`).
**TypeScript** for the web UI only. See [ADR-0004](docs/adr/0004-rust-for-the-daemon.md).

Stack: `tokio` · `axum` (HTTP + WebSocket) · `tokio::process` (spawning `ssh`, `tmux`, `tailscale`) ·
`portable-pty` · `serde`. Appliance target `aarch64-unknown-linux-musl` via `cargo-zigbuild`.
**The daemon persists nothing about the fleet except its Chat threads.** The `rusqlite` row in
that ADR's stack table was not built for Y-044; see its 2026-08-02 amendment. It writes exactly one file, and that file is
configuration rather than state —
[ADR-0021](docs/adr/0021-the-relay-is-written-to-an-environment-file.md) and the 2026-08-22 amendment
beside the first. **Since 2026-10-19 it also writes the owner's dashboard layout**, a preference
with no fleet state and no secret ([ADR-0036](docs/adr/0036-the-dashboard-layout-syncs-through-the-daemon.md)). **Since 2026-10-20 it also writes each room's definition**
to `~/.config/yantra/rooms/<name>.toml`, with no message, no fleet state and no secret
([ADR-0039](docs/adr/0039-a-room-is-a-shared-project.md)). **Since 2026-11-09 it also writes
`~/.config/yantra/passkeys.toml`**, with passkey public keys, session token hashes and delegation rows only, no fleet
state and no secret value ([ADR-0044](docs/adr/0044-a-write-needs-the-owners-passkey.md)). The appliance may keep a conversation history that the daemon never touches —
[ADR-0032](docs/adr/0032-the-appliance-keeps-the-conversation-history-encrypted.md).
**Since 2026-11-09 the daemon also keeps one store**, `~/.local/state/yantra/threads.sqlite`: one row per Chat
thread with its session id, title, machine, status and GitHub repository, one row per clone that
Yantra completed, and no message text and no secret
([ADR-0045](docs/adr/0045-the-hub-keeps-a-thread-store.md)).
**Since 2026-11-20 it also writes the Web Push signing key** to `/etc/yantra/daemon.env`, beside the
relay and the grant, and keeps each device's push subscription in the thread store, with no fleet
state ([ADR-0047](docs/adr/0047-the-dashboard-gets-web-push.md)).

**Rust is the whole control plane, not a component of it.** Do not introduce a second runtime into
the daemon, the CLI or the agent. TypeScript's only home is the browser.

**In the browser, reach for the battle-tested package first; write it yourself only where the package
is not worth its cost.** Owner's instruction, 2026-08-09, and it inverts §A2's default *for `web/`
only*: routing, caching, and UI primitives are solved problems with maintained implementations, and a
hand-rolled version is a maintenance liability rather than a saving. The dashboard is meant to be
**fast and genuinely useful**, and that is what the packages buy — TanStack Router's code splitting
took the first load from 170 kB gzip to 111 kB in the change that introduced it (Y-162). This does
**not** relax §B1's first paragraph or §B2: the daemon, the CLI and the agent are unaffected, and
`ssh`/`tmux`/`tailscale` are still orchestrated rather than reimplemented.

**For the chat, copy T3 Code before you write anything.** Owner's instruction, 2026-10-06: the Chat
tab is to be on par with [T3 Code](https://github.com/pingdotgg/t3code), and its components are to be
copied rather than rewritten. Both use React, Base UI, Tailwind 4 and TanStack Router. T3 Code is MIT:
attribute each copied file as [ADR-0026](docs/adr/0026-the-chat-is-a-stream-json-bridge-in-the-daemon.md)
decision 5 says.
**The Chat looks and reads like Claude Code on the web** (owner, 2026-12-01, Y-856): plain prose for
Claude, a compact bubble for the owner, tool calls as quiet lines in one timeline, no labels and no
empty space. T3 Code stays the source of the components; claude.ai/code is the reference for the look.

**The coding loop adapts T3 Code too, for the owner's own use.** Owner's instruction, 2026-10-19:
Yantra is where the owner works from an issue to a merged PR ([M16](docs/plans/m16-the-coding-loop.md)).
It does not compete with T3 Code and does not chase parity. Copy a T3 feature only when the owner
will use it, and improve it where Yantra can: tmux, the machine choice, the phone, the appliance.
Copy the web files; re-express the server logic in Rust.

**Rust punishes design churn**, and M0–M1 is where the design is least settled. Prefer a working ugly
path over an elegant abstraction. Resist generalising before the third use.

## B2. Orchestrate, don't reinvent

Yantra coordinates `ssh`, `tmux`, `tailscale`, `docker`, and agent CLIs — `docker` names intended
scope, not a shipped capability (Y-125). If your design starts implementing a terminal multiplexer,
an SSH client, or a container runtime, **stop** — that is the signal you have misread the project.

Concretely: transport is the **system `ssh` binary** with `ControlMaster` multiplexing (I-20), not
`russh`. Keep SSH, tmux, telemetry and hardware behind narrow traits — these are the four seams where
Yantra meets an unreliable outside world, and they must be fakeable in tests.

## B3. Verification means reality

Orchestration primitives get integration tests against a **real** sshd and a **real** tmux, running in
a **disposable podman container** — not the host. Mocked SSH proves nothing; it tests your mock. The
container is also a truer stand-in for a remote machine than `ssh localhost` (separate filesystem, user
and network hop) and leaves nothing running on the developer's box.

`cargo test` passing against fakes does not satisfy §A4 for anything in the transport or session layer.
Note the split: the narrow traits from B2 exist so the *layers above* can be tested with fakes; the
traits' own implementations must be tested against the real thing.

## B4. Hard requirements

- **Idempotency.** `yantra up X` twice must attach, not duplicate. Design it in; don't bolt it on.
- **Never store secrets.** Workspaces hold *references* (1Password/pass/sops), never values.
  **Three exceptions, each written down rather than implied:** the ntfy token, which
  [ADR-0021](docs/adr/0021-the-relay-is-written-to-an-environment-file.md) puts in
  `/etc/yantra/daemon.env` in plain text, `0600` and owned by the account the daemon runs as,
  the daemon's own GitHub token, which
  [ADR-0023](docs/adr/0023-the-github-grant-lives-beside-the-relay.md) puts beside it, and the Web
  Push signing key, which [ADR-0047](docs/adr/0047-the-dashboard-gets-web-push.md) puts beside both
  after the reread that ADR-0023 asks for. The owner took each decision with the cost stated —
  whoever can read that file has all three. It covers one file holding three credentials the daemon
  itself uses; a fourth is a reason to reread ADR-0023 and not a licence it grants, and a machine
  never receives any of them. The passkey file of
  [ADR-0044](docs/adr/0044-a-write-needs-the-owners-passkey.md) is not a fourth: it keeps public keys
  and token hashes, so no value in it grants access. **Workspaces are untouched**: the schema still has no field for a
  value, and a reference is still resolved at launch on the machine that runs the agent.
- **Start small.** Prefer the smallest thing that runs end to end. This project's failure mode is a
  beautiful architecture that never boots — see the walking-skeleton milestone in `tracker.md`.

## B5. Conventions

- **Read the invariants for the crate you are changing before writing orchestration code** —
  [`crates/yantra-core/tracker.md`](crates/yantra-core/tracker.md) holds most of them, and
  `tracker.md §1b` says where the rest are. They are rules research proved the hard way; violating
  one produces a bug that looks like something else.
- **Commits carry no AI attribution — no `Co-Authored-By` naming an assistant, no "Generated with",
  no session trailer.** The repo owner set this rule explicitly. Plain, professional messages only.
  **A bot trailer is not AI attribution** (owner, 2026-08-03): GitHub's squash merge lifts
  `Co-authored-by: dependabot[bot]` out of the PR body, and it stays. The rule is about what is
  claimed to have written the code, not about the trailer as a form — so an audit greps for the
  assistant, not for `Co-Authored-By`.
- Task IDs `Y-NNN` from `tracker.md`. Commits: `Y-030: add cargo workspace skeleton`.
  Branches: `y-030-cargo-skeleton`. One branch per issue, one PR per branch. **`Y-2xx` is reserved
  for the landing page** — it took a number this repo had already used three times, and the cost is
  two rows in two files claiming one identifier, so a commit message stops saying which work it
  belongs to. **The reservation is all that survives of that arrangement** (Y-211, 2026-09-10): the
  landing has no tracker of its own and no long-lived branch of its own. Its rows are in the root
  [`tracker.md`](tracker.md) with everything else, `Y-2xx` is allocated from there like any other
  number, and landing work branches off `main` like any other work.
- ADRs: `docs/adr/NNNN-kebab-title.md`, Nygard format (Context / Decision / Consequences),
  immutable once accepted. **Immutable does not mean untouchable**: when a premise behind an accepted
  ADR stops holding, append a **dated blockquote** naming the date and the task, and leave the
  original text in place — see the amendments in [ADR-0006](docs/adr/0006-ssh-exec-transport.md) and
  [ADR-0004](docs/adr/0004-rust-for-the-daemon.md). Say what changed *upstream* of the reasoning
  rather than implying the reasoning was wrong. Supersede only when the decision itself is wrong.
- Research notes: `docs/research/NN-topic.md`, must end with `## Sources` including access dates.
- Paths: config at `~/.config/yantra/`, CLI `yantra`, daemon `yantrad`.
- **A summary is updated by the change it summarises, in the same PR.** This file,
  [`llms.txt`](llms.txt), `README.md` and every crate's `CLAUDE.md`/`llms.txt`/`README.md` restate
  things owned elsewhere, so they go stale with nobody editing them and nothing failing. Y-080 spent
  a session on a research index that had drifted twice; on 2026-08-02 `llms.txt` was found counting
  eleven ADRs against fourteen and 47 invariants against 48. **Prefer a link over a restatement** —
  a link that stops resolving is a broken build, a copied fact is a reader's problem — and when a
  count or a name must be restated, treat changing it as part of the work, not as tidying up
  afterwards.
- **A `tracker.md` row says what to do and what *done* means, and stops.** The reasoning goes in the
  PR, the commit, an ADR or a research note, and the row links it — the rule above, applied to rows.
  Owner's ask, 2026-08-08: rows had grown into multi-sentence prose, and §B0 has every session read
  `tracker.md` first, so its size is a cost every task pays before it starts. The file already cannot
  be opened without targeted line offsets.
- **Prune closed rows into [`docs/archive/`](docs/archive/) as they accumulate**, not only when a
  milestone closes — one file per milestone, whose header records what moved and what deliberately
  stayed behind.
- **A milestone does not close until the whole-system documents say what shipped.**
  [`docs/architecture.md`](docs/architecture.md), the root [`README.md`](README.md) and
  [`llms.txt`](llms.txt) describe *state* rather than a change, so the rule above never catches them —
  no one PR makes them wrong. Sweep them when a milestone row goes ✅: architecture.md still called
  `yantrad` a health-check server three milestones after it stopped being one.
- **A new instruction from the owner lands in the file that binds it, not only in the reply.** If it
  is how work is done it belongs here or in the crate's `CLAUDE.md`; if it is what to build it is a
  `tracker.md` row; if it is a decision it is an ADR. An instruction that lives only in a
  conversation is one the next session does not have.

## B6. If you are a research subagent

Return evidence, not opinions dressed as evidence. Verify against current official docs with
WebSearch/WebFetch — do not answer from memory for anything version-sensitive. **Report negative
findings loudly**: *"this does not work the way everyone assumes"* is the most valuable sentence you
can write. Always include exact commands, flags, JSON shapes, and file paths — those are what the
implementation actually needs.

## B7. The build loop

Owner's instruction, 2026-09-30: open rows are built, verified, reviewed and merged without the owner
reviewing each one. [`.claude/workflows/build-rows.js`](.claude/workflows/build-rows.js) does it;
start it with the `build-rows` workflow and `args.today`. It writes a report to
`.claude/build-loop/<date>.md`.

- **It merges on its own.** A row merges when the gate, an independent reviewer and every CI check
  pass. The owner reads the report, not the PRs.
  A merged row goes to 🔵 review, because a row does not close in its own PR; the next release PR
  marks it ✅ done.
- **It closes the issues its rows name.** An open GitHub issue gets a row first (§B0); the row names it as `#NNN`, and the PR body says `Closes #NNN`. Owner, 2026-10-20.
- **It walks a visible row on the real product.** A row whose diff changes `web/src/` or a machine
  path runs the branch's `yantrad` against the real fleet, and the PR carries WebKit and Chromium
  screenshots. A machine row also passes `just test-mac` on the real Mac.
  [`walk.sh`](.claude/workflows/walk.sh) holds the paths, and its guard refuses the merge without them (Y-660).
- **It picks by priority.** Until the owner calls Yantra a daily driver, what the owner hits on the
  real product goes first (owner, 2026-11-24). 0: a defect the owner or the box walk found on the real
  box. 1: a row that closes the daily-driver gap ([M18](tracker.md#2-milestones)). 2: closes or
  unblocks an open milestone. 3: another defect or a red suite. 4: a feature whose dependencies are
  done. 5: debt. Ties go to the lower Y-number.
- **It does not fill time with easy rows.** When a row of priority 0 or 1 is blocked only on the
  owner, the run builds no row of priority 3 or lower. It sends the owner one ask with the exact step
  and why, and the report opens with it (owner, 2026-11-24: six days of polish while the blockers waited). A row the owner names
  for a run is exempt (Y-854).
- **It looks at the real box first.** Each run starts by reading the live dashboard on the box, the
  pages the owner uses, after the box has the nightly. It files a row for each wrong state it sees,
  such as a stale check, a missing chip or wrong copy. A fixture or a laptop copy of `yantrad` does not
  replace this look (owner, 2026-11-24). [`look.sh`](.claude/workflows/look.sh) reads the box with
  the owner's read-only session in `~/.config/yantra/walk-session` (Y-835). It opens pages and
  presses nothing. With no session, or one that has ended, the run says it skipped the look and asks
  the owner to make one in Settings, Devices.
- **It runs up to three rows at once.** Rows that edit the same file do not run at the same time.
  CI tests only what a row changed: a docs or tracker change runs no Rust or web job, a web change runs the web jobs, and a Rust change runs the Rust jobs (owner, 2026-11-03, Y-607).
- **It builds a chain in one run.** A row whose dependency the same run builds waits in the run and
  starts when that dependency merges. If the dependency parks, the row is skipped. A run takes up to
  eight rows. Owner, 2026-12-01 (Y-853): each link of a chain needed a new run, started by hand.
- **It keeps rows apart and small rows short.** A row does not edit `tracker.md`, the session log,
  or any `llms.txt` or `README.md`. One record PR after the wave updates them for every merged row,
  which is the build loop's exception to §B5's same-PR rule. A small row skips the planner and the
  second review. Owner, 2026-11-24 (Y-836): each row edited those files, so each merge conflicted.
- **CI is the gate.** A row pushes its branch and opens its PR, and its checks on CI are the gate.
  Rows verify on CI in parallel. Merges run one at a time, and a branch need not be up to date with
  main to merge (Y-836): that rule sent every open PR through CI again after each merge. The laptop runs the walk and `just test-mac`. Owner, 2026-11-09 (Y-694).
  A row's own extra checks go through [`gate.sh`](.claude/workflows/gate.sh) to an idle tailnet
  machine, one gate at a time on each machine, under `nice` and a memory cap. The laptop is the
  fallback, and the report names the machine (Y-703).
- **Nobody waits for CI.** After a push, a background watcher follows the PR's checks, and the
  session goes on to the next row. A red check wakes the session, and it starts a fix agent for that
  PR. All green wakes it, and it merges through [`merge-when-green.sh`](.claude/workflows/merge-when-green.sh), which updates a branch behind main and merges one PR at a time. Do not run full suites locally.
  Owner, 2026-11-18 (Y-816).
- **It parks what it may not decide.** It skips or parks a row that needs the owner, a phone, a Pi,
  audio hardware, the Mac's keyboard or screen, Figma or Claude Design, a release cut, a new or amended ADR, a changed
  invariant, or an answer to an open question. A parked row keeps its branch and appears in the
  report. A later run skips it until its reason no longer holds, then continues from that branch.
- **It may use the real Mac.** `bishwajeets-macbook-pro` answers ssh as `biswa` over the tailnet
  (owner, 2026-11-04). A row that needs a check on a Mac runs it there. An ssh login cannot read
  the login keychain (I-44), so work that needs a GUI login session still parks.
- **It walks the product before a release.** After a wave, and before any release, an agent opens the
  live dashboard on the box in a real browser and walks New session, Start, a Chat turn, Commit,
  Open PR and the machine cards on the real Mac and the real Linux laptop. Each finding becomes a
  row, and a release waits for a clean walk. A row that touches a machine is done only when it works
  there through the dashboard (owner, 2026-11-04, Y-637).
- **Subagents follow the owner's model rule.** Opus plans, reviews and builds Rust; Sonnet builds
  web and docs, runs the gate, simplifies and ships. Owner, 2026-10-05: use Opus only where it
  matters, and at high effort only to review and to plan transport work. **Fable is an advisor,
  used only when needed** (owner, 2026-12-01, Y-860; it replaces the 2026-11-12 rule): it gives a
  `security` row its first review and runs a security audit the owner asks for. Opus at high effort
  plans, builds and fixes the `hard` and `security` rows and takes a second review fix. Agents read
  only what a task needs: every tool call re-reads the whole context.
