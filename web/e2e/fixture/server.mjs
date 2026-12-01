// Enough of yantrad for the browser to run against: every `/api` route the
// dashboard calls, answered from contract.gen.ts's fixtures under a scenario
// overlay, both terminal sockets, the chat socket and the guest's routes and socket. Nothing
// here is the daemon's logic — writes mutate an in-memory copy so the next read agrees with them.
//
//   node e2e/fixture/server.mjs            FIXTURE_PORT=7790 FIXTURE_SCENARIO=busy
//
// A request picks its scenario with the `x-fixture-scenario` header or the
// `fixture-scenario` cookie, `name` or `name#key` — the key gives one test its
// own copy of the state, so a create in one worker is not a row in another.
// `?slow=ms` on a read, or a `fixture-slow` cookie, holds the answer for the
// pending state.
//
// A refusal is answered the way the daemon answers it: `write.rs` sends a
// bare `text/plain` sentence for every 4xx and 5xx a verb produces, and only
// `api.rs`'s own 404s are JSON `{error}`. A handler answers a string for the
// first and an object for the second, and the strings are the daemon's own.
//
// ADR-0044: every request is signed in unless the scenario says `signedOut`.
// Then every `/api` route but the open ones answers 401, as `write.rs` does
// with no cookie, until a sign-in or enrolment finishes. The fixture checks
// no passkey: it answers each ceremony with options a virtual authenticator
// accepts and takes whatever credential comes back.
//
// Four scenario fields are about the wire rather than the fleet. `down`
// answers every call, read or write, the way Vite's proxy answers with no
// daemon behind it: a 502, `text/plain`, and an empty body. `refuse`
// answers every write and every terminal upgrade with that status and text,
// as the daemon's write authoriser does (write.rs, `Refused`). `flaky` fails
// each read once with a 502 and then answers it, and refuses each terminal
// target once with a text frame before accepting it. `broken` is an overlay
// of bodies that do not match the contract, keyed by path.
import { randomBytes } from 'node:crypto'
import { readFileSync } from 'node:fs'
import { createServer } from 'node:http'
import { WebSocketServer } from 'ws'
import * as contract from '../../src/contract.gen.ts'

const PORT = Number(process.env.FIXTURE_PORT ?? 7790)
const DEFAULT = process.env.FIXTURE_SCENARIO ?? 'busy'
const TERM = 'xterm-256color'

// What Claude prints when it wants a decision — the box SessionTerminal.dc.html
// draws, sent as terminal bytes the moment a socket is sized.
const wrap = (text, width) => {
  const indent = text.length - text.trimStart().length
  const lines = []
  let line = ''
  for (const word of text.trimStart().split(' ')) {
    if (line && line.length + 1 + word.length > width - indent) {
      lines.push(line)
      line = word
    } else line = line ? `${line} ${word}` : word
  }
  return [...lines, line].map((each) => ' '.repeat(indent) + each)
}

// tmux and Claude redraw at the client's width, so the box is drawn at the
// size the socket opened with rather than always at 80 columns.
const trustPrompt = (cols) => {
  const width = Math.min(80, cols)
  const inner = width - 4
  const row = (text) => `│ ${text.padEnd(inner)} │`
  const body = [
    'Bash command',
    '',
    '  cargo test -p yantra-core',
    "  Run the core crate's tests, including the container fixture",
    '',
    'Do you want to proceed?',
    '> 1. Yes',
    "  2. Yes, and don't ask again for cargo test commands in ~/Github/yantra",
    '  3. No, and tell Claude what to do differently (esc)',
  ].flatMap((text) => wrap(text, inner))
  return [
    '● Bash(cargo test -p yantra-core)',
    '  ⎿  Waiting…',
    '',
    `╭${'─'.repeat(width - 2)}╮`,
    ...body.map(row),
    `╰${'─'.repeat(width - 2)}╯`,
    '',
    '> ',
  ].join('\r\n')
}

// `git clone --progress` down a pane: one line rewritten with \r, which is
// what the starting screen draws as its detail (Y-349).
const CLONE_PROGRESS = [
  "Cloning into 'homelab-k8s'...\r\n",
  'remote: Enumerating objects: 1204, done.\r',
  'Receiving objects:  62% (747/1204)\r',
].join('')

// Y-498: a thread's shell, in the thread's worktree.
const SHELL = '\x1b[32mbiswa@cachyos-g14\x1b[0m:\x1b[34m~/.yantra/worktrees/chat/yantra-web/1a2b3c4d\x1b[0m$ '

const scenarios = new URL('./scenarios/', import.meta.url)

// Y-583: no avatar by default, so no baseline fetches from the network.
const SIGNED_IN = { ...contract.github, avatar_url: null }

/** The raw fixtures, which is also what the `contract` scenario serves. */
function defaults() {
  return {
    machines: contract.machines,
    workspaces: contract.workspaces,
    sessions: contract.sessions,
    readiness: contract.readiness,
    attention: contract.attention,
    github: { looked: 'never' },
    // Y-349: the swept repository list New session filters in the browser.
    repos: contract.repos,
    notifications: contract.notifications,
    // Y-495: the PR watch's memory. Its one PR is no thread's, so no Chat draws Checks; `checks` names one.
    pulls: contract.pulls,
    about: contract.about,
    // Y-589: the device in use; null names none, so no note shifts a baseline.
    here: { machine: null },
    // Y-350: what /api/github holds, and the daemon's key. `null` is a key
    // `yantra ssh-identity` has not made, a 404.
    connection: SIGNED_IN,
    sshIdentity: contract.sshIdentity,
    // Y-536: the rooms yantrad holds in memory, by name. The `rooms` scenario fills it.
    rooms: {},
    // Y-845: each guest link and visit, with the workspace and the thread it is to. The `guests` scenario fills it.
    guests: [],
    // ADR-0044: GET /api/passkey. This browser is the first session.
    signedOut: false,
    devices: {
      relying_party: 'cachyos-g14.tail3a1b.ts.net',
      passkeys: [{ name: 'iPhone', made: 1788609600 }],
      sessions: [
        { id: 'a1b2c3d4e5f60718', passkey: 'iPhone', device: 'iPhone', made: 1788609600, ends: 1791201600, this_device: true, read_only: false },
        { id: '0f1e2d3c4b5a6978', passkey: 'iPhone', device: 'Mac', made: 1788609600, ends: 1791201600, this_device: false, read_only: false },
      ],
    },
    status: Object.fromEntries(
      contract.agents.map((one) => [one.data.workspace, one]),
    ),
    // Y-517: what POST /api/placement answers, keyed on the repo or path asked
    // about; '' is the ask with neither, and anything unlisted answers it too.
    placement: {
      '': {
        ranked: [
          {
            machine: 'cachyos-g14',
            score: 42.8,
            terms: { ram: 20, cpu: 12.8, power: 10, repo: 0, affinity: 0 },
            reason: 'it is idle and it has RAM to spare',
          },
        ],
        rejected: [],
      },
      '2002Bishwajeet/scratch': {
        ranked: [
          {
            machine: 'hetzner-1',
            score: 65.4,
            terms: { ram: 15.6, cpu: 5.4, power: 10, repo: 30, affinity: 0 },
            reason: 'the repo is there and it is on AC power',
            path: '/home/biswa/Github/scratch',
          },
          {
            machine: 'cachyos-g14',
            score: 42.8,
            terms: { ram: 20, cpu: 12.8, power: 10, repo: 0, affinity: 0 },
            reason: 'it is idle and it has RAM to spare',
          },
        ],
        rejected: [],
      },
    },
  }
}

function load(name) {
  if (name === 'contract') return defaults()
  const file = JSON.parse(readFileSync(new URL(`${name}.json`, scenarios), 'utf8'))
  const { extends: base, ...overlay } = file
  return { ...(base ? load(base) : defaults()), ...overlay }
}

const states = new Map()

/** One mutable copy per `scenario#key`, made on first use. */
function stateFor(selector) {
  if (!states.has(selector)) {
    const [name] = selector.split('#')
    states.set(selector, structuredClone(load(name)))
  }
  return states.get(selector)
}

function cookies(request) {
  const out = {}
  for (const part of (request.headers.cookie ?? '').split(';')) {
    const [key, ...rest] = part.trim().split('=')
    if (key) out[key] = decodeURIComponent(rest.join('='))
  }
  return out
}

function select(request) {
  const jar = cookies(request)
  const url = new URL(request.url, 'http://fixture')
  return {
    state: stateFor(
      request.headers['x-fixture-scenario'] ?? jar['fixture-scenario'] ?? DEFAULT,
    ),
    slow: capped(Number(url.searchParams.get('slow') ?? jar['fixture-slow'] ?? 0)),
    url,
  }
}

// A spec sets the delay, but a timer never takes a caller's number whole.
const SLOWEST = 10_000
const capped = (ms) => (!(ms > 0) ? 0 : ms > SLOWEST ? SLOWEST : ms)
const sleep = (ms) => new Promise((done) => setTimeout(done, ms))

async function body(request) {
  const chunks = []
  for await (const chunk of request) chunks.push(chunk)
  const text = Buffer.concat(chunks).toString()
  return text ? JSON.parse(text) : {}
}

