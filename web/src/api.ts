// Unions rather than optional properties: a `sessions?: Session[]` compiles
// and lets an unreachable machine render as "0 sessions".

import type { SlashCommand } from './api/thread'

export type Looked<T> =
  /** `retrying` (Y-745): the newest look failed with this reason, and `data` is the look before it. */
  | { looked: 'ok'; age_seconds: number; retrying?: string; data: T }
  | { looked: 'failed'; age_seconds: number; error: string }
  | { looked: 'never' }

// What the writes in `api/mutations.ts` send and answer (Y-341). The forms
// that predate that layer still spell these out for themselves.

/** `POST /api/workspaces`. `startup` omitted is "just a shell". */
export type Create = {
  name: string
  machine: string
  repo: string
  startup?: string
}

/** What `PATCH /api/workspaces/{name}` reads. A field left out is left alone,
 *  and `startup: null` is the one `null` that means something — it is
 *  `--no-startup`, and the only way a command set once is ever taken away. */
export type Change = {
  machine?: string
  repo?: string
  startup?: string | null
}

/** `DELETE /api/workspaces/{name}`. `removed: false` is a workspace that was
 *  already gone, which is the state asked for and never a failure (I-30), and a
 *  `null` machine is a file that never parsed and so named none. */
export type Removed = { machine: string | null; removed: boolean }

/** `DELETE /api/machines/{machine}/sessions/{session}`. `killed: false` is a
 *  session that was already gone, which is the state asked for (I-30). */
export type Killed = { machine: string; session: string; killed: boolean }

export type Machine = {
  name: string
  dns_name: string
  // The first Tailscale IPv4; null is a node that reported none (Y-343).
  address: string | null
  os: 'linux' | 'macOS' | 'iOS' | 'windows' | 'android' | (string & {})
  // Tailscale's `Online`, or a WireGuard handshake in the last 180 s (Y-626).
  online: boolean
  // Online only because the node answered a handshake: the control server cannot see it.
  control_lost: boolean
  expired: boolean
  // RFC 3339; null is key expiry off.
  key_expires: string | null
  // Present as null, and meaningless when `online` — I-39.
  last_seen: string | null
  // null is "never heard from" and is not a beat that reports zero (I-47).
  heartbeat: Beat | null
  // Y-404: only `yours` counts or runs a session. `shared` is another Tailscale
  // account's node; `tagged` is the tailnet's, and wins over a matching owner.
  ownership: 'yours' | 'shared' | 'tagged'
  // Y-582: the node yantrad runs on, named by the daemon from its bound address.
  hub: boolean
}

// ADR-0013 §2: two variants, so unknown power cannot be spelled. A string and
// an object, so neither can be misread as the other.
export type Power = 'ac' | { battery: { percent: number } }

/** What a machine last said about itself, aged from when it *arrived* — the
 *  beat's own `sent_at` is diagnostic and never the freshness source. */
export type Beat = {
  age_seconds: number
  arch: string
  labels: string[]
  free_ram_mb: number
  free_disk_mb: number
  cpu_busy_pct: number
  power: Power
}

export type Workspace = {
  name: string
  machine: string
  repo: string
  // null is "just a shell", which is a state and not an absence.
  startup: string | null
}

/** One entry of `GET /api/workspaces`. Y-054's rule applied to a file rather
 *  than a machine: one that did not load stays in the list under its name
 *  carrying why, and the workspaces beside it are still answered.
 *
 *  A failed entry is named *below* the table rather than drawn as a row in it —
 *  it has no machine to show a state for, nothing for `ACT` or `TERMINAL` to
 *  target, and `EDIT` cannot repair it, since `update` loads before it writes.
 *  `/w/{name}/repair` is where the file itself is edited (ADR-0020). */
export type Listed =
  | ({ loaded: 'yes' } & Workspace)
  | { loaded: 'no'; name: string; error: string }

/** `GET /api/workspaces/{name}/repair`, which `/w/{name}/repair` draws — the
 *  file's bytes and the reason they will not load.
 *
 *  **It answers 409 for a file that loads**, so opening it is itself the
 *  question *is this broken*. The `POST` beside it sends `{ text }` back and
 *  refuses bytes that still will not load, naming the next error
 *  ([ADR-0020](../../docs/adr/0020-a-raw-write-only-from-broken-to-valid.md)).
 *  Both are on the write authoriser: a file's raw bytes are the one thing
 *  `GET /api/workspaces` does not publish. */
export type Broken = {
  name: string
  // On the machine running the daemon, which is the other way to fix it.
  path: string
  text: string
  error: string
}

