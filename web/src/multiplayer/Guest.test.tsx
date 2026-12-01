/**
 * The guest page through each state (Y-842, ADR-0048 decisions 2 to 4),
 * against a fake daemon and a fake socket. The refusal texts are `guest.rs`'s.
 */
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import App from '@/App'
import { answer } from '@/test/daemon'
import { Guest } from './Guest'
import { BEAT_EVERY, troubleOf } from './useWatch'

const CODE = 'fedcba9876543210fedcba9876543210'
const TITLE = 'Fix the flaky test'
const NO_LINK = 'this guest link is not open: ask the owner for a new one'
const FULL = 'five guests already watch this session: ask the owner to end a visit'
const NO_PERSON = 'Tailscale names no person for this device, so it cannot be a guest'
const NO_LEASE = 'no guest visit is live for this device: ask the owner for a new link'
const UNASKED = 'could not establish who is calling: tailscale is not running'

class FakeSocket {
  static CONNECTING = 0
  static OPEN = 1
  static CLOSING = 2
  static CLOSED = 3
  static all: FakeSocket[] = []
  readyState = 0
  sent: string[] = []
  onopen: (() => void) | null = null
  onmessage: ((message: { data: unknown }) => void) | null = null
  onclose: ((closed: { wasClean: boolean }) => void) | null = null
  onerror: (() => void) | null = null
  url: string
  constructor(url: string) {
    this.url = url
    FakeSocket.all.push(this)
  }
  send(data: string) {
    this.sent.push(data)
    // A live daemon answers each ping, or the client takes the socket for dead.
    if (data === '{"type":"ping"}') this.say({ type: 'pong' })
  }
  close() {
    this.readyState = 3
  }
  open() {
    this.readyState = 1
    this.onopen?.()
  }
  say(frame: object) {
    this.onmessage?.({ data: JSON.stringify(frame) })
  }
  /** The daemon's end, clean when it sent a close frame. */
  end(wasClean: boolean) {
    this.readyState = 3
    this.onclose?.({ wasClean })
  }
}

type Reply = [status: number, body?: unknown]
let replies: { join: Reply; visit: Reply; heartbeat: Reply }
let asked: string[]

const count = (path: string) => asked.filter((one) => one === path).length
const BEAT = 'POST /api/guest/heartbeat'
const JOIN = 'POST /api/guest/join'

beforeEach(() => {
  FakeSocket.all = []
  asked = []
  replies = { join: [204], visit: [200, { title: TITLE }], heartbeat: [204] }
  vi.stubGlobal('WebSocket', FakeSocket)
  vi.stubGlobal(
    'fetch',
    vi.fn((path: string, init?: RequestInit) => {
      asked.push(`${init?.method ?? 'GET'} ${path}`)
      const route = path.split('/').pop() as keyof typeof replies
      const reply = replies[route]
      return reply ? Promise.resolve(answer(...reply)) : Promise.reject(new TypeError(`no route ${path}`))
    }),
  )
})

afterEach(() => {
  vi.unstubAllGlobals()
  vi.useRealTimers()
  window.history.replaceState({}, '', '/')
})

const thread = { threadId: 'a', type: 'thread.started', payload: { thread: 'a', harness: 'claude' } }
const said = (streamKind: string, delta: string, itemId: string) => ({
  threadId: 'a',
  type: 'content.delta',
  payload: { streamKind, delta, itemId },
})
const turnStarted = { threadId: 'a', cursor: '7:10:0', type: 'turn.started' }
const request = {
  threadId: 'a',
  cursor: '7:20:0',
  type: 'request.opened',
  payload: {
    requestId: 'r1',
    requestType: 'exec_command_approval',
    title: 'cargo test -p yantra-core',
    detail: 'Run the core tests',
    options: [
      { optionId: 'allow', label: 'Allow', decision: 'accept' },
      { optionId: 'deny', label: 'Deny', decision: 'decline' },
    ],
  },
}

/** The page past the join, with its socket open. */
async function watching() {
  render(<Guest code={CODE} />)
  await screen.findByRole('heading', { level: 1, name: TITLE })
  await waitFor(() => expect(FakeSocket.all).toHaveLength(1))
  const socket = FakeSocket.all[0]!
  act(() => socket.open())
  return socket
}