const ok = (data, age = 0) => ({ looked: 'ok', age_seconds: age, data })

// workspace::Error, as `chain()` prints it: the file the daemon looked for.
const file = (name) => `/home/biswa/.config/yantra/workspaces/${name}.toml`
const notFound = (name) => `no workspace named \`${name}\` (looked for ${file(name)})`

function openSession(state, name) {
  const was = state.status[name]?.data
  return was?.reached === 'yes' && was.session !== null
}

const failedLike = (envelope) => (envelope.looked === 'failed' ? envelope : null)

function findWorkspace(state, name) {
  const list = state.workspaces
  if (list.looked !== 'ok') return null
  return list.data.find((one) => one.name === name) ?? null
}

function findMachine(state, name) {
  return state.machines.looked === 'ok' ? (state.machines.data.find((one) => one.name === name) ?? null) : null
}

function sessionsOf(state, machine) {
  if (state.sessions.looked !== 'ok') return null
  return state.sessions.data.find((one) => one.machine === machine) ?? null
}

function setStatus(state, workspace, status, session) {
  state.status[workspace.name] = ok({
    workspace: workspace.name,
    machine: workspace.machine,
    reached: 'yes',
    status,
    session,
  })
}

const HOME = '/home/biswa'

const dir = (path, name, origin, kind = 'dir', access = true) => ({
  path: `${path === '/' ? '' : path}/${name}`,
  name,
  kind,
  access,
  repo: origin !== null,
  origin,
})

/** One level of the machine, as `dirs` answers it: `/`, `/home`, `$HOME`, the
 *  clone home under it holding the repository the fleet already has, and
 *  whatever `make` has added this run. The clone home also holds a dotfile, a
 *  file and a closed folder, which the picker marks (Y-414). Directories come
 *  before files, as the daemon sorts them. */
function entriesOf(state, path) {
  const made = (state.made?.[path] ?? []).map((name) => dir(path, name, null))
  if (path === '/') return [dir(path, 'home', null), dir(path, 'srv', null), dir(path, 'root', null, 'dir', false)]
  if (path === '/home') return [dir(path, 'biswa', null)]
  // Long enough that the picker has to scroll inside its own box (Y-643).
  if (path === '/srv') return Array.from({ length: 60 }, (_, i) => dir(path, `site-${String(i).padStart(2, '0')}`, null))
  if (path === HOME) return [dir(path, 'Github', null), dir(path, 'notes', null), ...made]
  if (path === `${HOME}/Github`) {
    return [
      dir(path, 'yantra', 'git@github.com:2002Bishwajeet/yantra.git'),
      dir(path, 'landing', 'https://github.com/2002Bishwajeet/landing.git'),
      dir(path, 'notes', null),
      ...made,
      dir(path, 'archive', null, 'dir', false),
      dir(path, '.github', null),
      dir(path, 'README.md', null, 'file'),
    ]
  }
  return made
}

const BUDGET = 20
// The fixture's clock: scenario.ts pins the browser at 2026-09-06T12:00:00Z.
const FIXTURE_NOW = 1788696000

function roomSummary(name, room) {
  return {
    name,
    spent: room.spent,
    budget: BUDGET,
    paused: room.paused,
    members: room.members,
    messages: room.log.length,
    last_at: room.log.at(-1)?.at ?? null,
  }
}

// yantra_core::room::Error, as the daemon words it.
const noRoom = (name) => `no room ${name}: it was never made, or yantrad has restarted since`

/** Route table: method, path pattern, handler. A handler answers
 *  `[status, body]` — a string is `text/plain`, an object JSON — or `[status]`
 *  for an empty body. */
// Y-652: carry.rs, in memory, and a take leaves the slot. Not per scenario, because the
// two origins of one move share no scenario cookie.
const carried = new Map()
const strings = (sent) =>
  typeof sent === 'object' && sent !== null && !Array.isArray(sent) && Object.values(sent).every((v) => typeof v === 'string')

// ADR-0044 decision 6 and write.rs `unchecked`: what answers with no cookie.
const OPEN = new Set([
  '/api/about',
  '/api/passkey/register/start',
  '/api/passkey/register/finish',
  '/api/passkey/login/start',
  '/api/passkey/login/finish',
])
const SIGN_IN = 'sign in from the dashboard, or run this on the hub'
const CODE = 'ABCD2345'
// As long as a real token, so a capture shows how one wraps. It opens nothing.
const READ_TOKEN = 'Zm9yLXRoZS1maXh0dXJlLW9ubHktbm90LWEtdG9rZW4'
const b64 = (bytes) => Buffer.from(bytes).toString('base64url')

/** What webauthn-rs sends inside `publicKey`, bound to the page's own host. */
function creation(request, device) {
  return {
    rp: { id: hostOf(request), name: 'Yantra' },
    user: { id: b64('yantra-owner'), name: 'owner', displayName: device },
    challenge: b64(randomBytes(32)),
    pubKeyCredParams: [{ type: 'public-key', alg: -7 }],
    timeout: 60000,
    attestation: 'none',
    authenticatorSelection: { residentKey: 'required', requireResidentKey: true, userVerification: 'required' },
  }
}

function assertion(request) {
  return { challenge: b64(randomBytes(32)), rpId: hostOf(request), timeout: 60000, userVerification: 'required', allowCredentials: [] }
}

const hostOf = (request) => new URL(`http://${request.headers['x-forwarded-host'] ?? request.headers.host}`).hostname

function finished(state, device) {
  state.signedOut = false
  const session = { id: randomBytes(8).toString('hex'), passkey: device, device, made: FIXTURE_NOW, ends: FIXTURE_NOW + 2592000, this_device: true, read_only: false }
  state.devices.sessions = [...state.devices.sessions.map((one) => ({ ...one, this_device: false })), session]
  return [200, { session }]
}

