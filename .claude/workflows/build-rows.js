export const meta = {
  name: 'build-rows',
  description: 'Build open tracker rows unattended: rank, build, verify, review, simplify, merge (docs/build-loop.md)',
  whenToUse: 'The owner wants open tracker rows built and merged without reviewing each one',
  phases: [
    { title: 'Look', detail: 'read the real box with the read-only session, and add a row for each wrong state' },
    { title: 'Triage', detail: 'rank the rows an agent can finish alone' },
    { title: 'Build', detail: 'plan, build, CI gate, fix' },
    { title: 'Review', detail: 'independent review, fix, re-check' },
    { title: 'Ship', detail: 'checks, merge' },
    { title: 'Record', detail: 'one PR for the tracker, the session log and the summaries' },
    { title: 'Report' },
  ],
}

// args: { today: 'YYYY-MM-DD' (required), maxRows?: 8, parallel?: 3, rows?: ['Y-371'], retry?: ['Y-417'], dryRun?: false }
const A = args || {}
if (!A.today) throw new Error('pass args.today as YYYY-MM-DD')
const TODAY = A.today
// Y-853 (owner, 2026-12-01): a run goes on while rows merge, so it takes a chain, not three rows.
const MAX_ROWS = A.maxRows ?? 8
const PARALLEL = A.parallel ?? 3
const DRY = !!A.dryRun
const RETRY = A.retry || []
// Y-854: rows the owner names skip the owner-ask hold; a hold exists to stop the loop choosing polish.
const only = A.rows || null
const REPO = '/home/biswa/Github/homelab/yantra'
const WT_ROOT = `${REPO}/.claude/worktrees`
const REPORT = `${REPO}/.claude/build-loop/${TODAY}.md`
const GATE_LOGS = `${REPO}/.claude/build-loop/gate-logs`

const BUILDER = {
  'rust-transport': { model: 'opus', effort: 'high' },
  rust: { model: 'opus', effort: 'medium' },
  web: { model: 'sonnet', effort: 'medium' },
  docs: { model: 'sonnet', effort: 'low' },
}
// Owner, 2026-12-01 (Y-860): Fable is an advisor only, used when needed: it gives a security row its first review.
// Opus at high effort plans, builds and fixes the hard and the security rows.
const FABLE = { model: 'fable', effort: 'high' }
const HARD = { model: 'opus', effort: 'high' }
const risky = (row) => row.risk === 'security' || row.risk === 'hard'

const branchOf = (row) => `${row.id.toLowerCase()}-auto`
const titleOf = (row) => `${row.id}: ${row.title.charAt(0).toLowerCase()}${row.title.slice(1)}`
const MERGE_GUARD = `${REPO}/.claude/workflows/merge-guard.sh`
const PUSH_PR = (row) => `git push --force-with-lease -u origin ${branchOf(row)}. If \`gh pr view ${branchOf(row)}\` finds a PR, reuse it. Else run \`gh pr create --base main --head ${branchOf(row)} --title "${titleOf(row)}"\` with a body that says what changed and how it was verified. If the row names GitHub issues as #NNN, end the body with one "Closes #NNN" line for each, so the merge closes them. The title becomes the squash commit on main, so it must keep the form "Y-NNN: <what changed>". No AI attribution anywhere.`

// Owner, 2026-11-09 (Y-694): CI is the gate. The local gate ran one row at a time and repeated CI: Y-649 spent 64 min in it, CI takes 6.
// merge-guard, not \`gh pr checks --watch\`: the latter exits with "no checks reported" in the seconds after a push, and ignores the required names.
// Y-703: the Then commands run on an idle tailnet machine through gate.sh, so they need the pushed commit.
const GATE_SH = `${REPO}/.claude/workflows/gate.sh`
const GATE = (row) => `Push the branch and open its PR first: ${PUSH_PR(row)} Then run the Then commands below and wait for CI, both in one background shell as the next lines say. \`bash ${MERGE_GUARD} <pr number>\` waits until every check on the pushed commit completes, and exits 0 only when all are green and the required checks are present.`

const RULES = (wt) => `
Rules for this run (docs/build-loop.md, the build loop):
- Work only inside the worktree ${wt}. Never touch ${REPO} itself.
- Do not edit tracker.md, docs/session-log.md, or any llms.txt or README.md. Every row edits them, so each one made the next merge conflict. The record stage updates them for the whole wave in one PR (Y-836).
- Run every local cargo, npm, npx, just or podman command through \`~/.claude/bin/heavy\` (for example \`~/.claude/bin/heavy cargo nextest run -p yantrad foo\`). It is a machine-wide lock that other projects' agents on this laptop share, so two heavy commands never run at once and the laptop does not run out of memory. It waits for the lock by itself; do not kill a waiting command.
- Do not create or change anything under docs/adr/, and do not add or change an invariant in a crate tracker. If the row needs either, stop and say so.
- Commit messages are "Y-NNN: <what changed>" and carry no AI attribution of any kind.
- Read only what the task needs (Y-860): every tool call re-reads your whole context. Find a tracker row with grep, never read tracker.md, docs/session-log.md or a file over 800 lines whole, and read a large file by line range after a grep.
- Never run the podman suite, \`just check\`, or Playwright in any form (\`just web-e2e\`, \`npm run e2e\`, \`npx playwright test\`). CI runs them on the PR. Rows run in parallel, and parallel local suites run the box out of memory. The one exception: when your gate includes \`just web-e2e\`, a fix agent may run \`~/.claude/bin/heavy just web-e2e --update-snapshots=changed <spec>...\` to regenerate a baseline that its change was meant to alter, and commits the new images. Name only the spec files whose screenshots the change alters. Never run it without a spec argument, and never run the whole suite: CI runs the whole suite. Never regenerate a baseline on the host: its fonts differ. You may run \`just fmt-check\`, \`just lint\`, \`cargo nextest run -p <crate>\` without YANTRA_REQUIRE_PODMAN, and the web lint and unit tests.
- Web code: load the skills vercel-react-best-practices, tanstack-router-best-practices, tanstack-query-best-practices, playwright-best-practices, accessibility, mobile-native, m3-expressive and emil-design-eng before you write any. A screen is designed, not dumped: build it from the web/src/m3 kit with M3 Expressive type, shape, colour and spacing; show what needs the owner first and hide what passed; never show raw probe output or a monospace wall where a designed row fits. Every screen you touch must feel native on a phone: check it at 390 px with touch, safe areas and no hover-only control. Errors are typed and every error path is tested.`