const says = (socket: FakeSocket, ...frames: object[]) => act(() => frames.forEach((frame) => socket.say(frame)))

describe('before the visit', () => {
  it('opens the link, shows the title and streams the timeline', async () => {
    render(<Guest code={CODE} />)
    expect(screen.getByRole('heading', { level: 1, name: 'Opening the session' })).toBeTruthy()
    expect(screen.getByRole('main').getAttribute('aria-busy')).toBe('true')

    await screen.findByRole('heading', { level: 1, name: TITLE })
    expect(asked).toEqual([JOIN, 'GET /api/guest/visit'])
    await waitFor(() => expect(FakeSocket.all).toHaveLength(1))
    const socket = FakeSocket.all[0]!
    expect(socket.url).toMatch(/\/api\/guest\/chat$/)
    expect(screen.getByText('Connecting')).toBeTruthy()
    act(() => socket.open())
    expect(screen.getByText('Live')).toBeTruthy()
    expect(screen.getByRole('status').textContent).toContain('Nothing asked yet')

    says(socket, thread, said('user_text', 'Is the core crate green?', 'history:0'), said('assistant_text', 'Yes, 326 tests pass.', 'history:1'))
    const talk = screen.getByRole('region', { name: 'Conversation' })
    expect(within(talk).getByText('Is the core crate green?')).toBeTruthy()
    expect(within(talk).getByText('Yes, 326 tests pass.')).toBeTruthy()
    // The prompts are the owner's, so the one label says "Owner" and no message says "you".
    expect(within(talk).getByText('Owner')).toBeTruthy()
    expect(within(talk).queryByText('you')).toBeNull()
    expect(within(talk).queryByText('Claude')).toBeNull()
    expect(screen.getByRole('status').textContent).toContain('No turn is running')
  })

  it('shows a session with no title under a plain name', async () => {
    replies.visit = [200, { title: null }]
    render(<Guest code={CODE} />)
    expect(await screen.findByRole('heading', { level: 1, name: 'Shared session' })).toBeTruthy()
  })

  it('watches again after a reload, when the code is spent and the lease lives', async () => {
    replies.join = [403, NO_LINK]
    render(<Guest code={CODE} />)
    expect(await screen.findByRole('heading', { level: 1, name: TITLE })).toBeTruthy()
  })

  it.each([
    ['a spent link', { join: [403, NO_LINK], visit: [403, NO_LEASE] }, 'This link is not open', false],
    ['a full session', { join: [403, FULL] }, 'The session is full', true],
    ['a device with no person', { join: [403, NO_PERSON] }, 'This device cannot be a guest', false],
    ['a tailnet that cannot answer', { join: [503, UNASKED] }, 'The visit could not be checked', true],
    ['a hub that does not answer', { join: [502, ''] }, 'The hub did not answer', true],
    ['an owner who ended it at once', { visit: [403, NO_LEASE] }, 'The visit ended', false],
  ] as const)('stops at %s', async (_, answered, title, again) => {
    Object.assign(replies, answered)
    render(<Guest code={CODE} />)
    expect(await screen.findByRole('heading', { level: 1, name: title })).toBeTruthy()
    expect(FakeSocket.all).toHaveLength(0)
    expect(screen.queryAllByRole('button', { name: 'Try again' })).toHaveLength(again ? 1 : 0)
    // The daemon's own words are for the page, not for the guest.
    for (const [, body] of Object.values(answered)) {
      if (typeof body === 'string' && body !== '') expect(document.body.textContent).not.toContain(body)
    }
  })

  it('tries the same link again from a full session', async () => {
    replies.join = [403, FULL]
    render(<Guest code={CODE} />)
    await screen.findByRole('heading', { level: 1, name: 'The session is full' })

    replies.join = [204]
    fireEvent.click(screen.getByRole('button', { name: 'Try again' }))
    expect(await screen.findByRole('heading', { level: 1, name: TITLE })).toBeTruthy()
    expect(count(JOIN)).toBe(2)
  })
})