const routes = [
  ['GET', /^\/api\/passkey$/, (s) => [200, s.devices]],
  ['POST', /^\/api\/passkey\/code$/, () => [200, { code: CODE, expires_in: 600 }]],
  [
    'POST',
    /^\/api\/join\/code$/,
    (s) => [
      200,
      { code: CODE, expires_in: 600, command: `curl -fsSL 'https://${s.devices.relying_party}:8443/join?code=${CODE}' | sh` },
    ],
  ],
  [
    'POST',
    /^\/api\/passkey\/register\/start$/,
    (s, __, sent, request) => {
      if (sent.code !== CODE) return [401, 'that code is wrong, used, or expired: run yantra passkey code on the hub for a new one']
      s.enrolling = sent.device
      return [200, { ceremony: 'enrol', options: { publicKey: creation(request, sent.device) } }]
    },
  ],
  ['POST', /^\/api\/passkey\/register\/finish$/, (s) => {
    s.devices.passkeys.push({ name: s.enrolling ?? 'device', made: FIXTURE_NOW })
    return finished(s, s.enrolling ?? 'device')
  }],
  ['POST', /^\/api\/passkey\/login\/start$/, (s, __, sent, request) => {
    s.signingIn = sent.device ?? 'device'
    return [200, { ceremony: 'sign-in', options: { publicKey: assertion(request) } }]
  }],
  ['POST', /^\/api\/passkey\/login\/finish$/, (s) => finished(s, s.signingIn ?? 'device')],
  [
    'DELETE',
    /^\/api\/passkey\/([^/]+)$/,
    (s, [name]) => {
      if (!s.devices.passkeys.some((one) => one.name === name)) return [404, `no passkey is named ${name}`]
      s.devices.passkeys = s.devices.passkeys.filter((one) => one.name !== name)
      s.devices.sessions = s.devices.sessions.filter((one) => one.passkey !== name)
      return [204]
    },
  ],
  [
    'DELETE',
    /^\/api\/sessions\/([^/]+)$/,
    (s, [id]) => {
      const one = s.devices.sessions.find((session) => session.id === id)
      if (!one) return [404, `no session has the id ${id}`]
      s.devices.sessions = s.devices.sessions.filter((session) => session.id !== id)
      if (one.this_device) s.signedOut = true
      return [204]
    },
  ],
  [
    'POST',
    /^\/api\/sessions\/read\/([^/]+)$/,
    (s, [device]) => {
      const mine = s.devices.sessions.find((one) => one.this_device)
      const session = {
        id: randomBytes(8).toString('hex'),
        passkey: mine?.passkey ?? '',
        device,
        made: FIXTURE_NOW,
        ends: FIXTURE_NOW + 2592000,
        this_device: false,
        read_only: true,
      }
      s.devices.sessions = [...s.devices.sessions, session]
      return [200, { token: READ_TOKEN, session }]
    },
  ],
  [
    'POST',
    /^\/api\/sessions\/revoke-others$/,
    (s) => {
      const before = s.devices.sessions.length
      s.devices.sessions = s.devices.sessions.filter((one) => one.this_device)
      return [200, { revoked: before - s.devices.sessions.length }]
    },
  ],
  [
    'POST',
    /^\/api\/carry$/,
    (_, __, sent) => {
      if (!strings(sent)) return [400, { error: 'the body is not an object of strings' }]
      const id = randomBytes(16).toString('hex')
      carried.set(id, sent)
      return [200, { id }]
    },
  ],
  [
    'POST',
    /^\/api\/carry\/([^/]+)$/,
    (_, [id]) => {
      const kept = carried.get(id)
      if (!kept) return [404, { error: 'nothing is carried under that id' }]
      return [200, kept]
    },
  ],
  // `arrives` is a node that joins the tailnet a while after the first look,
  // which is what Add a device's first beat waits for (Y-390).
  [
    'GET',
    /^\/api\/machines$/,
    (s) => {
      if (s.arrives && s.machines.looked === 'ok') {
        s.firstLook ??= Date.now()
        const { after, machine } = s.arrives
        if (Date.now() - s.firstLook >= after && !s.machines.data.some((one) => one.name === machine.name)) {
          s.machines.data.push(machine)
        }
      }
      return [200, s.machines]
    },
  ],
  ['GET', /^\/api\/workspaces$/, (s) => [200, s.workspaces]],
  // Y-536: mcp.rs's owner routes. A post is labelled from identity, here the phone.
  ['GET', /^\/api\/rooms$/, (s) => [200, Object.entries(s.rooms).map(([name, room]) => roomSummary(name, room))]],
  [
    'GET',
    /^\/api\/rooms\/([^/]+)$/,
    (s, [name]) => {
      const room = s.rooms[name]
      return room ? [200, { ...roomSummary(name, room), log: room.log }] : [404, noRoom(name)]
    },
  ],
  [
    'POST',
    /^\/api\/rooms\/([^/]+)\/messages$/,
    (s, [name], sent) => {
      const text = typeof sent.text === 'string' ? sent.text : ''
      if (!s.rooms[name]) return [404, noRoom(name)]
      if (text.trim() === '') return [400, 'a message needs some text']
      if (Buffer.byteLength(text) > 16 * 1024) {
        return [400, `a message is at most 16 KiB, and this one is ${Buffer.byteLength(text)} bytes`]
      }
      const room = s.rooms[name]
      const seq = (room.log.at(-1)?.seq ?? 0) + 1
      Object.assign(room, { spent: 0, paused: false })
      room.log.push({ seq, at: FIXTURE_NOW, from: 'owner on pixel', text, budget: 0 })
      return [200, { seq, delivered: room.members }]
    },
  ],
  [
    'POST',
    /^\/api\/rooms\/([^/]+)\/resume$/,
    (s, [name]) => {
      if (!s.rooms[name]) return [404, noRoom(name)]
      Object.assign(s.rooms[name], { spent: 0, paused: false })
      return [204]
    },
  ],
  ['GET', /^\/api\/sessions$/, (s) => [200, s.sessions]],
  ['GET', /^\/api\/readiness$/, (s) => [200, s.readiness]],
  ['GET', /^\/api\/attention$/, (s) => [200, s.attention]],
  ['GET', /^\/api\/readiness\/github$/, (s) => [200, s.github]],
  ['GET', /^\/api\/notifications$/, (s) => [200, s.notifications]],
  ['GET', /^\/api\/pulls$/, (s) => [200, s.pulls]],
  ['GET', /^\/api\/about$/, (s) => [200, s.about]],
  ['GET', /^\/api\/here$/, (s) => [200, s.here]],
  [
    'GET',
    /^\/api\/ssh-identity$/,
    (s) => (s.sshIdentity ? [200, s.sshIdentity] : [404, { error: 'no identity: run `yantra ssh-identity`' }]),
  ],
  // Y-350: the device flow. The daemon polls GitHub itself, so a login here
  // is a grant that lands on its own a moment later, and the page sees it on
  // its next GET.
  [
    'GET',
    /^\/api\/github$/,
    (s) => {
      if (s.connection.pending && Date.now() >= s.grantAt) {
        s.connection = SIGNED_IN
        s.github = contract.githubReadiness
      }
      return [200, s.connection]
    },
  ],
  [
    'POST',
    /^\/api\/github\/login$/,
    (s) => {
      if (s.connection.connected) return [409, 'a grant is already held; sign out first']
      if (s.connection.pending) return [409, 'a device flow is already waiting for its code']
      s.connection = { ...contract.disconnected, pending: true }
      s.grantAt = Date.now() + 1500
      return [200, contract.device]
    },
  ],
  [
    'DELETE',
    /^\/api\/github$/,
    (s) => {
      s.connection = contract.disconnected
      return [204]
    },
  ],
  [
    'GET',
    /^\/api\/workspaces\/([^/]+)\/status$/,
    (s, [name]) => {
      const one = s.status[name] ?? failedLike(s.workspaces)
      // api.rs `absent`, and JSON: this is a read, not a verb.
      return one ? [200, one] : [404, { error: `no workspace named \`${name}\`` }]
    },
  ],
  [
    /GET|POST/,
    /^\/api\/machines\/([^/]+)\/readiness$/,
    (s, [machine], _, request) => {
      if (s.readiness.looked !== 'ok') return [200, s.readiness]
      // #514, before Y-579: a re-check of a machine no workspace names was refused.
      if (request.method === 'POST' && s.defects?.includes('recheck-needs-workspace')) {
        return [404, `no workspace names a machine called \`${machine}\``]
      }
      // A machine no workspace names answers a re-check (write.rs `recheck`
      // takes any name), and `asked` is what it answers. The daemon keeps it,
      // so the GETs that follow serve it too.
      if (request.method === 'POST' && s.asked?.[machine]) {
        const report = { ...s.asked[machine], age_seconds: 0 }
        s.readiness.data = [...s.readiness.data.filter((r) => r.machine !== machine), report]
        return [200, ok(report)]
      }
      const one = s.readiness.data.find((r) => r.machine === machine)
      if (one) return [200, ok(one)]
      // The GET is api.rs's (JSON); the POST is a verb in write.rs (a string).
      const said = `no check has reached a machine called \`${machine}\``
      return [404, request.method === 'GET' ? { error: said } : said]
    },
  ],
  [
    'POST',
    /^\/api\/workspaces$/,
    (s, _, sent) => {
      const empty = ['name', 'machine', 'repo'].find((field) => !sent[field])
      if (empty) return [400, `a workspace's ${empty} cannot be empty`]
      if (findWorkspace(s, sent.name)) {
        return [409, `workspace \`${sent.name}\` already exists at ${file(sent.name)}`]
      }
      const made = {
        name: sent.name,
        machine: sent.machine,
        repo: sent.repo,
        startup: sent.startup ?? null,
      }
      s.workspaces.data.push({ loaded: 'yes', ...made })
      setStatus(s, made, { state: 'no_session' }, null)
      return [201, made]
    },
  ],
  [
    'PATCH',
    /^\/api\/workspaces\/([^/]+)$/,
    (s, [name], sent) => {
      const one = findWorkspace(s, name)
      if (!one) return [404, notFound(name)]
      const empty = ['name', 'machine', 'repo'].find((field) => field in sent && !sent[field])
      if (empty) return [400, `a workspace's ${empty} cannot be empty`]
      // edit.rs `SessionOpen`: a move off a machine with a session open there.
      if (sent.machine && sent.machine !== one.machine && openSession(s, name)) {
        return [
          409,
          `\`${name}\` cannot be moved off \`${one.machine}\` while a session is open there: the session would stay behind where nothing looks for it, and \`down\`, \`resume\`, \`status\` and \`logs\` would each report it as absent — run \`yantra down ${name}\` first`,
        ]
      }
      Object.assign(one, sent)
      const { loaded: _, ...workspace } = one
      return [200, workspace]
    },
  ],
  [
    'DELETE',
    /^\/api\/workspaces\/([^/]+)$/,
    (s, [name], _, request, url) => {
      const one = findWorkspace(s, name)
      if (!one) return [404, notFound(name)]
      // remove.rs `SessionOpen`, unless `?force=true` means it (write.rs `forced`).
      if (openSession(s, name) && url.searchParams.get('force') !== 'true') {
        return [
          409,
          `\`${name}\` still has a session open on \`${one.machine}\`: deleting the file would leave it there with nothing pointing at it, and \`down\`, \`resume\`, \`status\` and \`logs\` would each report it as absent — run \`yantra down ${name}\` first, or \`--force\` to delete anyway`,
        ]
      }
      s.workspaces.data = s.workspaces.data.filter((entry) => entry.name !== name)
      delete s.status[name]
      return [204]
    },
  ],
  [
    'POST',
    /^\/api\/workspaces\/([^/]+)\/up$/,
    (s, [name]) => {
      const one = findWorkspace(s, name)
      if (!one) return [404, notFound(name)]
      const was = s.status[name]?.data
      const live = was?.reached === 'yes' && was.session !== null
      setStatus(s, one, { state: 'running' }, live ? was.session : { id: crypto.randomUUID(), pid: 40000 + Math.floor(Math.random() * 9999) })
      const host = sessionsOf(s, one.machine)
      if (host?.reached === 'yes' && !host.sessions.some((t) => t.name === name)) {
        host.sessions.push({ name, windows: 1, attached: 0, created: 'Sun Sep  6 12:00:00 2026' })
      }
      return [200, { machine: one.machine, session: live ? 'attached' : 'created', launched: !live, term: TERM }]
    },
  ],
  [
    'POST',
    /^\/api\/workspaces\/([^/]+)\/down$/,
    (s, [name]) => {
      const one = findWorkspace(s, name)
      if (!one) return [404, notFound(name)]
      const was = s.status[name]?.data
      const live = was?.reached === 'yes' && was.status.state !== 'no_session'
      setStatus(s, one, { state: 'stopped' }, null)
      return [200, { machine: one.machine, stopped: live, ending: live ? 'Finished' : null }]
    },
  ],
  [
    'POST',
    /^\/api\/workspaces\/([^/]+)\/resume$/,
    (s, [name]) => {
      const one = findWorkspace(s, name)
      if (!one) return [404, notFound(name)]
      const was = s.status[name]?.data
      const running = was?.reached === 'yes' && was.status.state === 'running'
      if (!running) setStatus(s, one, { state: 'running' }, { id: crypto.randomUUID(), pid: 40000 })
      return [200, { machine: one.machine, resumed: !running, term: TERM }]
    },
  ],
  ['POST', /^\/api\/workspaces\/([^/]+)\/tokens$/, () => [200, contract.spend]],
  ['POST', /^\/api\/workspaces\/([^/]+)\/logs$/, () => [200, contract.logs]],
  // Y-489: Y-488's two thread routes. The first thread is the chat's: THREAD, with a worktree so editor links resolve (Y-491).
  // Its PR is none until the `pr` route opens one (Y-493); the second thread keeps its open PR.
  [
    'POST',
    /^\/api\/workspaces\/([^/]+)\/threads$/,
    (s, [name]) =>
      findWorkspace(s, name)
        ? [200, contract.threads.map((one, at) =>
            at === 0
              ? { ...one, id: THREAD, worktree: `/home/biswa/.yantra/worktrees/chat/${name}/${THREAD}`, pr: s.opened?.[name] ?? one.pr }
              : one,
          )]
        : [404, notFound(name)],
  ],
  // Y-689: the palette's thread search, from the store. The first hit is the chat's thread, on thinkpad, which is offline.
  [
    'GET',
    /^\/api\/threads$/,
    (_s, _params, _sent, _request, url) => {
      const q = (url.searchParams.get('q') ?? '').toLowerCase()
      return [
        200,
        contract.threadsFound
          .filter((one) => (one.title ?? '').toLowerCase().includes(q))
          .map((one, at) => (at === 0 ? { ...one, id: THREAD, workspace: 'cargo-zig', machine: 'thinkpad' } : one)),
      ]
    },
  ],
  // Y-649: what each thread is doing, which the thread menu polls while it is open.
  [
    'GET',
    /^\/api\/workspaces\/([^/]+)\/threads$/,
    (s, [name]) =>
      findWorkspace(s, name)
        ? [200, contract.threadStates.map((one, at) => (at === 0 ? { ...one, id: THREAD, workspace: 'cargo-zig', machine: 'thinkpad' } : one))]
        : [404, notFound(name)],
  ],
  // Y-700 (ADR-0046): a machine's threads from the store. The workspace row is the contract's; the home rows are the ones this scenario's home chat named.
  [
    'GET',
    /^\/api\/machines\/([^/]+)\/threads$/,
    (s, [machine]) =>
      findMachine(s, machine)
        ? [
            200,
            [
              contract.machineThreads[0],
              ...(s.homes ?? [])
                .filter((one) => one.machine === machine)
                .map(({ id, title }) => ({ ...contract.machineThreads[1], id, title })),
            ],
          ]
        : [404, `no machine named \`${machine}\``],
  ],
  [
    'DELETE',
    /^\/api\/machines\/([^/]+)\/threads\/([^/]+)$/,
    (s, [machine, id]) => {
      const at = (s.homes ?? []).findIndex((one) => one.machine === machine && one.id === id)
      if (at < 0) return [404, `${machine} has no home thread ${id}`]
      if (s.gitFails) return [409, 'a turn is running in this thread; wait for it to end']
      s.homes.splice(at, 1)
      return [204]
    },
  ],
  // Y-493: Y-492's and Y-449's git routes. The scenario `gitfails` refuses each as the daemon does.
  ...[
    ['message', [200, contract.threadMessage], [502, 'claude exited with status 1: could not reach the model']],
    ['commit', [200, contract.threadCommitted], [409, 'Author identity unknown: set user.name and user.email on the machine']],
    ['push', [200, contract.threadPushed], [409, '! [rejected] yantra/492 -> yantra/492 (non-fast-forward)']],
    ['pr', [200, contract.threadPrOpened], [409, 'the branch is not pushed to its upstream']],
  ].map(([verb, good, refused]) => [
    'POST',
    new RegExp(`^/api/workspaces/([^/]+)/threads/([^/]+)/${verb}$`),
    (s, [name], sent) => {
      if (!findWorkspace(s, name)) return [404, notFound(name)]
      if (s.gitFails) return refused
      if (verb === 'commit' && String(sent.message ?? '').trim() === '') return [400, 'the commit message is empty']
      if (verb === 'pr') {
        const { number, url } = contract.threadPrOpened
        ;(s.opened ??= {})[name] = { state: 'open', number, url }
      }
      // Y-497: a push after the fix is a new head, and its checks pass.
      if (verb === 'push' && s.fixed && s.opened?.[name]?.state === 'open') s.pulls = s.fixed
      return good
    },
  ]),
  // Y-781: the read the merge dialog makes. It is not a git verb, so `gitfails` leaves it alone.
  [
    'POST',
    /^\/api\/workspaces\/([^/]+)\/threads\/([^/]+)\/pending$/,
    (s, [name]) => {
      if (!findWorkspace(s, name)) return [404, notFound(name)]
      const pr = s.opened?.[name]
      if (pr?.state !== 'open') return [409, "the thread's branch has no open PR"]
      return [200, { ...contract.threadPrPending, number: pr.number, url: pr.url }]
    },
  ],
  // Y-496: merge the thread's PR, then remove its worktree.
  [
    'POST',
    /^\/api\/workspaces\/([^/]+)\/threads\/([^/]+)\/merge$/,
    (s, [name], sent) => {
      if (!findWorkspace(s, name)) return [404, notFound(name)]
      if (s.gitFails) return [409, 'GitHub will not merge the pull request: Pull Request is not mergeable']
      const pr = s.opened?.[name]
      if (pr?.state !== 'open' || pr.number !== sent.number) return [409, "the thread's branch has no open PR"]
      if (sent.head_sha !== contract.threadPrPending.head_sha) {
        return [409, "the pull request's head moved after it was read; read it again and confirm the merge"]
      }
      s.opened[name] = { ...pr, state: 'merged' }
      return [200, { ...contract.threadPrMerged, number: pr.number, url: pr.url }]
    },
  ],
  [
    'DELETE',
    /^\/api\/workspaces\/([^/]+)\/threads\/([^/]+)$/,
    (s, [name]) => {
      if (!findWorkspace(s, name)) return [404, notFound(name)]
      if (s.gitFails) return [409, 'a turn or a revert is running in this thread; wait for it to end']
      return [204]
    },
  ],
  [
    'POST',
    /^\/api\/workspaces\/([^/]+)\/threads\/new$/,
    (s, [name], sent) => {
      const one = findWorkspace(s, name)
      if (!one) return [404, notFound(name)]
      const repo = String(sent.issue ?? '').split('#')[0].split('/').pop()?.toLowerCase()
      if (!repo || one.repo.split('/').pop().toLowerCase() !== repo) {
        return [404, `\`${name}\` does not hold ${sent.issue}`]
      }
      return [200, { ...contract.threadOpened, thread: THREAD, issue: sent.issue }]
    },
  ],
  // Y-498: write.rs `thread_terminal` opens or attaches the thread's tmux session.
  [
    'POST',
    /^\/api\/workspaces\/([^/]+)\/threads\/([^/]+)\/terminal$/,
    (s, [name, thread]) => {
      const one = findWorkspace(s, name)
      if (!one) return [404, notFound(name)]
      if (thread !== THREAD) return [404, `the workspace has no thread ${thread}`]
      return [200, { machine: one.machine, session: `yantra-term-${name}-${thread}` }]
    },
  ],
  // Y-845: guest.rs's three owner routes. The fixture cannot open a link, so a visit comes from the scenario.
  [
    'GET',
    /^\/api\/workspaces\/([^/]+)\/threads\/([^/]+)\/guests$/,
    (s, [name, thread]) => [
      200,
      s.guests
        .filter((one) => one.workspace === name && one.thread === thread)
        .map(({ id, opened, label = null, since, left }) => ({ id, opened, label, driving: opened && label === s.driver, since, left })),
    ],
  ],
  // Y-843: guest.rs's pass and take back. Only a visit to this thread gets the controls.
  [
    'PUT',
    /^\/api\/workspaces\/([^/]+)\/threads\/([^/]+)\/driver$/,
    (s, [name, thread], sent) => {
      const visit = s.guests.find((one) => one.id === sent.guest && one.opened && one.workspace === name && one.thread === thread)
      if (sent.guest !== null && !visit) return [404, 'no guest visit to this session has that id']
      drive(s, visit?.label ?? null)
      return [204]
    },
  ],
  [
    'POST',
    /^\/api\/workspaces\/([^/]+)\/threads\/([^/]+)\/invite$/,
    (s, [name, thread], sent) => {
      if (![1, 4, 8].includes(sent.hours)) return [400, 'a guest link lasts 1, 4 or 8 hours']
      if (!findWorkspace(s, name) || thread !== THREAD) return [404, `workspace ${name} has no thread ${thread}`]
      const id = randomBytes(16).toString('hex')
      s.guests.push({ workspace: name, thread, id, opened: false, since: 0, left: 1800 })
      return [201, { ...contract.guestInvited, id }]
    },
  ],
  [
    'DELETE',
    /^\/api\/guests\/([^/]+)$/,
    (s, [id]) => {
      const ended = s.guests.find((one) => one.id === id)
      if (!ended) return [404, 'no guest link or visit has that id']
      s.guests = s.guests.filter((one) => one.id !== id)
      // chat.rs: the controls go back to the owner with the driver's lease.
      if (ended.opened && ended.label === s.driver) drive(s, null)
      return [204]
    },
  ],
  [
    'GET',
    /^\/api\/workspaces\/([^/]+)\/repair$/,
    (s, [name]) => {
      const one = s.workspaces.looked === 'ok' && s.workspaces.data.find((w) => w.name === name)
      if (!one) return [404, notFound(name)]
      if (one.loaded === 'yes') {
        return [409, `workspace \`${name}\` at ${file(name)} loads, so its file may not be written whole — \`yantra edit\` is what changes a workspace that works`]
      }
      return [200, { ...contract.broken, name, path: file(name), text: s.broken_text ?? contract.broken.text, error: one.error }]
    },
  ],
  [
    'POST',
    /^\/api\/workspaces\/([^/]+)\/repair$/,
    (s, [name], sent) => {
      const index = s.workspaces.looked === 'ok' ? s.workspaces.data.findIndex((w) => w.name === name) : -1
      if (index < 0) return [404, notFound(name)]
      if (typeof sent.text !== 'string' || !sent.text.includes('machine')) {
        // write.rs `from_repair`: bytes that still will not load are a 400.
        return [400, `workspace \`${name}\` at ${file(name)} is not valid TOML: missing field \`machine\` at line 7`]
      }
      const mended = { loaded: 'yes', ...contract.made, name }
      s.workspaces.data[index] = mended
      setStatus(s, mended, { state: 'no_session' }, null)
      return [200, { ...contract.made, name }]
    },
  ],
  [
    'DELETE',
    /^\/api\/machines\/([^/]+)\/sessions\/([^/]+)$/,
    (s, [machine, session]) => {
      const host = sessionsOf(s, machine)
      const had = host?.reached === 'yes' && host.sessions.some((t) => t.name === session)
      if (had) host.sessions = host.sessions.filter((t) => t.name !== session)
      return [200, { machine, session, killed: had }]
    },
  ],
  ['GET', /^\/api\/repos$/, (s) => [200, s.repos]],
  [
    'POST',
    /^\/api\/machines\/([^/]+)\/probe$/,
    (s, [machine], sent) => {
      const path = sent.path ?? ''
      // A clone still running has not left its directory behind yet.
      const until = s.cloning?.[path] ?? 0
      return [200, { machine, path, exists: Date.now() >= until, origin: null }]
    },
  ],
  [
    'POST',
    /^\/api\/machines\/([^/]+)\/dirs$/,
    (s, [machine], sent) => {
      const path = sent.path ?? HOME
      if (sent.make !== undefined) {
        if (sent.make.includes('/')) return [400, `a folder name is one segment, not \`${sent.make}\``]
        s.made ??= {}
        s.made[path] = [...(s.made[path] ?? []), sent.make]
      }
      return [200, { machine, path, access: true, entries: entriesOf(s, path), truncated: false }]
    },
  ],
  [
    'POST',
    /^\/api\/machines\/([^/]+)\/clone$/,
    (s, [machine], sent) => {
      if (!sent.url || !sent.path) return [400, 'a clone needs a url and a path']
      const session = `clone-${sent.path.split('/').pop()}`
      const host = sessionsOf(s, machine)
      if (host?.reached === 'yes' && !host.sessions.some((t) => t.name === session)) {
        host.sessions.push({ name: session, windows: 1, attached: 0, created: 'Sun Sep  6 12:00:00 2026' })
      }
      s.cloning ??= {}
      // `git clone` takes a moment, and the starting screen probes until it
      // is there — 1.2 s is under one probe interval and over none.
      s.cloning[sent.path] = Date.now() + 1200
      return [202, { machine, session }]
    },
  ],
  // Y-396: write.rs `put_basics`. 202 and no body; the result is an event a
  // moment later, and the readiness it changed, as `install.json` says.
  [
    'POST',
    /^\/api\/machines\/([^/]+)\/install$/,
    (s, [machine]) => {
      const plan = s.installs?.[machine]
      if (!plan) return [400, `\`${machine}\` has no install in this scenario`]
      s.installing ??= {}
      if (s.installing[machine]) return [409, `an install is already running on ${machine}`]
      s.installing[machine] = Date.now() + plan.after
      return [202]
    },
  ],
  // ADR-0029: the machine is the caller, named by `whois`. The fixture has no
  // caller, so `x-fixture-machine` names it (D7 T9).
  [
    'POST',
    /^\/api\/join$/,
    (s, _, sent, request) => {
      const machine = request.headers['x-fixture-machine']
      if (!machine) return [503, 'tailscale knows the caller as a node it does not list, so there is no machine name to write']
      if (!sent.user) return [400, 'a join names the account it ran as']
      const reply = { user: sent.user, kept: false, logs_in_as: sent.user }
      if (s.notifications.looked === 'ok') {
        const at = Math.max(0, ...s.notifications.data.map((one) => one.at)) + 60
        s.notifications.data.unshift({
          at,
          kind: 'joined',
          workspace: null,
          machine,
          said: `${machine} joined, and Yantra logs in there as ${sent.user}`,
          commands: [],
          ...reply,
        })
      }
      return [200, { machine, ...reply }]
    },
  ],
  // Y-668: the daemon goes away for `ms` (60 s by default). Open chat sockets die with no close
  // frame and a new upgrade is refused, as a phone that slept finds them.
  [
    'POST',
    /^\/api\/fixture\/chat-outage$/,
    (state, _, sent) => {
      state.outageUntil = Date.now() + (sent.ms ?? 60_000)
      for (const one of state.chatSockets ?? []) one.terminate()
      return [204]
    },
  ],
  ['POST', /^\/api\/relay$/, (_, __, sent) => (sent.url ? [204] : [400, 'a relay needs a topic URL'])],
  // ADR-0027 §3: the daemon only asks. Nothing here restarts, so the version
  // never moves and About stays on its updating line.
  ['POST', /^\/api\/update$/, () => [202]],
  ['POST', /^\/api\/viewing$/, () => [204]],
  [
    'POST',
    /^\/api\/placement$/,
    (s, _, sent) => {
      if (sent.repo && sent.path) return [400, 'ask about a repository or a folder, not both']
      const answer = s.placement[sent.repo ?? sent.path ?? ''] ?? s.placement['']
      // Only the machines this scenario lists, so another fleet is never told about cachyos-g14.
      const names = new Set(s.machines.looked === 'ok' ? s.machines.data.map((one) => one.name) : [])
      return [200, { ...answer, ranked: answer.ranked.filter((one) => names.has(one.machine)) }]
    },
  ],
  ['POST', /^\/api\/heartbeat$/, () => [204]],
  // Y-842 (ADR-0048): the guest's routes. One code opens once, one names a full session, and
  // the lease is on the scenario copy, because the fixture checks no cookie.
  [
    'POST',
    /^\/api\/guest\/join$/,
    (s, _, sent) => {
      if (sent.code === GUEST_FULL_CODE) return [403, GUEST_FULL]
      if (sent.code !== contract.guestJoin.code || s.guestOpened) return [403, NO_GUEST_LINK]
      s.guestOpened = s.guestLease = true
      return [204]
    },
  ],
  ['GET', /^\/api\/guest\/visit$/, (s) => (s.guestLease ? [200, contract.guestVisit] : [403, NO_GUEST_LEASE])],
  ['POST', /^\/api\/guest\/heartbeat$/, (s) => (s.guestLease ? [204] : [403, NO_GUEST_LEASE])],
  // The owner's End: the lease goes, and the daemon closes the guest's socket with a close frame.
  [
    'POST',
    /^\/api\/fixture\/guest-end$/,
    (s) => {
      s.guestLease = false
      for (const one of s.guestSockets ?? []) one.close()
      return [204]
    },
  ],
  // Y-843: what the other side does, for a spec that has one page. The owner passes the controls
  // to the guest or takes them back, and a guest comments.
  [
    'POST',
    /^\/api\/fixture\/guest-drive$/,
    (s, _, sent) => {
      drive(s, sent.drives ? GUEST : null)
      return [204]
    },
  ],
  [
    'POST',
    /^\/api\/fixture\/guest-comment$/,
    (s, _, sent) => {
      comment(s, GUEST, sent.text)
      return [204]
    },
  ],
]

