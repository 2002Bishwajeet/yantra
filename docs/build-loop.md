# The build loop

Read this file when you run the build loop, or when you change
[`build-rows.js`](../.claude/workflows/build-rows.js) or the scripts beside it. These rules bind
only the session that runs the loop. They moved here from the root [`CLAUDE.md`](../CLAUDE.md) §B7
on 2026-12-01 (Y-861), because every agent loads that file at start and pays for its length.

Owner's instruction, 2026-09-30: open rows are built, verified, reviewed and merged without the owner
reviewing each one. [`.claude/workflows/build-rows.js`](../.claude/workflows/build-rows.js) does it;
start it with the `build-rows` workflow and `args.today`. It writes a report to
`.claude/build-loop/<date>.md`.

- **It merges on its own.** A row merges when the gate, an independent reviewer and every CI check
  pass. The owner reads the report, not the PRs.
  A merged row goes to 🔵 review, because a row does not close in its own PR; the next release PR
  marks it ✅ done.
- **It closes the issues its rows name.** An open GitHub issue gets a row first ([CLAUDE.md §B0](../CLAUDE.md)); the row names it as `#NNN`, and the PR body says `Closes #NNN`. Owner, 2026-10-20.
- **It walks a visible row on the real product.** A row whose diff changes `web/src/` or a machine
  path runs the branch's `yantrad` against the real fleet, and the PR carries WebKit and Chromium
  screenshots. A machine row also passes `just test-mac` on the real Mac.
  [`walk.sh`](../.claude/workflows/walk.sh) holds the paths, and its guard refuses the merge without them (Y-660).
- **It picks by priority.** Until the owner calls Yantra a daily driver, what the owner hits on the
  real product goes first (owner, 2026-11-24). 0: a defect the owner or the box walk found on the real
  box. 1: a row that closes the daily-driver gap ([M18](../tracker.md#2-milestones)). 2: closes or
  unblocks an open milestone. 3: another defect or a red suite. 4: a feature whose dependencies are
  done. 5: debt. Ties go to the lower Y-number.
- **It does not fill time with easy rows.** When a row of priority 0 or 1 is blocked only on the
  owner, the run builds no row of priority 3 or lower. It sends the owner one ask with the exact step
  and why, and the report opens with it (owner, 2026-11-24: six days of polish while the blockers waited). A row the owner names
  for a run is exempt (Y-854).
- **It looks at the real box first.** Each run starts by reading the live dashboard on the box, the
  pages the owner uses, after the box has the nightly. It files a row for each wrong state it sees,
  such as a stale check, a missing chip or wrong copy. A fixture or a laptop copy of `yantrad` does not
  replace this look (owner, 2026-11-24). [`look.sh`](../.claude/workflows/look.sh) reads the box with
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
  which is the build loop's exception to [CLAUDE.md §B5](../CLAUDE.md)'s same-PR rule. A small row skips the planner and the
  second review. Owner, 2026-11-24 (Y-836): each row edited those files, so each merge conflicted.
  The record PR also moves each closed row from `tracker.md` to `docs/archive/` (Y-862).
- **CI is the gate.** A row pushes its branch and opens its PR, and its checks on CI are the gate.
  Rows verify on CI in parallel. Merges run one at a time, and a branch need not be up to date with
  main to merge (Y-836): that rule sent every open PR through CI again after each merge. The laptop runs the walk and `just test-mac`. Owner, 2026-11-09 (Y-694).
  A row's own extra checks go through [`gate.sh`](../.claude/workflows/gate.sh) to an idle tailnet
  machine, one gate at a time on each machine, under `nice` and a memory cap. The laptop is the
  fallback, and the report names the machine (Y-703).
- **Nobody waits for CI.** After a push, a background watcher follows the PR's checks, and the
  session goes on to the next row. A red check wakes the session, and it starts a fix agent for that
  PR. All green wakes it, and it merges through [`merge-when-green.sh`](../.claude/workflows/merge-when-green.sh), which updates a branch behind main and merges one PR at a time. Do not run full suites locally.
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
