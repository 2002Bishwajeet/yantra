# Yantra — working agreement for AI agents

Part A is general engineering behaviour. Part B is what is specific to this project.
Part A biases toward caution over speed; for trivial tasks, use judgement.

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
   first. Closed tasks are in [`docs/archive/`](docs/archive/); the session log is
   [`docs/session-log.md`](docs/session-log.md).
2. **[`docs/adr/`](docs/adr/) holds settled decisions.** Do not re-litigate an accepted ADR. If you
   think one is wrong, say so and propose a superseding ADR (§A1) — do not quietly build something else.
3. **Each crate has its own `CLAUDE.md`, `tracker.md`, `llms.txt` and `README.md`** under
   [`crates/`](crates/). Read the ones for the crate you are changing. **The invariants live in the
   crate trackers.** Each `CLAUDE.md` has an `AGENTS.md` symlink beside it; `just agents` enforces it.
   [`llms.txt`](llms.txt) indexes everything.
4. [`docs/development.md`](docs/development.md) is the setup reference. [`docs/research/`](docs/research/)
   holds dated evidence: re-verify anything version-sensitive.

## B1. Runtime
**Rust** for the daemon (`yantrad`), the CLI (`yantra`) and the agent (`yantra-agent`);
**TypeScript** for the web UI only ([ADR-0004](docs/adr/0004-rust-for-the-daemon.md)). Do not
introduce a second runtime into the daemon, the CLI or the agent. Stack: `tokio`, `axum`,
`tokio::process` (spawning `ssh`, `tmux`, `tailscale`), `portable-pty`, `serde`. Appliance target
`aarch64-unknown-linux-musl` via `cargo-zigbuild`.

**The daemon persists nothing about the fleet except its Chat threads.** It writes only
configuration, preferences and thread rows, with no fleet state and no secret value. The dated list
is in [What the daemon writes](docs/architecture.md#what-the-daemon-writes). A new file or store
needs a dated line there and an ADR.

**Web or Chat work: read [`docs/web-and-chat.md`](docs/web-and-chat.md) first.** In `web/`, use the
maintained package before you write your own (owner, 2026-08-09). The Chat copies T3 Code's
components and attributes each file (owner, 2026-10-06).
Rust punishes design churn: prefer a working ugly path, and resist generalising before the third use.

## B2. Orchestrate, don't reinvent
Yantra coordinates `ssh`, `tmux`, `tailscale`, `docker`, and agent CLIs — `docker` names intended
scope, not a shipped capability (Y-125). If your design starts implementing a terminal multiplexer,
an SSH client, or a container runtime, **stop** — you have misread the project. Transport is the
**system `ssh` binary** with `ControlMaster` multiplexing (I-20), not `russh`. Keep SSH, tmux,
telemetry and hardware behind narrow traits, fakeable in tests.

## B3. Verification means reality
Orchestration primitives get integration tests against a **real** sshd and a **real** tmux, in a
**disposable podman container** — not the host. Mocked SSH tests your mock. `cargo test` against
fakes does not satisfy §A4 for the transport or session layer: the §B2 traits let the *layers
above* use fakes, but the traits' own implementations need the real thing.

## B4. Hard requirements
- **Idempotency.** `yantra up X` twice must attach, not duplicate. Design it in; don't bolt it on.
- **Never store secrets.** Workspaces hold *references* (1Password/pass/sops), never values.
  **Three exceptions, each written down:** the ntfy token
  ([ADR-0021](docs/adr/0021-the-relay-is-written-to-an-environment-file.md)), the daemon's GitHub
  token ([ADR-0023](docs/adr/0023-the-github-grant-lives-beside-the-relay.md)) and the Web Push
  signing key ([ADR-0047](docs/adr/0047-the-dashboard-gets-web-push.md), after the reread ADR-0023
  asks for). All three sit in `/etc/yantra/daemon.env` in plain text, `0600`, owned by the daemon's
  account. The owner took each decision with the cost stated: whoever can read that file has all
  three. A fourth is a reason to reread ADR-0023, not a licence it grants. A machine never receives
  any of them. The passkey file ([ADR-0044](docs/adr/0044-a-write-needs-the-owners-passkey.md))
  is not a fourth: it keeps public keys and token hashes only. **Workspaces are untouched**: the
  schema has no field for a value, and a reference resolves at launch on the machine that runs the agent.
- **Start small.** Prefer the smallest thing that runs end to end. The failure mode here is a
  beautiful architecture that never boots.

## B5. Conventions
Rules for tasks, ADRs, research notes and summary documents, with reasons:
[`docs/conventions.md`](docs/conventions.md). Read it before you add any of those.
- **Read the invariants for the crate you change** before writing orchestration code:
  [`crates/yantra-core/tracker.md`](crates/yantra-core/tracker.md), then `tracker.md §1b`.
- **Commits carry no AI attribution — no `Co-Authored-By` naming an assistant, no "Generated with",
  no session trailer.** The repo owner set this rule. **A bot trailer is not AI attribution**
  (owner, 2026-08-03): `Co-authored-by: dependabot[bot]` stays. An audit greps for the assistant.
- Task IDs `Y-NNN` from `tracker.md`. Commits: `Y-030: add cargo workspace skeleton`. Branches:
  `y-030-cargo-skeleton`. One branch per issue, one PR per branch. **`Y-2xx` is reserved for the
  landing page** (Y-211, 2026-09-10). ADRs are immutable once accepted: append a **dated blockquote**
  when a premise changes. Research notes end with `## Sources` and access dates.
- **A summary is updated by the change it summarises, in the same PR** (`CLAUDE.md`, `llms.txt`,
  `README.md`, each crate's copies). Prefer a link over a restatement.
- **A `tracker.md` row says what to do and what *done* means, and stops** (owner, 2026-08-08).
  Prune closed rows into [`docs/archive/`](docs/archive/). A milestone does not close until
  `docs/architecture.md`, `README.md` and `llms.txt` say what shipped.
- **A new owner instruction lands in the file that binds it**, not only in the reply: how work is
  done goes here or in the crate's `CLAUDE.md`, what to build is a row, a decision is an ADR.

## B6. If you are a research subagent
Return evidence, not opinions dressed as evidence. Verify against current official docs with
WebSearch/WebFetch — do not answer from memory for anything version-sensitive. **Report negative
findings loudly.** Always include exact commands, flags, JSON shapes, and file paths.

## B7. The build loop
**Running the build loop, or changing `build-rows.js` or its scripts: read
[`docs/build-loop.md`](docs/build-loop.md) first.** It holds every rule, with the owner's dates. The
loop merges on its own when the gate, an independent reviewer and every CI check pass (owner,
2026-09-30). The owner reads its report, not the PRs.