// lease.rs's labels: the fixture's one guest has the first seat.
const GUEST = 'Guest 1'
const OWNER = 'Owner'

/** Every socket of the thread, the owner's and the guest's, as chat.rs's `reseat` reaches them. */
function everySocket(state, frame) {
  const text = JSON.stringify(frame)
  for (const ws of [...(state.chatSockets ?? []), ...(state.guestSockets ?? [])]) ws.send(text, { binary: false })
}

/** Whether a guest holds a visit to the thread, so the daemon says who drives and keeps comments. */
const visited = (state) => state.guestLease || state.guests.some((one) => one.opened && one.thread === THREAD)

function drive(state, label) {
  state.driver = label
  everySocket(state, { type: 'driver', threadId: THREAD, label })
}

function comment(state, from, text) {
  const kept = (state.comments ??= [])
  kept.push({ type: 'comment', threadId: THREAD, seq: kept.length + 1, from, text })
  everySocket(state, kept[kept.length - 1])
}

/** chat.rs's `tell_shared` on an attach: the driver and the kept comments, only while a guest visits. */
function shared(state, say) {
  if (!visited(state)) return
  say({ type: 'driver', threadId: THREAD, label: state.driver ?? null })
  for (const one of state.comments ?? []) say(one)
}

/** lease.rs's `said`: a guest's turn as the agent and every page get it. */
const guestSaid = (text) => `<guest label="${GUEST}">\n${text.replace(/<(\/?guest)/gi, '&lt;$1')}\n</guest>`