/** `POST /api/workspaces/{name}/up`. `attached` beside `launched: false` is the
 *  idempotent success §B4 requires, and never a failure to report (I-30). */
export type Opened = {
  machine: string
  session: 'created' | 'attached'
  launched: boolean
  term: string
}

/** `POST /api/workspaces/{name}/down`. `stopped: false` is "there was nothing
 *  running", and `ending` is null for a session that held no agent (Y-099). */
export type Stopped = {
  machine: string
  stopped: boolean
  ending: string | null
}

/** `POST /api/workspaces/{name}/resume`. `resumed: false` is an agent already
 *  working in that session, which ADR-0015 leaves exactly as it is. */
export type Resumed = {
  machine: string
  resumed: boolean
  term: string
}

/** The text frame a browser sends on either terminal socket — one addressed by
 *  workspace name, one by machine and session (ADR-0022) — first and on every
 *  resize. Binary frames either way are terminal bytes, and a text frame coming
 *  back is why the terminal could not be opened. */
export type TerminalSize = {
  rows: number
  cols: number
  term: string
}

/** The text frame a one-off terminal ends on
 *  ([ADR-0030](../../docs/adr/0030-a-one-off-terminal-runs-only-a-command-an-install-left.md)
 *  §5): the command's exit status, `null` where none could be read. It is the
 *  one text frame from the daemon that is not a refusal. */
export type TerminalExit = {
  exit: number | null
}

export type Session = {
  name: string
  windows: number
  // A client count, so 0 means detached.
  attached: number
  // tmux's own formatting on the remote machine's clock. Opaque.
  created: string
  // The same moment as Unix seconds, to age (Y-343).
  created_at: number
}

export type MachineSessions =
  | { machine: string; reached: 'yes'; sessions: Session[] }
  | { machine: string; reached: 'no'; error: string }

// A sibling of `status` rather than part of `running`, and it outlives it: a
// pane can die under a process claude's registry still lists.
export type AgentSession = {
  id: string
  pid: number
}

/** Every `Verdict` by name: `no_agent` is a plain shell and ordinary (Y-091),
 *  `unclear` beside it is R-2's contradiction, `awaiting_trust` is I-49. */
export type AgentState =
  | { state: 'no_session' }
  | { state: 'running' }
  | { state: 'finished' }
  | { state: 'stopped' }
  | { state: 'crashed'; exit_status: number }
  | { state: 'killed'; signal: string }
  | { state: 'no_agent' }
  | { state: 'awaiting_trust' }
  | { state: 'unclear'; because: string }

export type WorkspaceStatus = { workspace: string; machine: string } & (
  | { reached: 'yes'; status: AgentState; session: AgentSession | null }
  | { reached: 'no'; error: string }
)

/** A `null` status is Y-084's 404, or a workspace the last agent look predates
 *  — the two readings are taken on their own clocks and can disagree. */
export type AgentRow = { workspace: Workspace; status: WorkspaceStatus | null }

/** [D2](../../docs/design/02-setup.md) §3.1's checks, one report per machine.
 *  `unknown` is a question that could not be asked and is never a shade of
 *  `absent` — the two send a reader to different places (R-23). */
export type CheckState = 'present' | 'absent' | 'unknown'

export type Check = {
  check: string
  state: CheckState
  // What was found, or why nothing could be. Carries no credential.
  detail: string
  // Absent where no step ran, which zero would misreport (R-23).
  took_ms?: number
}

/** `age_seconds` is this report's own: the daemon keeps a machine's last check,
 *  so it can be far older than the list around it (Y-579). */
export type Readiness = { machine: string; checks: Check[]; age_seconds: number }

/** `POST /api/machines/{name}/readiness` re-asks the machine now and answers
 *  `Looked<Readiness>` — the same envelope the `GET` serves, at `age_seconds: 0`.
 *  A machine that does not answer is a report of `unknown` checks, not an error
 *  (R-23), and it costs a full ssh round trip. Debounce it: nothing in the
 *  daemon stops a client polling a POST ([ADR-0019](../../docs/adr/0019-a-probe-that-asks-a-machine-is-a-post.md)). */

/** `POST /api/workspaces/{name}/tokens`. Read on request only — it opens the
 *  agent's transcript over ssh, which is why money is on a tab somebody opens
 *  rather than on a row the fleet page refreshes. Counts and dollars only: the
 *  far machine sums them and no conversation crosses the wire (Y-181). */