describe('the timeline is read-only', () => {
  it('draws a request as a card with no answer', async () => {
    const socket = await watching()
    says(socket, thread, said('user_text', 'run the tests', 'user:7:1'), turnStarted)
    expect(screen.getByRole('status').textContent).toContain('The agent is working')

    says(socket, request)
    expect(screen.getByRole('status').textContent).toContain('The agent waits for the owner')
    const card = screen.getByRole('region', { name: 'Waiting for the owner' })
    expect(card.textContent).toContain('Claude wants to run a command')
    expect(card.textContent).toContain('cargo test -p yantra-core')
    expect(card.textContent).toContain('Only the owner can answer.')
    expect(within(card).queryAllByRole('button')).toHaveLength(0)
    for (const name of [/approve/i, /allow/i, /decline/i, /deny/i, /stop/i, /send/i, /revert/i]) {
      expect(screen.queryByRole('button', { name })).toBeNull()
    }
    expect(screen.queryByRole('textbox')).toBeNull()
    expect(screen.queryByRole('navigation')).toBeNull()
    expect(screen.queryByRole('link')).toBeNull()

    says(socket, { threadId: 'a', type: 'request.resolved', payload: { requestId: 'r1', decision: 'accept' } })
    expect(screen.queryByRole('region', { name: 'Waiting for the owner' })).toBeNull()
    // The page sent nothing but what the socket's own heartbeat sends.
    expect(socket.sent.filter((frame) => frame !== '{"type":"ping"}')).toEqual([])
  })

  it('folds the work, names the changed files, and offers no diff and no revert', async () => {
    const socket = await watching()
    const diff = 'diff --git a/src/lease.rs b/src/lease.rs\n--- a/src/lease.rs\n+++ b/src/lease.rs\n@@ -1 +1 @@\n-a\n+b\n'
    says(
      socket,
      thread,
      turnStarted,
      { threadId: 'a', cursor: '7:30:0', type: 'item.started', payload: { itemId: 't1', itemType: 'command_execution', status: 'inProgress', title: 'sudo systemctl restart yantrad' } },
      { threadId: 'a', cursor: '7:40:0', type: 'item.completed', payload: { itemId: 't1', status: 'completed' } },
      said('assistant_text', 'Done.', 'a1'),
      { threadId: 'a', cursor: '7:50:0', type: 'turn.completed', payload: { state: 'cancelled', durationMs: 7000 } },
      { threadId: 'a', type: 'turn.diff.updated', payload: { turn: 1, unifiedDiff: diff, truncated: false } },
    )
    expect(screen.getByRole('button', { name: /Stopped after 7s/ })).toBeTruthy()
    expect(screen.queryByText(/You stopped/)).toBeNull()
    expect(screen.getByRole('status').textContent).toContain('The owner stopped the turn')
    // A sudo command offers the owner a terminal, and a guest none.
    fireEvent.click(screen.getByRole('button', { name: /Stopped after 7s/ }))
    expect(screen.getByText('sudo systemctl restart yantrad')).toBeTruthy()
    expect(screen.queryByRole('button', { name: /owner/i })).toBeNull()

    const changed = screen.getByRole('article', { name: 'What turn 1 changed' })
    fireEvent.click(within(changed).getByRole('button', { name: /Files/ }))
    expect(within(changed).getByRole('list', { name: 'Changed files' }).textContent).toContain('src/lease.rs')
    expect(within(changed).getAllByRole('button')).toHaveLength(1)
  })

  it('draws no machine, account or command from a frame that names them', async () => {
    const socket = await watching()
    says(
      socket,
      thread,
      turnStarted,
      { threadId: 'a', cursor: '7:60:0', type: 'turn.completed', payload: { state: 'failed', message: 'ssh: connect to host cachyos-g14 port 22' } },
      { type: 'error', kind: 'notLoggedIn', said: 'Not logged in on cachyos-g14', harness: 'claude', machine: 'cachyos-g14', account: 'karigar', command: 'sudo -iu karigar claude' },
      { type: 'error', kind: 'checkpoint', said: 'git on cachyos-g14 refused' },
    )
    expect(screen.getByRole('status').textContent).toContain('The last turn failed')
    for (const theirs of ['cachyos-g14', 'karigar', 'sudo', 'ssh']) {
      expect(document.body.textContent).not.toContain(theirs)
    }
    expect(screen.queryByRole('alert')).toBeNull()
  })
})