// guest.rs's refusals, word for word.
const GUEST_FULL_CODE = 'f'.repeat(32)
const NO_GUEST_LINK = 'this guest link is not open: ask the owner for a new one'
const GUEST_FULL = 'five guests already watch this session: ask the owner to end a visit'
const NO_GUEST_LEASE = 'no guest visit is live for this device: ask the owner for a new link'

/** Under `flaky`, the first time a target is asked for it fails; the record
 *  of who has already paid is per state copy. */
function flakes(state, target) {
  if (!state.flaky) return false
  state.paid ??= []
  if (state.paid.includes(target)) return false
  state.paid.push(target)
  return true
}

/** An install whose time has come lands its event at the head of the ring,
 *  a minute after the newest one there, and fixes the checks it names. */
function settle(state) {
  for (const [machine, due] of Object.entries(state.installing ?? {})) {
    if (Date.now() < due) continue
    delete state.installing[machine]
    const { event, fixes = [] } = state.installs[machine]
    const ring = state.notifications.data
    const at = Math.max(0, ...ring.map((one) => one.at)) + 60
    ring.unshift({ at, workspace: null, machine, ...event })
    const report = state.readiness.data?.find((one) => one.machine === machine)
    for (const check of report?.checks ?? []) {
      if (fixes.includes(check.check)) Object.assign(check, { state: 'present', detail: 'installed by Yantra' })
    }
  }
}