export type Spend = {
  // The transcript that was read, on the machine that wrote it.
  path: string
  total: Counts
  models: ModelSpend[]
  // Responses billed at fast mode's premium. Above zero, every `cost` is null.
  fast: number
  // null is "no figure to give" — fast mode, or nothing spent yet. Never zero.
  cost: number | null
  // The day the prices were true, beside the figure they priced.
  as_of: string
}

/** No total across the four: they are not the same unit of anything. */
export type Counts = {
  // API responses, which is not the number of transcript records (I-61).
  responses: number
  input: number
  output: number
  cache_write: number
  cache_read: number
}

/** `POST /api/workspaces/{name}/logs` (Y-307) — one window of the agent's
 *  transcript, read over ssh on request. A `POST` for the spend route's reason
 *  ([ADR-0019](../../docs/adr/0019-a-probe-that-asks-a-machine-is-a-post.md)):
 *  a person asked, and nothing polls it. The body is `{ lines, before }` and
 *  both are optional; no body at all is the first fifty records.
 *
 *  **409 is not a failure.** A workspace whose agent has written no turn
 *  answers 409 with the daemon's own sentence, which is what
 *  [D5](../../docs/archive/design/05-workspace-page.md) §4.5 draws. */
export type Transcript = {
  // The file that was read, on the machine that wrote it.
  path: string
  /** Every record the far side selected, before the window cut it down.
   *  **Records, not turns** — the unit `lines` and `before` are in, and nine of
   *  fifty measured as tool results the projection drops (D5 §4.4). */
  total: number
  turns: Turn[]
}

export type Turn = {
  who: 'you' | 'claude'
  // null on the few records carrying no stamp. Draw no time, not "unknown".
  at: string | null
  // The agent's own text. Rendered as text, never as Markdown (D5 §4.1).
  text: string
  tools: ToolCall[]
}

/** One line: the tool as a verb, and the one string it acted on. The tool
 *  *results* never cross the wire — they are the bulk of the file (I-46). */
export type ToolCall = {
  name: string
  // null for a tool whose input names none of the eight keys — the name alone.
  target: string | null
}

export type ModelSpend = Counts & {
  model: string
  // null is a model the price table does not carry — unpriced, never free.
  cost: number | null
}

/** `POST /api/machines/{machine}/probe` (Y-184, [ADR-0019](../../docs/adr/0019-a-probe-that-asks-a-machine-is-a-post.md)).
 *  Asks whether one directory is there and what origin it holds, in one round
 *  trip. Shipped with the route and unused until D4 called it. */
export type Probed = {
  machine: string
  path: string
  /** `test -d`, which is the question `up` asks — a path that is a *file*
   *  answers `false`. */
  exists: boolean
  origin: string | null
}

/** [D4](../../docs/archive/design/04-workspace-creation.md) §3: one level of a machine's
 *  filesystem, with the repositories marked. **One level and no recursion** —
 *  a whole-home sweep measured 8.5 s on this fleet's Mac against 0.026 s on its
 *  Linux box, and D4 §2 is that measurement. Since Y-414 it holds files,
 *  dotfiles and closed directories too, each marked; the picker decides what
 *  to show. */
export type Entry = {
  /** Absolute, as the far side wrote it. */
  path: string
  /** The last segment, which is what a picker draws. */
  name: string
  /** A symlink to a directory is a `dir`. A `file` is never a choice. */
  kind: 'dir' | 'file'
  /** Whether the login account can list and enter it. Always `true` for a file. */
  access: boolean
  repo: boolean
  /** `origin`'s URL where this is a repository that has one. `null` covers both
   *  *not a repository* and *a repository with no origin*, exactly as
   *  [`probe`](../../crates/yantra-core/src/probe.rs) does. */
  origin: string | null
}

export type Listing = {
  machine: string
  path: string
  /** `false` when the login account cannot read `path`, so `entries` is empty
   *  for that reason and not because the folder is. */
  access: boolean
  entries: Entry[]
  /** The machine stopped at its cap and there were more entries. */
  truncated: boolean
}

/** `GET /api/attention` — what GitHub is waiting on, read through the `gh` CLI
 *  where the daemon runs (Y-173). `refresh.rs` polls it every 300 s rather than
 *  on the fleet's 30 s sweep, so this envelope's age is a different clock and
 *  the band that draws it stamps itself
 *  ([D6](../../docs/archive/design/06-sessions-attention-spend.md) §2). */
export type Attention = {
  reviews: Item[]
  issues: Item[]
  /** A count and never a list: the titles are the part that would land in a
   *  journal. That is a privacy property, not a layout choice. */
  notifications: number
}