function lock() {
  let tail = Promise.resolve()
  return (fn) => {
    const run = tail.then(fn)
    tail = run.catch(() => {})
    return run
  }
}
// The walk is serial because it builds and serves on one port; shipping is serial so rebases see each other's merges.
const serialWalk = lock()
const serialShip = lock()

const TRIAGE_SCHEMA = {
  type: 'object',
  properties: {
    rows: {
      type: 'array',
      items: {
        type: 'object',
        properties: {
          id: { type: 'string' },
          title: { type: 'string' },
          kind: { type: 'string', enum: Object.keys(BUILDER) },
          paths: { type: 'array', items: { type: 'string' }, description: 'the files the change will edit, e.g. web/src/m3/Card.tsx; a folder only for new files in it' },
          priority: { type: 'integer', minimum: 0, maximum: 5 },
          reason: { type: 'string' },
          size: { type: 'string', enum: ['small', 'large'], description: 'small: copy, a doc, or a change of one or two files with a plain done condition. Else large.' },
          after: { type: 'array', items: { type: 'string' }, description: 'the Depends rows that are still todo and are themselves in rows; empty when every dependency is done or in review' },
          risk: { type: 'string', enum: ['normal', 'hard', 'security'], description: 'security: touches auth, sessions, passkeys, write routes, agent permissions, the updater, install or join, secrets, or builds a shell, ssh or tmux command from input. hard: a design or a bug a plain build is likely to get wrong. Else normal.' },
        },
        required: ['id', 'title', 'kind', 'paths', 'priority', 'reason', 'size', 'risk', 'after'],
      },
    },
    skipped: {
      type: 'array',
      items: { type: 'object', properties: { id: { type: 'string' }, reason: { type: 'string' } }, required: ['id', 'reason'] },
    },
    owner_asks: {
      type: 'array',
      description: 'each priority 0 or 1 row that is blocked only on the owner',
      items: { type: 'object', properties: { id: { type: 'string' }, step: { type: 'string', description: 'the exact step the owner takes, and why, in plain words without row ids' } }, required: ['id', 'step'] },
    },
  },
  required: ['rows', 'skipped', 'owner_asks'],
}

const PLAN_SCHEMA = {
  type: 'object',
  properties: {
    park: { type: 'boolean' },
    parkReason: { type: 'string' },
    plan: { type: 'string' },
    extraChecks: { type: 'array', items: { type: 'string' }, description: 'commands that prove the done condition and that CI does not run. They run after the push through gate.sh, on an idle tailnet machine or on this box, so none may need podman or Playwright; a test in a CI suite needs no entry. Each must run as written: `yantrad` is binary-only, so use `--bin yantrad` and never `--lib`, and a nextest filter must match a test (check with `cargo nextest list`). Leave it empty when CI already proves the row.' },
  },
  required: ['park', 'plan', 'extraChecks'],
}

const VERIFY_SCHEMA = {
  type: 'object',
  properties: {
    finished: { type: 'boolean', description: 'true only when the log ends in its GATE_EXIT line. false means the gate still runs, and pass then means nothing' },
    pass: { type: 'boolean' },
    failures: { type: 'string', description: 'the failing command and the last 60 lines of its output' },
    flaky: { type: 'array', items: { type: 'string' }, description: 'tests that failed on CI, are in files that `git diff --name-only origin/main...HEAD` does not list, and passed when the failed jobs reran' },
    fixedChecks: { type: 'array', items: { type: 'string' }, description: 'only when a Then command is itself wrong (an unknown target, a filter that matches no test): every Then command, corrected' },
    machine: { type: 'string', description: 'what follows "gate-machine:" in the log, or "none" when the log has no such line' },
  },
  required: ['finished', 'pass', 'failures'],
}

const REVIEW_SCHEMA = {
  type: 'object',
  properties: {
    blocking: {
      type: 'array',
      items: {
        type: 'object',
        properties: { file: { type: 'string' }, line: { type: 'integer' }, issue: { type: 'string' } },
        required: ['file', 'issue'],
      },
    },
    minor: { type: 'array', items: { type: 'string' }, description: 'every other finding, one line each' },
    doneMet: { type: 'boolean', description: "the row's done condition is met and proved by a test" },
    head: { type: 'string', description: 'git rev-parse HEAD of the worktree you reviewed' },
  },
  required: ['blocking', 'minor', 'doneMet', 'head'],
}

const WALK_SCHEMA = {
  type: 'object',
  properties: {
    needs: { type: 'array', items: { type: 'string', enum: ['web', 'machine'] }, description: 'what `walk.sh needs` printed' },
    shots: { type: 'array', items: { type: 'string' }, description: 'absolute paths of the PNG and TXT files `walk.sh shoot` listed' },
    seen: { type: 'string', description: 'one line per screenshot: what it shows, and any console error from errors.txt' },
    mac: { type: 'string', enum: ['not-needed', 'pass', 'fail', 'unreachable'] },
    failures: { type: 'string', description: 'the failing command and the last 60 lines of its output' },
  },
  required: ['needs', 'shots', 'mac'],
}

const SHIP_SCHEMA = {
  type: 'object',
  properties: {
    status: { type: 'string', enum: ['merged', 'open', 'checks-failed', 'behind', 'failed'] },
    pr: { type: 'string' },
    failures: { type: 'string' },
  },
  required: ['status'],
}