const server = createServer(async (request, response) => {
  const { state, slow, url } = select(request)
  settle(state)
  if (url.pathname === '/healthz') {
    response.writeHead(200, { 'content-type': 'text/plain' }).end('ok')
    return
  }
  if (state.down) {
    response.writeHead(502, { 'content-type': 'text/plain' }).end()
    return
  }
  if (state.signedOut && url.pathname.startsWith('/api/') && !OPEN.has(url.pathname)) {
    response.writeHead(401, { 'content-type': 'text/plain' }).end(SIGN_IN)
    return
  }
  if (request.method === 'GET' && flakes(state, url.pathname)) {
    response.writeHead(502, { 'content-type': 'text/plain' }).end('bad gateway')
    return
  }
  if (state.refuse && request.method !== 'GET') {
    response.writeHead(state.refuse.status, { 'content-type': 'text/plain' }).end(state.refuse.text)
    return
  }
  for (const [method, pattern, handle] of routes) {
    const hit = method instanceof RegExp ? method.test(request.method) : method === request.method
    const match = hit && url.pathname.match(pattern)
    if (!match) continue
    const params = match.slice(1).map(decodeURIComponent)
    const sent = request.method === 'GET' ? {} : await body(request)
    if (slow > 0 && request.method === 'GET') await sleep(slow)
    const [status, answered] = state.broken?.[url.pathname]
      ? [200, state.broken[url.pathname]]
      : handle(state, params, sent, request, url)
    if (answered === undefined) {
      response.writeHead(status).end()
    } else if (typeof answered === 'string') {
      response.writeHead(status, { 'content-type': 'text/plain' }).end(answered)
    } else {
      response
        .writeHead(status, { 'content-type': 'application/json' })
        .end(JSON.stringify(answered))
    }
    return
  }
  // api.rs `no_such_route`, word for word.
  response.writeHead(404, { 'content-type': 'application/json' }).end(
    JSON.stringify({ error: 'this daemon serves no such route under /api' }),
  )
})

// Both sockets from terminal.rs: binary both ways, the browser's first text
// frame is `{rows, cols, term}`, and a text frame from here is a refusal.
const sockets = new WebSocketServer({ noServer: true })

/** ADR-0030's socket: a step an install left, by its place in the newest
 *  install event for that machine. It refuses a step that starts with `sudo`
 *  as terminal.rs does (Y-778), and ends any other on status 0. */
function oneOff(state, request, socket, head, machine, index, at) {
  if (state.refuse) {
    socket.end(
      `HTTP/1.1 ${state.refuse.status} Refused\r\ncontent-type: text/plain\r\nconnection: close\r\n\r\n${state.refuse.text}`,
    )
    return
  }
  const newest = (state.notifications.data ?? []).find(
    (one) => (one.kind === 'installed' || one.kind === 'install_stopped') && one.machine === machine,
  )
  // terminal.rs: a newer install than the one the page read is refused by name.
  const stale = newest !== undefined && newest.at !== at
  const command = stale ? undefined : newest?.commands?.[index]
  const refusal = stale
    ? `a newer install on ${machine} replaced step ${index}; read the page again`
    : command === undefined
      ? `no install on ${machine} left a step ${index}; press Install again`
      : command.trim().split(/\s+/)[0] === 'sudo'
        ? `step ${index} on ${machine} starts with sudo, so it runs in the owner terminal, not in the joined account`
        : null
  sockets.handleUpgrade(request, socket, head, (ws) => {
    ws.on('message', (_, binary) => {
      if (binary) return
      if (refusal === null) ws.send(JSON.stringify({ exit: 0 }), { binary: false })
      else ws.send(refusal, { binary: false })
      ws.close()
    })
  })
}

/** ADR-0046 §2's socket: the admin account's login shell. It echoes what is
 *  typed, asks for a password when a line starts with `sudo` and echoes none
 *  of it, and ends on `exit` with status 0, as the shell would. A sudo line
 *  that got its password marks present what the scenario's `typed` says a
 *  sudo step fixes. */
function ownerShell(state, request, socket, head, machine, admin) {
  if (state.refuse) {
    socket.end(
      `HTTP/1.1 ${state.refuse.status} Refused\r\ncontent-type: text/plain\r\nconnection: close\r\n\r\n${state.refuse.text}`,
    )
    return
  }
  const prompt = `${admin}@${machine}:~$ `
  sockets.handleUpgrade(request, socket, head, (ws) => {
    let sized = false
    let line = ''
    let password = false
    ws.on('message', (data, binary) => {
      if (!sized) {
        if (binary) return
        sized = true
        ws.send(Buffer.from(prompt), { binary: true })
        return
      }
      if (!binary) return
      for (const key of data.toString()) {
        // A lone Escape (the spec presses one) must not eat the next key as xterm's ESC s.
        if (key === '\x1b') continue
        if (key !== '\r') {
          line += key
          if (!password) ws.send(Buffer.from(key), { binary: true })
          continue
        }
        const typed = line.trim()
        line = ''
        if (password) {
          password = false
          const fixed = state.installs?.[machine]?.typed ?? []
          const report = state.readiness.data?.find((one) => one.machine === machine)
          for (const check of report?.checks ?? []) {
            if (fixed.includes(check.check)) Object.assign(check, { state: 'present', detail: 'installed from the terminal' })
          }
          ws.send(Buffer.from(`\r\n0\r\n${prompt}`), { binary: true })
        } else if (typed === 'exit') {
          ws.send(Buffer.from('\r\nlogout\r\n'), { binary: true })
          ws.send(JSON.stringify({ exit: 0 }), { binary: false })
          ws.close()
          return
        } else if (typed.startsWith('sudo')) {
          password = true
          ws.send(Buffer.from(`\r\n[sudo] password for ${admin}: `), { binary: true })
        } else {
          ws.send(Buffer.from(`\r\n${prompt}`), { binary: true })
        }
      }
    })
  })
}

/** The reply to a `diff` frame (Y-491): `chatBranchDiff` with a real patch behind it,
 *  holding a rename, a binary file and two nested edits. */