/** Which list an item is in *is* its kind, so it carries no field for one. */
export type Item = {
  // `owner/name`, the only spelling that is unique across GitHub.
  repo: string
  number: number
  title: string
  // GitHub's own web URL, carried rather than rebuilt from the parts — that is
  // how a client gets `/issues` against `/pull` wrong.
  url: string
  // RFC 3339 as GitHub sent it. Aged against now, not against the look.
  updated_at: string
}

// ---- Y-343 / Y-344: daemon facts, events, clone (yantrad routes) ----

/** `GET /api/about` — `yantra about` plus what only a running daemon knows.
 *  No envelope: nothing here is a look. `tailnet` is null until the machines
 *  look has run, or when no node holds a bound address — never a guess. */
export type About = {
  version: string
  target: string
  // `YYYY-MM-DD`, UTC, the date the build script last ran.
  built: string
  uptime_seconds: number
  // `listen_on`'s set exactly, as `host:port`.
  listening_on: string[]
  tailnet: string | null
  // Y-652: `https://<node>:8443`, the `tailscale serve` origin where the mic
  // works. Null when `tailnet` is. It does not prove serve runs.
  https: string | null
  // Whether this process started with a relay. A relay saved since is the
  // next start's (ADR-0021). Never the URL or the token.
  relay: boolean
  // Y-367: the newest release, read hourly. `failed` is never *current*.
  published: Looked<Published>
  // Y-662: which release the update unit installs. Null is a channel file
  // that names no channel.
  channel: Channel | null
  // Y-612: how far `yantra-update.service` has got. Null when nothing runs
  // and the last run did not fail.
  update: UpdateProgress | null
}

/** Y-612: what the update unit wrote to `/run/yantra-update`. `total` is null
 *  when the release host sent no length. `said` is the unit's last stderr. */
export type UpdateProgress =
  | { step: 'resolving' }
  | { step: 'downloading'; version: string; received: number; total: number | null }
  | { step: 'verifying' }
  | { step: 'installing' }
  | { step: 'failed'; said: string }

/** ADR-0027 §2: the published version, and whether it is newer than this
 *  build. The daemon decides `newer`, so the page and the CLI agree. */
/** Y-662: a stable release is a `v*` tag; a nightly is the latest merge to main. */
export type Channel = 'stable' | 'nightly'

export type Published = {
  version: string
  newer: boolean
}

/** `GET /api/ssh-identity` — the public half of the daemon's key and the
 *  fingerprint `ssh-keygen -l` prints. **404 before `yantra ssh-identity` has
 *  run on the daemon's machine**: a GET reads and never generates. The private
 *  key is never in it. */
export type SshIdentity = {
  path: string
  // `ed25519`, off the key's own type word.
  kind: string
  public_key: string
  // `SHA256:…`
  fingerprint: string
  // The `authorized_keys` line for an owner terminal, with `from=` set to the
  // hub's addresses (ADR-0046 §2).
  owner_line: string
}

/** `GET /api/here` (Y-589) — the tailnet machine this request came from; `null`
 *  for an address the last tailnet look does not hold. 503 when there is no
 *  look to read. A help, never a step. */
export type Here = {
  machine: string | null
}

/** `POST /api/carry` (Y-652): the slot a page on :7717 left its keys in, for
 *  the page on :8443 to take with `POST /api/carry/{id}` until it expires. */
export type Carried = {
  id: string
}

/** `GET /api/notifications` — `Looked<Event[]>`, newest first, at most fifty,
 *  in memory ([ADR-0025](../../docs/adr/0025-the-daemon-remembers-what-it-pushed.md)).
 *  A restart empties it, and the page says so rather than hides it (I-59).
 *  Read and unread are the browser's: one `localStorage` key holding the
 *  newest `at` the owner has seen. GitHub items are not events — they stay in
 *  `/api/attention` and the browser merges the two lists. */