describe('trouble on the socket', () => {
  it('says the session was removed', async () => {
    const socket = await watching()
    says(socket, { type: 'error', kind: 'unknownThread', said: 'this session is gone' })
    expect(screen.getByText('This session was removed')).toBeTruthy()
    expect(screen.getByText('Closed')).toBeTruthy()
  })

  it('says the session cannot be reached, until the daemon attaches it again', async () => {
    const socket = await watching()
    says(socket, { type: 'error', kind: 'unreachable', said: 'the session cannot be reached now' })
    act(() => socket.end(true))
    expect(screen.getByRole('status').textContent).toContain('The session cannot be reached now. This page tries again.')
    expect(screen.getByText('Connecting')).toBeTruthy()

    // The page does try again: the next socket opens after the first pause.
    await waitFor(() => expect(FakeSocket.all).toHaveLength(2), { timeout: 3000 })
    const next = FakeSocket.all[1]!
    act(() => next.open())
    expect(screen.getByText('Connecting')).toBeTruthy()
    says(next, thread)
    expect(screen.getByRole('status').textContent).toContain('Nothing asked yet')
    expect(screen.getByText('Live')).toBeTruthy()
  })

  it('keeps the timeline status when a failed turn says unreachable and the socket stays open', async () => {
    const socket = await watching()
    says(
      socket,
      thread,
      turnStarted,
      { threadId: 'a', cursor: '7:60:0', type: 'turn.completed', payload: { state: 'failed' } },
      { type: 'error', kind: 'unreachable', said: 'the agent is not logged in, and only the owner can log it in' },
    )
    expect(screen.getByRole('status').textContent).toContain('The last turn failed')
    expect(screen.getByText('Live')).toBeTruthy()

    says(socket, { ...turnStarted, cursor: '7:70:0' })
    expect(screen.getByRole('status').textContent).toContain('The agent is working')
    // A network drop after that turn began is not the daemon's refusal.
    act(() => socket.end(false))
    expect(screen.getByText('Connecting')).toBeTruthy()
    expect(screen.getByRole('status').textContent).toContain('The agent is working')
  })

  it('offers another try when the socket is refused and the lease lives', async () => {
    render(<Guest code={CODE} />)
    await screen.findByRole('heading', { level: 1, name: TITLE })
    await waitFor(() => expect(FakeSocket.all).toHaveLength(1))
    act(() => FakeSocket.all[0]!.end(false))
    expect(await screen.findByText('The session did not open')).toBeTruthy()
    expect(count(BEAT)).toBe(1)

    fireEvent.click(screen.getByRole('button', { name: 'Try again' }))
    await waitFor(() => expect(FakeSocket.all).toHaveLength(2))
    expect(screen.queryByText('The session did not open')).toBeNull()
  })

  it('shows the ended screen when the socket is refused because the lease is over', async () => {
    render(<Guest code={CODE} />)
    await screen.findByRole('heading', { level: 1, name: TITLE })
    await waitFor(() => expect(FakeSocket.all).toHaveLength(1))
    replies.heartbeat = [403, NO_LEASE]
    act(() => FakeSocket.all[0]!.end(false))
    expect(await screen.findByRole('heading', { level: 1, name: 'The visit ended' })).toBeTruthy()
  })

  it.each([
    ['refused', 'refused'],
    ['unknownThread', 'gone'],
    ['unreachable', 'unreachable'],
    ['notLoggedIn', null],
    ['busy', null],
    ['badFrame', null],
    ['checkpoint', null],
    ['diff', null],
    ['stopTask', null],
    ['turnFailed', null],
  ] as const)('reads a %s error as %s', (kind, trouble) => {
    expect(troubleOf(kind)).toBe(trouble)
  })
})