const BRANCH_PATCH = [
  'diff --git a/src/old.rs b/src/new.rs',
  'similarity index 80%',
  'rename from src/old.rs',
  'rename to src/new.rs',
  'index 3f1c2aa..9be4d1c 100644',
  '--- a/src/old.rs',
  '+++ b/src/new.rs',
  '@@ -1,3 +1,5 @@',
  ' fn main() {',
  '-    println!("hello");',
  '+    let name = "yantra";',
  '+    println!("hello {name}");',
  '+    run();',
  ' }',
  'diff --git a/logo.png b/logo.png',
  'new file mode 100644',
  'index 0000000..e69de29',
  'Binary files /dev/null and b/logo.png differ',
  'diff --git a/docs/guide/intro.md b/docs/guide/intro.md',
  'index 1111111..2222222 100644',
  '--- a/docs/guide/intro.md',
  '+++ b/docs/guide/intro.md',
  '@@ -1,2 +1,4 @@',
  ' # Intro',
  ' ',
  '+Yantra runs agents over ssh.',
  '+It keeps no state of its own.',
  'diff --git a/web/src/app.ts b/web/src/app.ts',
  'index 3333333..4444444 100644',
  '--- a/web/src/app.ts',
  '+++ b/web/src/app.ts',
  '@@ -1,3 +1,3 @@',
  ' const a = 1',
  '-const b = 2',
  '+const b = 3',
  ' export { a, b }',
  '',
].join('\n')

const BRANCH_DIFF = {
  ...contract.chatBranchDiff,
  files: [
    ...contract.chatBranchDiff.files,
    { path: 'docs/guide/intro.md', added: 2, deleted: 0 },
    { path: 'web/src/app.ts', added: 1, deleted: 1 },
  ].sort((a, b) => BRANCH_PATCH.indexOf(`b/${a.path}`) - BRANCH_PATCH.indexOf(`b/${b.path}`)),
  unifiedDiff: BRANCH_PATCH,
}

/** chat.rs's socket (Y-356). A turn replays what yantrad really serialises,
 *  contract.gen.ts's `chatEvents`, as far as the permission request, and the
 *  rest once it is answered. A completed turn is followed by its checkpoint
 *  diff, and a full-access turn runs to its end with no request. One thread
 *  runs one turn or revert at a time across all sockets, as chat.rs's `Running`. The first turn's harness is the thread's (Y-434),
 *  and Gemini has no login on the fixture's machine, so a turn for it is
 *  refused as yantrad refuses it. `?thread=` attaches to the one thread here,
 *  a Claude thread, and replays two turns of its transcript first. An image
 *  is attached as yantrad attaches it. */
const THREAD = '1a2b3c4d'
const HOME_THREAD = '6a1b2c3d4e5f6a7b'
const LOGGED_OUT = { gemini: 'run gemini and sign in' }
const HISTORY = [
  ['user_text', 'Is the core crate green?'],
  ['assistant_text', 'Yes. `cargo test -p yantra-core` passed, **326** tests in all. See [#663](https://example.test/663).'],
]

function converse(state, request, socket, head, name, thread, after, home = false) {
  if (state.outageUntil > Date.now()) {
    // Y-668: a daemon that is away, as a phone that slept finds it.
    socket.destroy()
    return
  }
  if (state.refuse) {
    socket.end(
      `HTTP/1.1 ${state.refuse.status} Refused\r\ncontent-type: text/plain\r\nconnection: close\r\n\r\n${state.refuse.text}`,
    )
    return
  }
  const delta = (streamKind, text, itemId) => ({
    threadId: THREAD,
    type: 'content.delta',
    payload: { streamKind, delta: text, itemId },
  })
  // The `composer` scenario: the agent sends a plan, and the window is 93% full.
  const plan = {
    threadId: THREAD,
    type: 'turn.plan.updated',
    payload: {
      plan: [
        { step: 'Read the failing tests', status: 'completed' },
        { step: 'Fix the parser for nested fences', status: 'inProgress' },
        { step: 'Run the core suite', status: 'pending' },
        { step: 'Open the pull request', status: 'pending' },
      ],
    },
  }
  const usage = contract.chatEvents.find((one) => one.type === 'thread.token-usage.updated')
  // The `background` scenario (ADR-0041): the turn's background task runs on after its end.
  const settled = (one) => one.type === 'thread.background.updated' && one.payload.tasks.length === 0
  const stream = contract.chatEvents
    .filter((one) => one.type !== 'thread.started' && !(one.type === 'turn.completed' && one.payload.state === 'failed'))
    .filter((one) => !(state.background && settled(one)))
    .flatMap((one) => {
      if (!state.composer) return [one]
      // The usage arrives with the turn rather than after it, so a running turn draws the ring.
      if (one.type === 'turn.started') return [one, plan, { ...usage, payload: { ...usage.payload, usedTokens: 186000 } }]
      if (one.type === 'thread.token-usage.updated') return []
      return [one]
    })
  const asked = stream.findIndex((one) => one.type === 'request.opened') + 1
  sockets.handleUpgrade(request, socket, head, (ws) => {
    const say = (frame) => ws.send(JSON.stringify(frame), { binary: false })
    const fail = (kind, said) => say({ type: 'error', kind, said })
    // ADR-0046: `name` is a machine for a home chat, whose threads are the ones the scenario holds.
    if (home ? !findMachine(state, name) : !findWorkspace(state, name)) {
      fail('unreachable', home ? `no machine named \`${name}\`` : notFound(name))
      ws.close()
      return
    }
    const mine = home ? HOME_THREAD : THREAD
    if (thread && (home ? !(state.homes ?? []).some((one) => one.machine === name && one.id === thread) : thread !== THREAD)) {
      fail('unknownThread', `${name} has no chat thread ${thread}`)
      ws.close()
      return
    }
    // chat.rs's `Running`: one set per thread, shared by every socket of the scenario.
    const running = (state.running ??= new Set())
    // Y-668: the turn is the keeper's, not the socket's (ADR-0035), so it outlives this socket.
    // `log` is the running turn's events with their cursors, which `?after=` continues from.
    const keeper = (state.keeper ??= { held: null, sent: 0, log: [], seq: 0 })
    const open = (state.chatSockets ??= new Set())
    open.add(ws)
    ws.on('close', () => open.delete(ws))
    if (thread) {
      const started = { threadId: mine, type: 'thread.started', payload: { thread: mine, harness: 'claude' } }
      const at = after ? keeper.log.findIndex((one) => one.cursor === after) : -1
      if (at >= 0) {
        say({ ...started, cursor: after })
        keeper.log.slice(at + 1).forEach(say)
      } else {
        say(started)
        HISTORY.forEach(([kind, text], index) => say(delta(kind, text, `history:${index}`)))
        if (keeper.held) keeper.log.forEach(say)
      }
      if (!home) shared(state, say)
    }
    const elsewhere = 'another tab is running a turn or a revert in this thread; wait for it to end'
    let known = thread
    let images = 0
    const emit = (one) => {
      if (one.type === 'thread.background.updated') keeper.tasks = one.payload.tasks
      const cursor = `F${keeper.seq++}:0:0`
      const framed = { ...one, cursor }
      keeper.log.push(framed)
      say(framed)
    }
    // chat.rs sends a completed turn's checkpoint diff right after `turn.completed`.
    const play = (events) =>
      events.forEach((one) => {
        emit(one)
        // A home thread has no worktree, so the daemon keeps no checkpoint and sends no diff.
        if (!home && one.type === 'turn.completed' && one.payload.state === 'completed') {
          say({ ...contract.chatCheckpoints[0], payload: { ...contract.chatCheckpoints[0].payload, turn: keeper.sent } })
        }
      })
    const release = () => {
      if (keeper.held) running.delete(THREAD)
      keeper.held = null
      keeper.log = []
    }
    ws.on('message', (data, binary) => {
      // An image (Y-424): yantrad's reply, under the name its counter gives.
      if (binary) {
        images += 1
        return say({ ...contract.chatAttached, path: contract.chatAttached.path.replace(/\d+\.png$/, `${images}.png`) })
      }
      let frame = null
      try {
        frame = binary ? null : JSON.parse(data.toString())
      } catch {}
      if (frame?.type === 'ping') {
        say({ type: 'pong' })
      } else if (frame?.type === 'comment' && typeof frame.text === 'string') {
        // Y-843: the owner's comment, which needs a guest to read it.
        if (home || !visited(state)) return fail('badFrame', 'no guest lease is live')
        comment(state, OWNER, frame.text)
      } else if (frame?.type === 'turn' && typeof frame.text === 'string') {
        if (!home && state.driver) return fail('notDriver', `${state.driver} has the controls: take them back to send a turn`)
        if (keeper.held) return fail('busy', 'a turn is running; stop it or wait for it to end')
        if (running.has(THREAD)) return fail('busy', elsewhere)
        if (!known) {
          const harness = frame.harness ?? 'claude'
          if (LOGGED_OUT[harness]) {
            return say({
              ...contract.chatNotLoggedIn,
              harness,
              machine: home ? name : findWorkspace(state, name).machine,
              command: LOGGED_OUT[harness],
            })
          }
          known = mine
          if (home) (state.homes ??= []).push({ machine: name, id: mine, title: frame.text.split('\n')[0].slice(0, 60) })
          say({ threadId: mine, type: 'thread.started', payload: { thread: mine, harness } })
        }
        keeper.sent += 1
        keeper.log = []
        emit(delta('user_text', frame.text, `user:${keeper.sent}`))
        if (frame.mode === 'full-access') {
          // chat.rs `full_access_mode_answers_every_request_without_a_card`: no card, and the turn ends at once.
          play(stream.filter((one) => one.type !== 'request.opened'))
          return
        }
        running.add(THREAD)
        play(stream.slice(0, asked))
        keeper.held = stream.slice(asked)
      } else if (frame?.type === 'answer' && keeper.held) {
        const [resolved, ...rest] = keeper.held
        emit({ ...resolved, payload: { ...resolved.payload, decision: frame.decision } })
        play(rest)
        release()
      } else if (frame?.type === 'cancel') {
        if (!keeper.held) return
        say({ threadId: THREAD, type: 'request.resolved', payload: { requestId: 'r1', requestType: 'exec_command_approval', decision: 'cancel' } })
        say({ threadId: THREAD, type: 'turn.completed', payload: { state: 'cancelled', stopReason: 'cancelled' } })
        release()
      } else if (frame?.type === 'stopTask' && typeof frame.taskId === 'string') {
        const tasks = keeper.tasks ?? []
        if (!tasks.some((one) => one.taskId === frame.taskId)) {
          return fail('stopTask', `no background task \`${frame.taskId}\` is running`)
        }
        emit({ threadId: THREAD, type: 'thread.background.updated', payload: { tasks: tasks.filter((one) => one.taskId !== frame.taskId) } })
      } else if (frame?.type === 'stopAll') {
        emit({ threadId: THREAD, type: 'thread.background.updated', payload: { tasks: [] } })
      } else if (home && (frame?.type === 'revert' || frame?.type === 'diff')) {
        fail('badFrame', `a home chat has no ${frame.type}: it has no worktree`)
      } else if (frame?.type === 'revert' && typeof frame.turn === 'number') {
        if (running.has(THREAD)) return fail('busy', elsewhere)
        say({ threadId: THREAD, type: 'thread.reverted', payload: { turn: frame.turn } })
      } else if (frame?.type === 'diff') {
        // The scenario `difffails` is git failing to read the branch, which chat.rs sends as `diff`.
        if (state.diffFails) return fail('diff', 'git could not read the branch diff: fatal: bad revision HEAD')
        say({ ...BRANCH_DIFF, threadId: THREAD })
      } else if (frame?.type === 'answer') {
        fail('badFrame', 'no turn is running, so nothing is waiting')
      } else {
        fail('badFrame', 'a frame is a turn, an answer, a cancel, a revert, a diff, a stop or a comment')
      }
    })
  })
}