export type Event = {
  // Unix seconds, when the daemon saw it.
  at: number
  // A verdict as `AgentState` spells it, or one of the daemon's own. The two
  // install kinds end `POST /api/machines/{machine}/install` (ADR-0028, Y-386):
  // `installed` when every basic is there, else `install_stopped`, whose
  // `said` names the command left for a person.
  kind:
    | 'awaiting_trust'
    | 'finished'
    | 'crashed'
    | 'killed'
    | 'unclear'
    | 'no_session'
    | 'running'
    | 'stopped'
    | 'no_agent'
    | 'unreachable'
    | 'relay-test'
    | 'installed'
    | 'install_stopped'
    | 'joined'
    // The appliance's PR watch (Y-494). `said` names the workspace and the PR
    // number, and `machine` is null: the event came from GitHub.
    | 'check_failed'
    | 'checks_passed'
    | 'reviewed'
  workspace: string | null
  machine: string | null
  // The sentence the relay was, or would have been, sent.
  said: string
  // The exact commands an install left for a person, in order, each to be
  // run verbatim on `machine` (Y-394). Empty for every other kind.
  commands: string[]
  // The account that joined, what `ssh -G` resolves for it, and whether a
  // config that already named the machine was left alone. Present only for
  // `kind: 'joined'` (Y-399) — a page must read these rather than infer them
  // from `said`, which a reworded sentence would silently change.
  user?: string
  kept?: boolean
  logs_in_as?: string
}

/** `POST /api/machines/{machine}/clone` with `{ url, path }` — `yantra clone`
 *  on the wire (Y-344). **202, and nothing awaits the clone**: `git clone`
 *  runs inside the tmux session named here, progress is
 *  `GET /api/machines/{machine}/sessions/{session}/terminal`
 *  ([ADR-0022](../../docs/adr/0022-a-socket-may-address-a-session-rather-than-a-workspace.md)),
 *  and completion is `POST …/probe` on `path`. Asking twice attaches to the
 *  session already running (I-30). A URL that is not `https://`, `ssh://` or
 *  `user@host:path`, or carries a credential, is a 400; so is a `path` that
 *  is relative, climbs, or holds a shell character. The machine's own git
 *  credential fetches; no token goes with it (ADR-0023 §4).
 *
 *  `POST /api/machines/{machine}/dirs` takes `{ path?, make? }` since the same
 *  row: `make` is one directory name to create under `path` first, and the
 *  answer is the same `Listing`. A name that is not one segment is a 400. */
export type Cloning = {
  machine: string
  session: string
}

// ---- end Y-343 / Y-344 ----

/** A thread's PR, read from its upstream on each `POST
 *  /api/workspaces/{name}/threads` (Y-488). `unknown` is no grant, an
 *  upstream off github.com, or a GitHub that failed; `said` says which. */
export type ThreadPr =
  | { state: 'none' }
  | { state: 'open' | 'closed' | 'merged'; number: number; url: string }
  | { state: 'unknown'; said: string }

/** `GET /api/pulls` — `Looked<Pull[]>`: the PRs the appliance's watch holds
 *  (Y-494, Y-512), as its last look left them. In memory, so the age is 0 and
 *  a restart empties it until the next look. */
export type Pull = {
  workspace: string
  url: string
  number: number
  /** null until the watch's first look lands. */
  head_sha: string | null
  /** Failed as soon as one check fails; passed only when every check has. */
  summary: 'pending' | 'failed' | 'passed'
  /** The head sha's check runs, the first hundred. */
  checks: PullCheck[]
  reviews: PullReview[]
  /** The line comments, oldest first. */
  comments: PullComment[]
}

export type PullCheck = {
  name: string
  /** `queued`, `in_progress` or `completed`, and a few rarer states. */
  status: string
  /** Set once `status` is `completed`: `success`, `failure`, `timed_out`, … */
  conclusion: string | null
  /** null when the check wrote neither. The summary is cut at 4 KiB. */
  output: { title: string; summary: string } | null
}

export type PullReview = {
  id: number
  /** Empty for a deleted account. */
  author: string
  state: 'APPROVED' | 'CHANGES_REQUESTED' | 'COMMENTED' | 'DISMISSED' | 'PENDING'
  body: string
}

export type PullComment = {
  id: number
  author: string
  path: string
  /** null when the line is no longer in the diff. */
  line: number | null
  body: string
}

/** What a thread is doing: the daemon holds a turn for `working`. `since` is
 *  unix milliseconds, null when the start is unknown. */
export type ThreadState = {
  id: string
  state: 'working' | 'idle'
  since: number | null
}

/** One hit of `GET /api/threads?q=` (Y-689): the daemon's store, so a thread of an offline
 *  machine is found. `status` is the store's word; `seen` is unix milliseconds. */
export type ThreadFound = {
  workspace: string
  machine: string
  id: string
  title: string | null
  status: 'running' | 'waiting' | 'idle' | 'ended' | 'gone'
  seen: number | null
}