const LOOK_SCHEMA = {
  type: 'object',
  properties: {
    looked: { type: 'boolean', description: 'true only when look.sh exited 0 and you read its pictures and texts' },
    skipped: { type: 'string', description: 'when looked is false: why, in one sentence. Else empty' },
    ask: { type: 'string', description: 'the exact step the owner takes so that the next run can look, and why. Empty when the owner need do nothing' },
    box: { type: 'string', description: 'the "box:" line look.sh printed, or empty' },
    findings: { type: 'array', items: { type: 'string' }, description: 'one line per wrong state: the page, what it shows, what it must show. A finding that an open row already names says which row' },
    rows: { type: 'array', items: { type: 'string' }, description: 'the Y-numbers of the rows you added' },
    pr: { type: 'string', description: 'the PR that added them, or empty' },
  },
  required: ['looked', 'skipped', 'ask', 'box', 'findings', 'rows', 'pr'],
}

// Y-835: docs/build-loop.md, "It looks at the real box first". The rows it adds are on origin/main before triage reads it.
const LOOK = `${REPO}/.claude/workflows/look.sh`
const LOOK_DIR = `${REPO}/.claude/build-loop/look/${TODAY}`
const LOOK_LOG = `${LOOK_DIR}/look.log`
const LOOK_SESSION = '~/.config/yantra/walk-session'
const LOOK_ASK = `Open the box's dashboard, go to Settings, then Devices, and press Make a token under Read-only session. Save the token on this laptop in ${LOOK_SESSION} and run chmod 600 on that file. The build loop reads the box's pages with it before it builds; without it each run skips that look.`
function lookPrompt() {
  return `Look at the real box before any row is built (docs/build-loop.md, "It looks at the real box first"). You open pages and press nothing: the box is the owner's real one.
1. Run \`mkdir -p ${LOOK_DIR} && rm -f ${LOOK_LOG}\`. The look installs the dashboard's packages when the checkout has none, waits for the laptop's lock for heavy commands and then opens each page in two browsers, which can take longer than a Bash call. look.sh takes that lock by itself, and the lock does not nest: never put heavy in front of it. ${DETACH(LOOK_LOG, 'LOOK_EXIT', `bash ${LOOK} ${LOOK_DIR}`)} ${BLOCK(LOOK_LOG, 'LOOK_EXIT')} It reads the owner's read-only session from ${LOOK_SESSION}. Never read, print or copy that file, and never put what it holds in a command, a row, a PR or your answer.
2. LOOK_EXIT=3 means the laptop holds no usable session. Return looked=false, the log's "look:" line as skipped, and this text as ask: "${LOOK_ASK}" LOOK_EXIT=4 means the box did not answer: return looked=false, the "look:" line as skipped and an empty ask. On any other value but 0, and when the line never comes, return looked=false, the last lines of the log as skipped and an empty ask. In each case findings and rows are empty.
3. On LOOK_EXIT=0, put the log's "box:" line in box. Read every TXT and PNG file in ${LOOK_DIR} with the Read tool, and read responses.txt and errors.txt there. Check the copy word by word in the TXT files, never only in a picture.
4. The session only reads, so the box answers 403 "this session is read-only" to some requests, and responses.txt lists each one. A surface that failed only on such a 403 is not a finding. Any other wrong state is one: a stale check, a missing chip, wrong or misspelt copy, an error or an empty screen where the page expects content, a layout broken at 390 px. When the box line says newer True, the box runs an older build than its channel offers: say so in each finding.
5. Run git -C ${REPO} fetch origin and read tracker.md with git -C ${REPO} show origin/main:tracker.md. Drop each finding that an open row there already names, and say which row in its line.
6. If findings remain, add one ⬜ todo row for each to tracker.md §3 in one docs PR. Run git -C ${REPO} worktree add -b look-${TODAY} ${WT_ROOT}/look-${TODAY} origin/main and work only there. Take the next free Y-numbers. A row says what to do and what done means, and stops (CLAUDE.md §B5). It opens with "**Box look, ${TODAY}:**" and what the page shows, which makes it priority 0. The repository is public: a row names no private repository, branch, thread title, address or person, and you commit or push no picture and no text file from the look. Commit "Y-NNN: add the rows from the box look" with the first new number, push the branch and open the PR with gh pr create --base main. Then run exactly one command, bare: bash ${MERGE_GUARD} <pr number> --merge "Y-NNN: add the rows from the box look (#<pr number>)". Never call \`gh pr merge\` yourself. After the merge, remove the worktree and the local branch. Return the row numbers and the PR. If the merge guard fails, return the PR and say so in skipped; the findings stay in your answer.
No AI attribution anywhere.`
}