/** guest.rs's socket (Y-842): the lease's thread, replayed as far as the permission request,
 *  which only the owner answers. It takes a ping, a comment and a turn and no other frame, as
 *  chat.rs's `Watcher` does (Y-843), and a socket with no lease is refused before the upgrade.
 *  The replay's turn still runs, so the driving guest's turn is queued. */
function watch(state, request, socket, head) {
  if (!state.guestLease) {
    socket.end(`HTTP/1.1 403 Forbidden\r\ncontent-type: text/plain\r\nconnection: close\r\n\r\n${NO_GUEST_LEASE}`)
    return
  }
  const delta = ([streamKind, text], itemId) => ({ threadId: THREAD, type: 'content.delta', payload: { streamKind, delta: text, itemId } })
  const turn = contract.chatEvents.filter((one) => one.type !== 'thread.started')
  const asked = turn.findIndex((one) => one.type === 'request.opened') + 1
  sockets.handleUpgrade(request, socket, head, (ws) => {
    const say = (frame) => ws.send(JSON.stringify(frame), { binary: false })
    const open = (state.guestSockets ??= new Set())
    open.add(ws)
    ws.on('close', () => open.delete(ws))
    say({ threadId: THREAD, type: 'thread.started', payload: { thread: THREAD, harness: 'claude' } })
    HISTORY.forEach((one, index) => say(delta(one, `history:${index}`)))
    say(delta(['user_text', 'Run the core tests'], 'user:G1:1'))
    turn.slice(0, asked).forEach((one, index) => say({ ...one, threadId: THREAD, cursor: `G1:${index + 1}:0` }))
    say({ type: 'queue', threadId: THREAD, texts: state.guestQueue ?? [] })
    shared(state, say)
    ws.on('message', (data, binary) => {
      let frame = null
      try {
        frame = binary ? null : JSON.parse(data.toString())
      } catch {}
      if (frame?.type === 'ping') {
        say({ type: 'pong' })
      } else if (frame?.type === 'comment' && typeof frame.text === 'string') {
        comment(state, GUEST, frame.text)
      } else if (frame?.type === 'turn' && typeof frame.text === 'string') {
        if (state.driver !== GUEST) return say({ type: 'error', kind: 'notDriver', said: 'the owner has the controls' })
        const queued = (state.guestQueue ??= [])
        queued.push(guestSaid(frame.text))
        everySocket(state, { type: 'queue', threadId: THREAD, texts: queued })
      }
    })
  })
}

server.on('upgrade', (request, socket, head) => {
  const { state, url } = select(request)
  if (state.down) {
    socket.end('HTTP/1.1 502 Bad Gateway\r\nconnection: close\r\n\r\n')
    return
  }
  if (url.pathname === '/api/guest/chat') {
    watch(state, request, socket, head)
    return
  }
  const workspace = url.pathname.match(/^\/api\/workspaces\/([^/]+)\/terminal$/)
  const session = url.pathname.match(/^\/api\/machines\/([^/]+)\/sessions\/([^/]+)\/terminal$/)
  const step = url.pathname.match(/^\/api\/machines\/([^/]+)\/install\/(\d+)\/terminal$/)
  const owner = url.pathname.match(/^\/api\/machines\/([^/]+)\/owner\/terminal$/)
  const chat = url.pathname.match(/^\/api\/workspaces\/([^/]+)\/chat$/)
  const homeChat = url.pathname.match(/^\/api\/machines\/([^/]+)\/chat$/)
  if (homeChat) {
    converse(
      state,
      request,
      socket,
      head,
      decodeURIComponent(homeChat[1]),
      url.searchParams.get('thread'),
      url.searchParams.get('after'),
      true,
    )
    return
  }
  if (chat) {
    converse(
      state,
      request,
      socket,
      head,
      decodeURIComponent(chat[1]),
      url.searchParams.get('thread'),
      url.searchParams.get('after'),
    )
    return
  }
  if (owner) {
    ownerShell(state, request, socket, head, decodeURIComponent(owner[1]), url.searchParams.get('as') ?? '')
    return
  }
  if (step) {
    oneOff(state, request, socket, head, decodeURIComponent(step[1]), Number(step[2]), Number(url.searchParams.get('at')))
    return
  }
  if (!workspace && !session) {
    socket.destroy()
    return
  }
  if (state.refuse) {
    socket.end(
      `HTTP/1.1 ${state.refuse.status} Refused\r\ncontent-type: text/plain\r\nconnection: close\r\n\r\n${state.refuse.text}`,
    )
    return
  }
  const refusal = workspace
    ? findWorkspace(state, decodeURIComponent(workspace[1]))
      ? null
      : notFound(decodeURIComponent(workspace[1]))
    : decodeURIComponent(session[2]).startsWith('yantra-term-') ||
        sessionsOf(state, decodeURIComponent(session[1]))?.sessions?.some(
          (t) => t.name === decodeURIComponent(session[2]),
        )
      ? null
      : `tmux: can't find session: =${decodeURIComponent(session[2])}`
  const flaked = flakes(state, url.pathname)
    ? 'ssh: connect to host port 22: Connection reset by peer'
    : null

  sockets.handleUpgrade(request, socket, head, (ws) => {
    let sized = false
    ws.on('message', (data, binary) => {
      if (!sized) {
        // terminal.rs: bytes before a terminal exists go nowhere, quietly.
        if (binary) return
        let size
        try {
          size = JSON.parse(data.toString())
        } catch {
          size = null
        }
        if (!size || typeof size.rows !== 'number' || typeof size.cols !== 'number' || typeof size.term !== 'string') {
          ws.send('a terminal opens with {"rows":…,"cols":…,"term":…}', { binary: false })
          ws.close()
          return
        }
        sized = true
        if (refusal || flaked) {
          ws.send(refusal ?? flaked, { binary: false })
          ws.close()
          return
        }
        const name = session ? decodeURIComponent(session[2]) : ''
        const shown = name.startsWith('clone-') ? CLONE_PROGRESS : name.startsWith('yantra-term-') ? SHELL : trustPrompt(size.cols)
        ws.send(Buffer.from(shown), {
          binary: true,
        })
        return
      }
      if (binary) ws.send(data, { binary: true })
    })
  })
})

server.listen(PORT, '127.0.0.1', () => {
  console.log(`fixture listening on http://127.0.0.1:${PORT} scenario=${DEFAULT}`)
})