/** One entry of `POST /api/workspaces/{name}/threads`. `issue` is
 *  `owner/repo#n` for a thread opened from an issue. `title` is the first line
 *  of the first prompt, or `#n` and the issue's title; `from` is the repository
 *  branch the thread left. `state` and `since` are read when the list was. */
export type Thread = {
  id: string
  branch: string
  worktree: string
  issue: string | null
  title: string | null
  from: string | null
  state: ThreadState['state']
  since: number | null
  pr: ThreadPr
  /** ADR-0045: `here` is the machine's answer; `offline` is the daemon's store, for a machine
   *  that did not answer; `gone` is a worktree the machine no longer has. */
  presence: 'here' | 'offline' | 'gone'
  /** Unix milliseconds the machine last answered; null when it never has. */
  seen: number | null
  /** The hub account whose delegation opened the thread (ADR-0049 decision 11);
   *  null for a thread the owner opened. */
  openedBy: string | null
}

/** One entry of `GET /api/machines/{m}/threads` (ADR-0046 decision 1.7): `workspace` is null for a home thread. */
export type MachineThread = Thread & { workspace: string | null }

/** `POST /api/machines/{m}/threads/new` with `{ prompt }`: a home thread whose first turn is running. */
export type HomeOpened = {
  thread: string
  machine: string
}

/** `POST /api/workspaces/{name}/threads/new` with `{ issue }`. `draft` is the
 *  composer's first text. */
export type ThreadOpened = {
  thread: string
  branch: string
  worktree: string
  issue: string
  draft: string
}

/** `POST /api/workspaces/{name}/mentions` with `{ harness, thread? }` (Y-562):
 *  what the composer offers after `@` and `$`. `files` is cut at 5000. */
export type Mentions = {
  files: string[]
  truncated: boolean
  skills: MentionSkill[]
}

export type MentionSkill = {
  name: string
  description: string
  scope: 'user' | 'project'
  /** What the composer inserts: `$<name>`. */
  mention: string
}

/** `POST /api/workspaces/{name}/commands` with `{ harness, thread? }` (Y-563):
 *  Claude's slash commands, for the composer's `/` menu. An ACP harness is
 *  answered with none, because its list comes on the chat socket. */
export type Commands = { commands: SlashCommand[] }

/** `POST /api/workspaces/{name}/threads/{thread}/message`: the commit message
 *  `claude -p` wrote on the machine (Y-492). */
export type ThreadMessage = {
  message: string
}

/** `POST /api/workspaces/{name}/threads/{thread}/commit` with `{ message? }`.
 *  No message drafts one first. */
export type ThreadCommitted = {
  commit: string
  subject: string
}

/** `POST /api/workspaces/{name}/threads/{thread}/push`. `remote` is the
 *  remote's name, never its URL. */
export type ThreadPushed = {
  remote: string
  branch: string
}

/** `POST /api/workspaces/{name}/threads/{thread}/pr` with `{ title?, body? }`.
 *  Absent fields take the tip commit's. `created` is false when the PR was
 *  already open. */
export type ThreadPrOpened = {
  number: number
  url: string
  created: boolean
  /** `owner/repo`, the repository the thread is bound to (Y-782). */
  repo: string
}

/** `POST /api/workspaces/{name}/threads/{thread}/pending` (Y-781): the thread's open PR as the
 *  merge dialog shows it. The merge sends `head_sha` back. */
export type ThreadPrPending = {
  number: number
  url: string
  head_sha: string
  commits: number
  /** `owner/repo`, which the merge dialog names (Y-782). */
  repo: string
}

/** `POST /api/workspaces/{name}/threads/{thread}/merge` with `{ number, head_sha }` (Y-496): a
 *  squash. A `head_sha` that is absent or no longer the PR's head is a 409 (Y-781).
 *  `branchDeleted` is false when the remote branch stayed. */
export type ThreadPrMerged = {
  number: number
  url: string
  branchDeleted: boolean
}

/** `POST /api/workspaces/{name}/threads/{thread}/terminal` (Y-498): the
 *  thread's tmux session in its worktree, opened or attached. Its socket is
 *  `GET /api/machines/{machine}/sessions/{session}/terminal`. */
export type ThreadTerminal = {
  machine: string
  session: string
}
// ---------------------------------------------------------------------------
// Y-342: the GitHub grant (ADR-0023). Appended as one block so a merge with
// edits above it is trivial.