function triagePrompt(exclude) {
  return `Run git -C ${REPO} fetch origin, then read tracker.md from origin/main with git -C ${REPO} show origin/main:tracker.md. Do not read the file in the checkout: it can be stale or on another branch.
Rank the open rows in its §3 that an agent can finish alone today.

Eligible: status ⬜ todo, every row in Depends is ✅ done or 🔵 review (a 🔵 review row has merged; only a release has not marked it) or is itself eligible today, and an agent can prove the done condition on this Linux box with cargo, podman and Playwright. A row that depends on an eligible todo row is eligible too: list those dependencies in after, and the run starts it when they merge (Y-853). A chain of such rows is eligible to its end.
Not eligible: anything docs/build-loop.md excludes. That covers rows that need the owner, a phone, a Pi, audio hardware, the Mac's keyboard or screen, Figma or Claude Design, a release cut, a new or amended ADR, or an answer to an open question. A check on a Mac over ssh is eligible: \`ssh biswa@bishwajeets-macbook-pro\` reaches the real Mac.
Also skip: ${exclude.length ? exclude.join(', ') : 'nothing else'}.
Also skip a row that an earlier report in ${REPO}/.claude/build-loop/ parked, unless its reason no longer holds on origin/main.${RETRY.length ? `\nThe owner asked to retry these parked rows, so they are eligible if nothing else rules them out: ${RETRY.join(', ')}. An open PR does not rule a retried row out: it continues on that PR's branch.` : ''}

Priority, from docs/build-loop.md: 0 = a defect the owner or the box look found on the real box (the row quotes the owner, the walk or the box look), 1 = a row that milestone M18 (the daily driver) lists, 2 = closes or unblocks another open milestone, 3 = another defect or a red suite, 4 = a feature whose dependencies are done, 5 = debt. Ties go to the lower Y-number.
Put each priority 0 or 1 row that is blocked only on the owner in owner_asks, with the exact step the owner takes and why. If owner_asks is not empty, return no row of priority 3 or higher in rows: move them to skipped with the reason "waits behind an owner ask".${only ? ` The owner named these rows for this run, so that rule does not hold for them: ${only.join(', ')}.` : ''}
For each eligible row give its size, its kind (rust-transport for ssh, tmux or socket code; rust; web; docs), its risk (security, hard or normal, as the schema says) and the files it will edit: read the code to find them, because a folder such as web/src blocks every other row in it. Put every row you rejected in skipped with one line of reason.`
}

const rank = (rows) => [...rows].sort((a, b) => a.priority - b.priority || Number(a.id.slice(2)) - Number(b.id.slice(2)))
// Rows that edit the same file never run at once; ship rebases one row at a time, so other overlaps resolve there.
// A folder claims only new files in it (the schema says so), so only two claims on one file clash.
// On 2026-11-11 Y-687 claimed crates/yantrad/src/ and web/e2e/ and held four rows for its whole build.
const files = (r) => r.paths.filter((p) => !p.endsWith('/'))
const clash = (a, b) => files(a).some((p) => files(b).includes(p))

// The owner's own services run in podman on this box: a blanket `podman rm -f` took the chat agent down three times on 2026-11-03.
const CLEANUP = `Afterwards remove only the test containers: those with label yantra-fixture (podman ps -aq --filter label=yantra-fixture) and those named yantra-e2e-*. Never stop or remove any other container.`

// Every agent pays a ~50k-token start-up cost (2026-11-02 run), so the stages below share agents where the model rule allows.
// Y-493 parked because the agent read the log tail while the gate still ran, so the run must end in a sentinel line.
// Y-704: a subagent's turn ends before a Monitor fires, so 18 wait agents on 2026-11-10 returned at once and waited for nothing.
// On 2026-11-11 Y-687's gate shell died with the agent that started it; four wait agents then waited 2.5 h on a log that could never end.
const DETACH = (log, line, cmd) => `Write this one line to ${log}.sh: \`( ${cmd} ) > ${log} 2>&1; echo "${line}=$?" >> ${log}\`. Then start it so it outlives your turn: \`setsid nohup bash ${log}.sh </dev/null >/dev/null 2>&1 & echo $! > ${log}.pid\`.`
// Y-859: a subagent's cache lives 5 minutes, so a wait call ends at 4.5; a 9.5-minute wait rewrote the whole context after each one.
const BLOCK = (log, line) => `Wait with a blocking Bash call, not Monitor: \`p=$(cat ${log}.pid); timeout 270 bash -c "until grep -q '^${line}=' ${log}; do kill -0 $p 2>/dev/null || grep -q '^${line}=' ${log} || echo '${line}=1 (the background job died)' >> ${log}; sleep 20; done"\` with the Bash timeout set to 300000. Exit 124 means the line is not there yet: run the same call again, up to 10 times.`
const WAIT = (gateLog) => `${BLOCK(gateLog, 'GATE_EXIT')} Judge pass from GATE_EXIT and the failing tests, never from a partial tail. Return finished=false only after 10 calls end in 124: the run then sends another agent to wait.`
const GATE_HOW = (wt, gateLog) => `CI can take longer than a 10-minute Bash call. Run \`mkdir -p ${GATE_LOGS} && rm -f ${gateLog}\`, then run the Then commands and the merge guard in the background. ${DETACH(gateLog, 'GATE_EXIT', `bash ${GATE_SH} run ${wt} '<the Then commands, joined by &&>' && bash ${MERGE_GUARD} <pr number>`)} Leave out the gate.sh part when Then says nothing more. gate.sh sends the commands to an idle machine on the tailnet, or runs them here when none is idle, and its first line names the machine. ${WAIT(gateLog)}`

// A counter, not the clock, names the log: a prompt that changes on every run defeats the resume cache.
const gateRuns = {}
const nextGateLog = (row, label) => `${GATE_LOGS}/${TODAY}-${row.id}-${label}-${(gateRuns[row.id] = (gateRuns[row.id] || 0) + 1)}.log`

// Y-649 and Y-653 parked on 2026-11-09 with no red test: the gate agent returned before GATE_EXIT, and that counted as a failed round.
async function untilFinished(row, wt, gateLog, label, v) {
  for (let i = 1; v && !v.finished && i <= 6; i++) {
    v = await agent(
      `The gate for ${row.id} in ${wt} runs in the background and writes to ${gateLog}. Do not start it again and do not change any file. If the log does not exist, the gate never started: return finished=true, pass=false. ${WAIT(gateLog)}
${FLAKY}`,
      { label: `wait:${row.id}:${label}:${i}`, phase: 'Build', schema: VERIFY_SCHEMA, model: 'sonnet', effort: 'low' },
    )
  }
  if (v && !v.finished) return { ...v, pass: false, failures: `The gate did not finish in 6 waits. Log: ${gateLog}` }
  return v
}

// A slow-network test outside the diff parked Y-585, so a failure outside the diff gets one rerun before it counts.
const FLAKY = `When a check fails, find its run with \`gh pr checks <pr number>\` and read the failed job log with \`gh run view <run-id> --log-failed\`. Put the failing check, its run id and the last 60 lines of the failing test's output in failures. A failure is a retry, not a failure, when its test file is outside \`git diff --name-only origin/main...HEAD\`: rerun the failed jobs once with \`gh run rerun <run-id> --failed\`, then truncate the log, run the merge guard into it again in a background shell, and wait as before. If every failure is like that and the rerun passes, report pass=true and list those tests in flaky. Any other failure keeps pass=false.`

// A web or docs row is built by Sonnet, so one Sonnet agent can run the gate and fix what it finds.
async function verifyAndFix(row, wt, plan, label, attempts) {
  const gateLog = nextGateLog(row, label)
  return untilFinished(row, wt, gateLog, label, await
    agent(
      `Run the CI gate for ${row.id} in ${wt}, fix what fails, and report whether it passes at the end.
Gate: ${GATE(row)}
Then: ${plan.extraChecks.join(' && ') || 'nothing more'}
${GATE_HOW(wt, gateLog)} Each rerun of the gate writes to the same log: truncate it first.
If a check fails, read its failed job log, find the cause, fix the code, run the fast local checks for it, commit, and run the gate again: it pushes the fix. Stop after ${attempts} gate runs.
${FLAKY} Do not change code for a flaky test.
A screenshot that the row's change was meant to alter: regenerate it with \`~/.claude/bin/heavy just web-e2e --update-snapshots=changed <spec>\`, naming only the specs that hold it, and commit the images. A screenshot it was not meant to alter is a regression: fix the code.
If a Then command fails before any test runs because the command is wrong, not the code, correct it and return the corrected list as fixedChecks.${RULES(wt)}`,
      { label: `gate:${row.id}:${label}`, phase: 'Build', schema: VERIFY_SCHEMA, model: 'sonnet', effort: 'medium' },
    ),
  )
}

async function verify(row, wt, plan, label) {
  const gateLog = nextGateLog(row, label)
  return untilFinished(row, wt, gateLog, label, await
    agent(
      `Run the CI gate for ${row.id} in ${wt} and report whether it passes. Do not change any file.
Gate: ${GATE(row)}
Then: ${plan.extraChecks.join(' && ') || 'nothing more'}
If a Then command fails before any test runs because the command is wrong, not the code, correct it, run the corrected one, judge pass on that, and return the corrected list as fixedChecks.
${GATE_HOW(wt, gateLog)}
${FLAKY}`,
      { label: `verify:${row.id}:${label}`, phase: 'Build', schema: VERIFY_SCHEMA, model: 'sonnet', effort: 'low' },
    ),
  )
}

async function fix(row, wt, what, escalate = false) {
  const b = escalate || risky(row) ? HARD : BUILDER[row.kind]
  return agent(
    `Fix ${row.id} in ${wt}. ${what}
When CI failed, find the run with \`gh pr checks ${branchOf(row)}\` and read its failed job log with \`gh run view <run-id> --log-failed\`. Find the cause before you change code. Commit the fix and do not push: the next gate pushes it and CI tests it. Run only the fast local checks. ${CLEANUP}${RULES(wt)}`,
    { label: `fix:${row.id}`, phase: 'Build', model: b.model, effort: b.effort },
  )
}

const gateMachine = {}
const noteMachine = (row, v) => {
  if (v?.machine && v.machine !== 'none') gateMachine[row.id] = v.machine
}

async function verifyUntilGreen(row, wt, plan, rounds) {
  if (DRY) return (log(`${row.id}: dry run, so no push and no CI gate`), true)
  const selfFix = row.kind === 'web' || row.kind === 'docs'
  if (selfFix) {
    const v = await verifyAndFix(row, wt, plan, 'g', rounds)
    noteMachine(row, v)
    if (v?.fixedChecks?.length) plan.extraChecks = v.fixedChecks
    if (v?.flaky?.length) log(`${row.id}: retried outside its diff, passed alone: ${v.flaky.join(', ')}`)
    return !!(v && v.pass)
  }
  for (let i = 1; i <= rounds; i++) {
    const v = await verify(row, wt, plan, String(i))
    noteMachine(row, v)
    // A wrong check is the plan's bug, and no code fix can make it pass.
    if (v?.fixedChecks?.length) plan.extraChecks = v.fixedChecks
    if (v?.flaky?.length) log(`${row.id}: retried outside its diff, passed alone: ${v.flaky.join(', ')}`)
    if (v && v.pass) return true
    if (i === rounds) return false
    if (v) await fix(row, wt, `The gate failed:\n${v.failures}`)
  }
  return false
}

// Y-660: the gate runs against the fixture, so a visible row is also walked on the real product, and a machine row
// also runs on the real Mac. walk.sh holds the paths that decide which, and its guard refuses the merge without it.
const WALK = `${REPO}/.claude/workflows/walk.sh`
const WALK_WAIT = (log) => `${BLOCK(log, 'WALK_EXIT')} Never return while it runs.`
async function walk(row, wt) {
  // The branch's own walk.sh, so a row that changes the walk is walked by its change; the guard stays main's.
  const WALK = `${wt}/.claude/workflows/walk.sh`
  return serialWalk(() =>
    agent(
      `Walk ${row.id} in ${wt} on the real product. Do not change any tracked file.
1. Run \`bash ${WALK} needs ${wt}\`. Return its lines as needs. If it prints nothing, return needs=[], shots=[], mac=not-needed and stop.
2. Run \`bash ${WALK} up ${wt}\`. It builds the branch's yantrad and dashboard and serves them against the real fleet on a spare port. A cold build takes longer than a Bash call, so run \`mkdir -p ${wt}/.walk && rm -f ${wt}/.walk/up.log\`. ${DETACH(`${wt}/.walk/up.log`, 'WALK_EXIT', `bash ${WALK} up ${wt}`)} ${WALK_WAIT(`${wt}/.walk/up.log`)} Go on only when WALK_EXIT=0.
3. Read \`git diff origin/main...HEAD\` and web/src/router.ts, and choose the routes that show what the row changed. For a machine row, choose the screens that show that path: the fleet, the machine's page, or the Chat. Run \`bash ${WALK} shoot ${wt} <route>...\`. When the row changes a colour, a surface or a theme, name each route twice, plain and with the suffix @dark. When the row changes the session screen, walk.sh adds a live session in both schemes and the first workspace's screen itself; when the owner has no workspace, that one is the walk's own, named walk. In that workspace, \`up\` runs one real Chat turn that changes no file, and \`shoot\` adds the screen of its thread (Y-856). Only open pages; never press a control that writes, because the machines are real.
4. Read every PNG and TXT file it lists with the Read tool, and read ${wt}/.walk/shots/errors.txt. Describe each screen in seen.
5. Always run \`bash ${WALK} down ${wt}\`, also after a failure.
6. If needs has machine, run it in the background: \`rm -f ${wt}/.walk/mac.log\`. ${DETACH(`${wt}/.walk/mac.log`, 'WALK_EXIT', `bash ${WALK} mac ${wt}`)} ${WALK_WAIT(`${wt}/.walk/mac.log`)} WALK_EXIT=0 is pass, WALK_EXIT=2 is unreachable, any other value is fail. Put the tail of ${wt}/.walk/test-mac.log in failures. Else mac=not-needed.
${CLEANUP}`,
      { label: `walk:${row.id}`, phase: 'Build', schema: WALK_SCHEMA, model: 'sonnet', effort: 'low' },
    ),
  )
}

// Returns the walk, or a reason to park. A failing Mac run is red like the gate, so it gets one fix.
async function walkUntilGreen(row, wt, plan) {
  for (let i = 1; ; i++) {
    const w = await walk(row, wt)
    if (!w) return 'the walk agent died'
    if (w.needs.length && !w.shots.length) return `a ${w.needs.join(' and ')} row needs screenshots, and the walk took none: ${w.failures || ''}`
    if (w.mac === 'unreachable') return 'the row needs the real Mac, and it is unreachable'
    if (w.mac !== 'fail') return w
    if (i === 2) return `just test-mac stayed red: ${w.failures || ''}`
    await fix(row, wt, `\`just test-mac\` failed on the real Mac:\n${w.failures || ''}`)
    if (!(await verifyUntilGreen(row, wt, plan, 2))) return 'the gate went red after the test-mac fix'
  }
}

const shown = (w) =>
  w.needs.length
    ? `\nThe walk ran the branch on the real fleet. Read each screenshot and each text file with the Read tool and judge them against the row's outcome in tracker.md: ${w.shots.join(', ')}. Check the copy word by word in the text files, never only in an image: an eye reading a screenshot corrects a misspelt word. A wrong or misspelt word, a layout broken at 390 px, an error or an empty screen where the row expects content is blocking. Load the m3-expressive skill and judge the design too: raw text dumps, monospace walls, unstyled lists, weak hierarchy, cramped or uneven spacing, or detail the owner does not need shown before what needs the owner is blocking. The walker saw: ${w.seen || 'nothing noted'}.${w.mac === 'pass' ? ' `just test-mac` passed on the real Mac.' : ''}`
    : ''

async function runRow(row, built = () => {}) {
  const branch = branchOf(row)
  const wt = `${WT_ROOT}/${branch}`
  const park = (reason) => ({ id: row.id, title: row.title, status: 'parked', reason, branch, gateMachine: gateMachine[row.id] || 'none' })

  // A retried row was parked on review findings, and only the report remembers them.
  const retried = RETRY.includes(row.id) ? `\nThe owner asked to retry this parked row. Read why it was parked in the reports in ${REPO}/.claude/build-loop/, and fix those findings first.` : ''

  // Y-836: a small row skips the planner; the builder sets up and plans for itself.
  const small = row.size === 'small' && !risky(row)
  const SETUP = `First set up the worktree. In ${REPO}: git fetch origin. Keep any work already on branch ${branch}, and never reset or delete its commits: they are work a parked run kept.
- If ${wt} exists, use it as it is.
- Else if branch ${branch} exists, run git worktree add ${wt} ${branch}.
- Else run git worktree add -b ${branch} ${wt} origin/main.`
  const plan = small ? { plan: `${SETUP}\nThen read the row in tracker.md and the code it touches, and make the smallest change that meets its done condition.${retried}`, park: false } : await agent(
    `First set up the worktree. In ${REPO}: git fetch origin. Keep any work already on branch ${branch}, and never reset or delete its commits: they are work a parked run kept.
- If ${wt} exists, use it as it is.
- Else if branch ${branch} exists, run git worktree add ${wt} ${branch}.
- Else run git worktree add -b ${branch} ${wt} origin/main.
If ${branch} has commits ahead of origin/main, read them (git log -p origin/main..HEAD) and plan from where they stop.
Then plan ${row.id} ("${row.title}") in ${wt}. Read the row in tracker.md, the CLAUDE.md, tracker.md and llms.txt of each crate it touches, and the code.${retried}
Write a short plan and the checks that prove the row's done condition. Set park=true if the row needs something docs/build-loop.md excludes.${RULES(wt)}`,
    { label: `plan:${row.id}`, phase: 'Build', schema: PLAN_SCHEMA, ...(risky(row) ? HARD : { model: 'opus', effort: row.kind === 'rust-transport' ? 'high' : 'medium' }) },
  )
  if (!plan) return park('the planner died')
  if (plan.park) return park(plan.parkReason || 'the planner parked it')

  const b = risky(row) ? HARD : BUILDER[row.kind]
  await agent(
    `Build ${row.id} ("${row.title}") in ${wt} to this plan:\n${plan.plan}\n
Write the tests that prove the done condition first, then the code. Run the fast checks yourself. Before you commit, load the simplify skill and apply it to git diff origin/main...HEAD, so the reviewer reads the final code. Commit.${RULES(wt)}`,
    { label: `build:${row.id}`, phase: 'Build', model: b.model, effort: b.effort },
  )
  // Y-723: CI, the walk, review and ship wait in the background; the slot goes to the next build.
  built()
  if (!(await verifyUntilGreen(row, wt, plan, 3))) return park('the gate stayed red after 3 rounds')
  let w = await walkUntilGreen(row, wt, plan)
  if (typeof w === 'string') return park(w)

  const REVIEW_RULE = `Put every finding in blocking or minor; none may be dropped. A finding is blocking when it makes the feature fail on a platform the row or the crate targets, stalls or drops the user's work, leaves state wrong after a failure, leaks a secret or private text, or breaks a crate invariant or a CLAUDE.md rule. Anything you would call "should hold the merge" is blocking. Only style, cost, cleanup and unlikely edge cases are minor. Do not change any file.`
  let r = await agent(
    `Review the change for ${row.id} in ${wt} (git diff origin/main...HEAD). You did not write it.
Load the code-review skill and review at high effort, with the target \`${wt}\` named explicitly: a review run without it reads the main checkout. Check it against the row's done condition in tracker.md and against the invariants of each crate it touches.${shown(w)}
${REVIEW_RULE}`,
    { label: `review:${row.id}:1`, phase: 'Review', schema: REVIEW_SCHEMA, ...(row.risk === 'security' ? FABLE : { model: 'opus', effort: 'high' }) },
  )
  // The 2026-11-02 run parked four rows after one fix, so a row gets two fixes, and a re-check reads only the findings and the fix.
  for (let fixes = 1; r && !(r.blocking.length === 0 && r.doneMet); fixes++) {
    if (fixes > 2) return park(`review still blocking: ${r.blocking.map((x) => x.issue).join('; ') || 'done condition not met'}`)
    const issues = r.blocking.map((x) => `- ${x.file}${x.line ? ':' + x.line : ''} ${x.issue}`).join('\n') + (r.doneMet ? '' : "\n- The row's done condition is not met or not proved by a test.")
    const base = r.head || 'HEAD~1'
    await fix(row, wt, `A reviewer found:\n${issues}\nFix every point. A fix that changes the approach must also update the tests and the docs it touches.`, fixes > 1)
    if (!(await verifyUntilGreen(row, wt, plan, 2))) return park('the gate went red after review fixes')
    w = await walkUntilGreen(row, wt, plan)
    if (typeof w === 'string') return park(w)
    // Y-836: a small row trusts CI after one fix instead of a second review.
    if (small) { r = { ...r, blocking: [], doneMet: true }; break }
    r = await agent(
      `Re-check the change for ${row.id} in ${wt}. You did not write it. An earlier review blocked it on:\n${issues}\n
Read the fix (git diff ${base}..HEAD) and the code each point names. For each point, decide if the fix resolves it. Also report any new defect the fix brings in. Do not review the rest of the change again.${shown(w)}
${REVIEW_RULE}`,
      { label: `review:${row.id}:${fixes + 1}`, phase: 'Review', schema: REVIEW_SCHEMA, model: 'opus', effort: 'medium' },
    )
  }
  if (!r) return park('the reviewer died')

  const title = titleOf(row)
  // The merge guard waits for CI on the rebased commit, so a rebase needs no gate of its own.
  const ship = () =>
    serialShip(() =>
      agent(
        `Ship ${row.id} from ${wt}, branch ${branch}. CI passed on the branch.
0. git fetch origin. Run \`gh pr view ${branch} --json mergeStateStatus -q .mergeStateStatus\`. Only if it says DIRTY, rebase on origin/main and resolve the conflicts; if one cannot be resolved, abort the rebase and return failed. Do not edit tracker.md, docs/session-log.md or any summary file: the record stage does that.${DRY ? `
1. Dry run: do not push. Return status open.` : `
1. Push the branch: ${PUSH_PR(row)}
2. ${w.needs.length ? `Run \`bash ${WALK} publish ${wt} <pr number>\`. It posts the walk's screenshots on the PR. If it fails, return failed with its output. ` : ''}Run exactly one command: bash ${WALK} guard <pr number> && bash ${REPO}/.claude/workflows/merge-guard.sh <pr number> --merge "${title} (#<pr number>)". The merge guard merges only when every check is green; never call \`gh pr merge\` yourself. The walk guard exits non-zero when the PR changes a screen or a machine path and has no walk comment. The merge guard waits for every check on the rebased commit and exits non-zero unless all are green. Run it bare: do not pipe it, redirect it or wrap it, because a pipe hides the guard's exit code and the merge then runs on a red check (Y-646). Never merge outside this command, and never call a red check unrelated. If the walk guard fails, return failed with its output. If the merge guard fails, return checks-failed with the failing check's log tail.
3. If GitHub says the branch conflicts, return status behind.
4. After a merge, run git worktree remove ${wt} from ${REPO} and delete the local branch.`}`,
        { label: `ship:${row.id}`, phase: 'Ship', schema: SHIP_SCHEMA, model: 'sonnet', effort: 'medium' },
      ),
    )

  let s = await ship()
  if (s && s.status === 'checks-failed') {
    await fix(row, wt, `CI failed on the PR ${s.pr || ''}:\n${s.failures || ''}`)
    if (!(await verifyUntilGreen(row, wt, plan, 2))) return { ...park('CI failed and the fix stayed red'), pr: s.pr }
    w = await walkUntilGreen(row, wt, plan)
    if (typeof w === 'string') return { ...park(w), pr: s.pr }
    s = await ship()
  }
  if (s && s.status === 'behind') s = await ship()
  if (!s) return park('the shipper died')
  return { id: row.id, title: row.title, status: s.status, pr: s.pr || '', reason: s.failures || '', branch, gateMachine: gateMachine[row.id] || 'none' }
}

const attempted = new Set()
const results = []
const skipped = new Map()

phase('Look')
const NO_LOOK = (skipped) => ({ looked: false, skipped, ask: '', box: '', findings: [], rows: [], pr: '' })
const look = DRY
  ? NO_LOOK('a dry run does not look at the box')
  : (await agent(lookPrompt(), { label: 'look', phase: 'Look', schema: LOOK_SCHEMA, model: 'sonnet', effort: 'medium' })) || NO_LOOK('the look agent died')
log(look.looked ? `Look: ${look.box}; ${look.findings.length} findings, ${look.rows.length} new rows` : `Look skipped: ${look.skipped}`)

// One triage serves the run: the 2026-11-02 run re-triaged before every batch and got the same ranking four times.
phase('Triage')
const t = await agent(triagePrompt([]), { label: 'triage', phase: 'Triage', schema: TRIAGE_SCHEMA, model: 'opus', effort: 'medium' })
if (t) for (const s of t.skipped) skipped.set(s.id, s.reason)
const asks = t?.owner_asks || []
// A pool, not batches: a row starts as soon as a slot frees, so one slow row no longer holds the next two.
const pool = t ? rank(t.rows.filter((r) => !only || only.includes(r.id))) : []
// Y-723 (owner, 2026-11-11): PARALLEL caps the rows that plan and build. A row that waits on CI holds no slot.
const running = new Map()
const building = new Set()
for (;;) {
  while (building.size < PARALLEL && results.length + running.size < MAX_ROWS) {
    // Y-853: a row waits in the pool until every row in its after has merged in this run.
    for (const x of pool) {
      const dead = (x.after || []).find((d) => results.some((o) => o.id === d && o.status !== 'merged') || !pool.some((y) => y.id === d))
      if (!attempted.has(x.id) && dead) {
        attempted.add(x.id)
        skipped.set(x.id, `Depends on ${dead}, which did not merge in this run.`)
      }
    }
    const ready = (x) => (x.after || []).every((d) => results.some((o) => o.id === d && o.status === 'merged'))
    const r = pool.find((x) => !attempted.has(x.id) && ready(x) && ![...running.values()].some((y) => clash(x, y.row)))
    if (!r) break
    attempted.add(r.id)
    log(`Start: ${r.id} (p${r.priority}, ${r.kind})`)
    building.add(r.id)
    let wake
    const freed = new Promise((res) => (wake = res))
    const built = () => (building.delete(r.id), wake())
    const done = runRow(r, built)
      .catch(() => null)
      .then((o) => {
        results.push(o || { id: r.id, title: r.title, status: 'parked', reason: 'the row agent died' })
        running.delete(r.id)
        built()
      })
    running.set(r.id, { row: r, done, freed })
  }
  if (!running.size) break
  await Promise.race([...running.entries()].flatMap(([id, x]) => (building.has(id) ? [x.done, x.freed] : [x.done])))
}
if (pool.some((r) => !attempted.has(r.id))) log(`Stopped at maxRows=${MAX_ROWS}; ${pool.filter((r) => !attempted.has(r.id)).map((r) => r.id).join(', ')} not started.`)

// Y-836: one docs-only PR records the wave, so no row conflicts on the shared files and its CI takes seconds.
const merged = results.filter((r) => r.status === 'merged')
if (merged.length && !DRY) {
  phase('Record')
  await agent(
    `Record the build loop's wave of ${TODAY}. In ${REPO}: git fetch origin, then git worktree add -b build-loop-record-${TODAY} ${WT_ROOT}/build-loop-record-${TODAY} origin/main, and work only there. These PRs merged: ${JSON.stringify(merged.map((r) => ({ id: r.id, title: r.title, pr: r.pr })))}.
1. In tracker.md set each row to 🔵 review and add "**Merged ${TODAY}** by the build loop (#<pr>)." with one line on what shipped. Update the row; never add a second one. Then check: grep -oE '^\\| Y-[0-9]+ \\|' tracker.md | sort | uniq -d prints nothing.
2. Append one entry per row to docs/session-log.md for ${TODAY}, in the style of the entries above it.
3. Read each PR's diff (gh pr diff <pr>). Where it changed what a crate's llms.txt or README.md, the root llms.txt or README.md says, update that sentence (CLAUDE.md §B5). Change nothing else.
4. Move every ✅ done, ✅ closed or ⚫ dropped row from tracker.md §3 to the archive file of its milestone in docs/archive/ (m14-m18.md for M14 to M18, m19.md for M19 or later and rows with no milestone), verbatim, and update that file's header with the date, Y-862 and the row count. Then run the uniq -d check from step 1 and grep that no moved id stays in tracker.md.
5. Commit "build loop: record the wave of ${TODAY}", no AI attribution. Push, open a PR with that title, and run bash ${REPO}/.claude/workflows/merge-when-green.sh <pr> "build loop: record the wave of ${TODAY} (#<pr>)". Then run git worktree remove from ${REPO}.${RULES(`${WT_ROOT}/build-loop-record-${TODAY}`).replace(/- Do not edit tracker.md[^\n]*\n/, '')}`,
    { label: 'record', phase: 'Record', model: 'sonnet', effort: 'medium' },
  )
}

phase('Report')
await agent(
  `Write ${REPORT} (create the folder if needed). If it exists, an earlier run today wrote it: keep its text and append this run under a \`## Another run\` heading. It is the owner's morning report for the build loop on ${TODAY}. Plain prose, CLAUDE.md §A6.
Open with what the owner must do, if anything: one short paragraph per ask, the exact step and why, no row ids. The look's ask comes first when it has one. Asks: ${JSON.stringify(asks)}
Then one paragraph on the look at the real box: the box's version and channel, what the look saw and the rows it added, or that the run skipped the look and why. Look: ${JSON.stringify(look)}
Then one line: how many rows merged, stayed open and parked.
Then a table: row, title, outcome, PR, the machine that ran its gate (gateMachine), and for parked rows the reason and the branch that holds the work.
Then the rows triage skipped, one line each.
Results: ${JSON.stringify(results)}
Skipped: ${JSON.stringify([...skipped].map(([id, reason]) => ({ id, reason })))}`,
  { label: 'report', phase: 'Report', model: 'sonnet', effort: 'low' },
)

return { report: REPORT, look, asks, results, skipped: [...skipped].map(([id, reason]) => ({ id, reason })) }
