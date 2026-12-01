# Conventions

Read this file when you add a task, an ADR, a research note, or when you change a document that
summarises another. These are the full texts, with their reasons, of the rules that
[`CLAUDE.md`](../CLAUDE.md) §B5 states in one line. They moved on 2026-12-01 (Y-861).

- Task IDs `Y-NNN` from `tracker.md`. Commits: `Y-030: add cargo workspace skeleton`.
  Branches: `y-030-cargo-skeleton`. One branch per issue, one PR per branch. **`Y-2xx` is reserved
  for the landing page** — it took a number this repo had already used three times, and the cost is
  two rows in two files claiming one identifier, so a commit message stops saying which work it
  belongs to. **The reservation is all that survives of that arrangement** (Y-211, 2026-09-10): the
  landing has no tracker of its own and no long-lived branch of its own. Its rows are in the root
  [`tracker.md`](../tracker.md) with everything else, `Y-2xx` is allocated from there like any other
  number, and landing work branches off `main` like any other work.
- ADRs: `docs/adr/NNNN-kebab-title.md`, Nygard format (Context / Decision / Consequences),
  immutable once accepted. **Immutable does not mean untouchable**: when a premise behind an accepted
  ADR stops holding, append a **dated blockquote** naming the date and the task, and leave the
  original text in place — see the amendments in [ADR-0006](adr/0006-ssh-exec-transport.md) and
  [ADR-0004](adr/0004-rust-for-the-daemon.md). Say what changed *upstream* of the reasoning
  rather than implying the reasoning was wrong. Supersede only when the decision itself is wrong.
- Research notes: `docs/research/NN-topic.md`, must end with `## Sources` including access dates.
- Paths: config at `~/.config/yantra/`, CLI `yantra`, daemon `yantrad`.
- **A summary is updated by the change it summarises, in the same PR.** The root `CLAUDE.md`,
  [`llms.txt`](../llms.txt), `README.md` and every crate's `CLAUDE.md`/`llms.txt`/`README.md` restate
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
- **Prune closed rows into [`docs/archive/`](archive/) as they accumulate**, not only when a
  milestone closes — one file per milestone, whose header records what moved and what deliberately
  stayed behind. The build loop's record PR does this each wave: it moves every ✅ or ⚫ row (Y-862).
- **A milestone does not close until the whole-system documents say what shipped.**
  [`docs/architecture.md`](architecture.md), the root [`README.md`](../README.md) and
  [`llms.txt`](../llms.txt) describe *state* rather than a change, so the rule above never catches them —
  no one PR makes them wrong. Sweep them when a milestone row goes ✅: architecture.md still called
  `yantrad` a health-check server three milestones after it stopped being one.
- **A new instruction from the owner lands in the file that binds it, not only in the reply.** If it
  is how work is done it belongs here or in the crate's `CLAUDE.md`; if it is what to build it is a
  `tracker.md` row; if it is a decision it is an ADR. An instruction that lives only in a
  conversation is one the next session does not have.