/** `GET /api/github` — what the daemon holds, read from memory (ADR-0023 §3).
 *  Never the token: `login` and `avatar_url` are what is shown of the
 *  account, and both are `null` until the grant's first `GET /user` has
 *  answered.
 *  `scopes` is empty for a grant read from the environment. `pending` is a
 *  device flow waiting for its code to be typed at github.com. `expiring` says
 *  the last flow ended because GitHub issued a token that expires (Y-695).
 *
 *  `client_id` is the OAuth App a sign-in would use — `null` is none
 *  configured — and `client_id_custom` says it came from a self-hoster's own
 *  (Y-393) rather than the one this build carries. Neither is what the
 *  running daemon holds live if `client-id` was just written: that reaches
 *  it only once yantrad restarts. */
export type Connection = {
  connected: boolean
  login: string | null
  /** GitHub's public profile image URL; `null` draws the icon. */
  avatar_url: string | null
  scopes: string[]
  pending: boolean
  expiring: boolean
  client_id: string | null
  client_id_custom: boolean
}

/** `POST /api/github/login` — step 1 of the device flow: the code to type and
 *  where to type it. The daemon polls; `GET /api/github` says when it is done.
 *  A second `POST` while one is `pending` is a 409. */
export type Device = {
  user_code: string
  verification_uri: string
  // Seconds. GitHub's are 900 and 5.
  expires_in: number
  interval: number
}

/** One entry of `GET /api/repos`, swept every 300 s like `/api/attention` and
 *  filtered **in the browser** — a typed box polls, and a read handler never
 *  awaits the network. No grant is `looked: 'failed'` naming the login. */
export type Repo = {
  // `owner/name`.
  full_name: string
  private: boolean
  // null is a repository GitHub has not classified.
  language: string | null
  // RFC 3339; null is a repository never pushed to.
  pushed_at: string | null
  clone_url: string
  default_branch: string
}

// Y-387: the join command (ADR-0029). Appended as one block so a merge with
// edits above it is trivial.

/** `POST /api/join` with `{ user }` — what the join command reads back. The
 *  machine is the caller, named from its tailnet address and never from the
 *  body. `kept` is an ssh config that already named the machine and was left
 *  as it was. `logs_in_as` is the account ssh resolves for it, which the page
 *  must say when it is not `user` (owner, 2026-09-12); `null` is a config ssh
 *  could not read. */
export type Joined = {
  machine: string
  user: string
  kept: boolean
  logs_in_as: string | null
}

// Y-356, Y-424: the chat socket's shapes, whose home is `api/thread.ts`.
// Re-exported so `contract.gen.ts` checks them with every other shape.
export type {
  ChangedFile,
  ChatAttached,
  ChatBranchDiff,
  ChatFailure,
  ChatFrame,
  ChatNotAttached,
  ChatPong,
  ChatQuery,
  ChatQueue,
  SlashCommand,
  ThreadEvent,
} from './api/thread'

// Y-517: `POST /api/placement`, which machine a new session should open on.

/** Each term is its weight times its signal; the score is their sum (I-10). */
export type PlacementTerms = { ram: number; cpu: number; power: number; repo: number; affinity: number }

/** Best first. `reason` is a short phrase from the terms that fired; `path` is
 *  where the machine holds the repository or folder, when it does. */
export type Placed = { machine: string; score: number; terms: PlacementTerms; reason: string; path?: string }

/** A machine with no fresh beat. `age_seconds` is absent when none ever arrived. */
export type Unplaced = {
  machine: string
  why: 'never_heard' | 'not_reporting' | 'asleep_or_off'
  age_seconds?: number
}

export type Placement = { ranked: Placed[]; rejected: Unplaced[] }

/** Neither field ranks on the heartbeat alone. `folders` is the clone folder
 *  this browser remembers per machine, and it wins over the one the daemon finds. */
export type PlacementAsk = { repo?: string; path?: string; folders?: Record<string, string> }

// Y-536: rooms (ADR-0038). Their messages live in yantrad's memory. A room
// with a workspace has a definition on disk, so a restart keeps it with one
// system message (ADR-0039, Y-550); a room an agent made is lost.

/** `GET /api/rooms`. `spent` counts agent messages since the owner last
 *  acted; at `budget` the room pauses. `last_at` is Unix seconds. */
export type RoomSummary = {
  name: string
  spent: number
  budget: number
  paused: boolean
  members: number
  messages: number
  last_at: number | null
  /** The home workspace; `null` for a room an agent made. */
  workspace: string | null
  brief: string | null
  /** `null` is the workspace's current branch. */
  base: string | null
}

/** `from` is the label the daemon wrote from identity: a machine, a machine
 *  and a Chat thread, or `owner on <machine>`. `text` is untrusted. */