describe('the heartbeat', () => {
  let visibility: 'visible' | 'hidden'
  const show = (state: 'visible' | 'hidden') => {
    visibility = state
    document.dispatchEvent(new Event('visibilitychange'))
  }
  const tick = (ms: number) => act(() => vi.advanceTimersByTimeAsync(ms))

  /** The watching page under fake timers. */
  async function watchingOnAClock() {
    vi.useFakeTimers()
    visibility = 'visible'
    Object.defineProperty(document, 'visibilityState', { configurable: true, get: () => visibility })
    render(<Guest code={CODE} />)
    await tick(1)
    expect(screen.getByRole('heading', { level: 1, name: TITLE })).toBeTruthy()
    // The socket opens one timer after the page mounts it.
    await tick(1)
    const socket = FakeSocket.all[0]!
    act(() => socket.open())
    return socket
  }

  it('beats every 60 s, and not before', async () => {
    await watchingOnAClock()
    await tick(BEAT_EVERY - 3)
    expect(count(BEAT)).toBe(0)
    await tick(3)
    expect(count(BEAT)).toBe(1)
    await tick(2 * BEAT_EVERY)
    expect(count(BEAT)).toBe(3)
  })

  it('beats at once when the page is shown again or the network comes back', async () => {
    await watchingOnAClock()
    await act(async () => show('hidden'))
    expect(count(BEAT)).toBe(0)
    await act(async () => show('visible'))
    expect(count(BEAT)).toBe(1)
    await act(async () => void window.dispatchEvent(new Event('online')))
    expect(count(BEAT)).toBe(2)
  })

  it('beats at once when the socket drops, and stays when the lease lives', async () => {
    const socket = await watchingOnAClock()
    await act(async () => socket.end(false))
    expect(count(BEAT)).toBe(1)
    expect(screen.getByText('Connecting')).toBeTruthy()
    expect(screen.getByRole('heading', { level: 1, name: TITLE })).toBeTruthy()
  })

  it('shows the ended screen and closes the socket when a beat is 403', async () => {
    const socket = await watchingOnAClock()
    replies.heartbeat = [403, NO_LEASE]
    // The daemon closes a socket whose lease ended, with a close frame.
    await act(async () => socket.end(true))
    expect(screen.getByRole('heading', { level: 1, name: 'The visit ended' })).toBeTruthy()
    expect(screen.queryByRole('region', { name: 'Conversation' })).toBeNull()

    // No reopen and no more beats: the page is done.
    await tick(5 * BEAT_EVERY)
    expect(FakeSocket.all).toHaveLength(1)
    expect(count(BEAT)).toBe(1)
  })

  it('shows why when a beat says the device is no person any more', async () => {
    await watchingOnAClock()
    replies.heartbeat = [403, NO_PERSON]
    await tick(BEAT_EVERY)
    expect(screen.getByRole('heading', { level: 1, name: 'This device cannot be a guest' })).toBeTruthy()
    expect(FakeSocket.all[0]!.readyState).toBe(FakeSocket.CLOSED)
  })

  it('keeps watching when a beat could not be checked or got no answer', async () => {
    await watchingOnAClock()
    replies.heartbeat = [503, UNASKED]
    await tick(BEAT_EVERY)
    replies.heartbeat = [502, '']
    await tick(BEAT_EVERY)
    expect(count(BEAT)).toBe(2)
    expect(screen.getByRole('heading', { level: 1, name: TITLE })).toBeTruthy()
    expect(screen.getByText('Live')).toBeTruthy()
  })

  it('stops beating when the page goes away', async () => {
    await watchingOnAClock()
    cleanup()
    await tick(3 * BEAT_EVERY)
    expect(count(BEAT)).toBe(0)
  })
})

describe('the page at /join/<code>', () => {
  it('is the guest page with no router, and asks nothing outside /api/guest/', async () => {
    window.history.replaceState({}, '', `/join/${CODE}`)
    render(<App />)
    expect(await screen.findByRole('heading', { level: 1, name: TITLE })).toBeTruthy()
    await waitFor(() => expect(FakeSocket.all).toHaveLength(1))
    expect(FakeSocket.all[0]!.url).toMatch(/\/api\/guest\/chat$/)
    expect(asked).toEqual([JOIN, 'GET /api/guest/visit'])
    expect(screen.queryByRole('navigation')).toBeNull()
    expect(screen.queryByRole('link')).toBeNull()
  })
})