export type RoomMessage = {
  seq: number
  /** `system` is yantrad's own note, such as the one a restart leaves. */
  kind: 'text' | 'system'
  at: number
  from: string
  text: string
  budget: number
}

/** A member's presence (Y-551). A thread's comes from its stream; any other
 *  member's from its own calls. `doing` is set only while it is working,
 *  and is the agent's own text, so it is untrusted. */
export type RoomPresence = {
  label: string
  thread: boolean
  state: 'listening' | 'working' | 'idle' | 'away'
  doing?: string
}

/** `GET /api/rooms/{room}`: the summary, the messages the room keeps, and
 *  each member's presence. */
export type Room = RoomSummary & { log: RoomMessage[]; presence: RoomPresence[] }

/** `GET /api/rooms/{room}/events?after=<seq>&wait=<s>`: a long-poll. `last`
 *  is the room's newest seq, the next poll's `after`. */
export type RoomEvents = { messages: RoomMessage[]; presence: RoomPresence[]; last: number }

/** `POST /api/rooms/{room}/messages` with `{ text }`. */
export type RoomPosted = { seq: number; delivered: number }

/** `DELETE /api/rooms/{room}`. `false` is a room already gone. */
export type RoomRemoved = { removed: boolean }

/** `GET /api/push/key` (ADR-0047): the key a browser subscribes to Web Push
 *  with, as URL-safe base64. */
export type PushKey = { key: string }

/** The body of `POST /api/workspaces/{name}/threads/{thread}/invite`
 *  ([ADR-0048](../../docs/adr/0048-a-guest-joins-a-live-session-by-link.md)
 *  decision 2): how long the visit may last. Other hours are a 400. */
export type GuestInvite = { hours: 1 | 4 | 8 }

/** That route's answer, a 201. `url` is the link the owner sends, and it holds
 *  the single-use code. `id` is what `DELETE /api/guests/{id}` ends. */
export type GuestInvited = { id: string; url: string }

/** One entry of `GET /api/workspaces/{name}/threads/{thread}/guests`: a visit,
 *  or a link that nobody has opened. `since` and `left` are whole seconds: since
 *  the join or since the link was made, and until the cap or until the link no
 *  longer opens. A guest has no name until Y-843. */
export type Guest = { id: string; opened: boolean; since: number; left: number }

/** The body of `POST /api/guest/join`: the code from `/join/<code>`. The
 *  answer is a 204 with the guest cookie. A `GET` never opens a link. */
export type GuestJoin = { code: string }

/** `GET /api/guest/visit` (decision 4): all a guest reads of the thread
 *  besides its timeline. No title is a thread that has none yet. */
export type GuestVisit = { title: string | null }

/** One workspace a delegation names, with the machine and the GitHub
 *  repository it had at approval
 *  ([ADR-0049](../../docs/adr/0049-the-owner-delegates-chat-threads-to-a-hub-account.md)
 *  decision 6). */
export type DelegationWorkspace = { name: string; machine: string; repo: string }

/** The mode a delegated turn runs in, by the wire name of the Chat's mode. */
export type DelegationMode = 'supervised' | 'auto-accept-edits' | 'auto' | 'full-access'

/** What the Delegations sheet sends to `POST /api/delegations/approve/start`,
 *  and again at the finish, so the passkey tap approves what the sheet showed
 *  (decision 3). Other days are a 400. */
export type DelegationTerms = {
  account: string
  workspaces: string[]
  days: 1 | 7 | 30
  mode: DelegationMode
}

/** One accepted prompt or stop of a delegate (decision 12). It holds the
 *  prompt's length and SHA-256 and never its text. `at` is Unix seconds. */
export type DelegationUse = {
  at: number
  action: 'start' | 'steer' | 'stop'
  workspace: string
  thread: string
  promptBytes: number
  promptSha256: string
}

/** One refused call of a delegate. `action` is the action, or the method and
 *  path of a route outside the delegation. */
export type DelegationRefusal = { at: number; action: string; status: number; said: string }

/** One delegation, as `GET /api/delegations` lists it. Times are Unix
 *  seconds. `uses` and `refused` are from the daemon's memory, newest first. */
export type Delegation = {
  account: string
  passkey: string
  made: number
  ends: number
  mode: DelegationMode
  workspaces: DelegationWorkspace[]
  uses: DelegationUse[]
  refused: DelegationRefusal[]
}

/** `GET /api/delegations`. `hub` is this hub's machine name, null until the
 *  daemon has read the tailnet. */
export type Delegations = { hub: string | null; delegations: Delegation[] }
