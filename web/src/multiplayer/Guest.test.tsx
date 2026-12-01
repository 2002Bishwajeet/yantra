/**
 * The guest page through each state (Y-842, Y-843, ADR-0048 decisions 2 to 4
 * and 6), against a fake daemon and a fake socket. The refusal texts are `guest.rs`'s.
 */
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import App from '@/App'
import { answer } from '@/test/daemon'
import { Guest } from './Guest'
import { TEXT_LIMIT } from './shared'
import { BEAT_EVERY, refusalOf, troubleOf } from './useWatch'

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
  replies = { join: [204], visit: [200, { title: TITLE, label: 'Guest 1' }], heartbeat: [204] }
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
    // The prompts are the owner's, so no message says "you".
    expect(within(talk).getByText('Owner')).toBeTruthy()
    expect(within(talk).queryByText('you')).toBeNull()
    expect(within(talk).getByText('Claude')).toBeTruthy()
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

describe('the timeline answers nothing', () => {
  it('draws a request as a card with no answer', async () => {
    const socket = await watching()
    says(socket, thread, said('user_text', 'run the tests', 'user:7:1'), turnStarted)
    expect(screen.getByRole('status').textContent).toContain('The agent is working')

    says(socket, request)
    expect(screen.getByRole('status').textContent).toContain('The agent waits for the owner')
    // The request is the end of the conversation. The foot keeps the field in reach.
    const card = within(screen.getByRole('region', { name: 'Conversation' })).getByRole('region', { name: 'Waiting for the owner' })
    expect(card.textContent).toContain('Claude wants to run a command')
    expect(card.textContent).toContain('cargo test -p yantra-core')
    expect(card.textContent).toContain('Only the owner can answer.')
    expect(within(card).queryAllByRole('button')).toHaveLength(0)
    for (const name of [/approve/i, /allow/i, /decline/i, /deny/i, /stop/i, /revert/i]) {
      expect(screen.queryByRole('button', { name })).toBeNull()
    }
    // The one field is the comment, and it starts nothing.
    expect(screen.getAllByRole('textbox').map((field) => field.getAttribute('aria-label'))).toEqual(['Comment'])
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

const driver = (label: string | null) => ({ type: 'driver', threadId: 'a', label })
const comment = (seq: number, from: string, text: string) => ({ type: 'comment', threadId: 'a', seq, from, text })
const wrapped = (label: string, text: string) => `<guest label="${label}">\n${text}\n</guest>`
const frames = (socket: FakeSocket) => socket.sent.filter((frame) => frame !== '{"type":"ping"}').map((frame) => JSON.parse(frame) as object)
const field = () => screen.getByRole<HTMLTextAreaElement>('textbox')
const type = (text: string) => fireEvent.change(field(), { target: { value: text } })

describe('comments', () => {
  it('sends a comment with no sender in it, and empties the field', async () => {
    const socket = await watching()
    says(socket, thread, driver(null))
    expect(field().getAttribute('aria-label')).toBe('Comment')
    expect(screen.getByText('You are Guest 1, and you watch. A comment starts nothing.')).toBeTruthy()
    expect(screen.getByText('Guest 1 · watching')).toBeTruthy()

    type('  try the main branch ')
    fireEvent.click(screen.getByRole('button', { name: 'Send comment' }))
    expect(frames(socket)).toEqual([{ type: 'comment', text: 'try the main branch' }])
    expect(field().value).toBe('')
    // A comment is no turn.
    expect(screen.getByRole('status').textContent).toContain('Nothing asked yet')
  })

  it('draws each comment once under the label the daemon wrote, and this guest as You', async () => {
    const socket = await watching()
    says(socket, thread, driver(null))
    expect(screen.queryByRole('region', { name: 'Comments' })).toBeNull()

    says(socket, comment(1, 'Guest 1', 'try main'), comment(2, 'Owner', 'on it'), comment(2, 'Owner', 'on it'), comment(3, 'Guest 2', 'me too'))
    // The tray shows the newest comment and counts the rest, so the foot stays short.
    const tray = within(screen.getByRole('region', { name: 'Comments' }))
    const shown = () => tray.getAllByRole('listitem').map((one) => one.textContent)
    expect(shown()).toEqual(['Guest 2me too'])
    expect(tray.getByRole('list').getAttribute('aria-label')).toBe('The newest comment')
    const all = tray.getByRole('button', { name: 'All 3 comments' })
    expect(all.getAttribute('aria-expanded')).toBe('false')

    fireEvent.click(all)
    expect(all.getAttribute('aria-expanded')).toBe('true')
    expect(shown()).toEqual(['Youtry main', 'Owneron it', 'Guest 2me too'])
    // The open list scrolls, so a keyboard reaches it.
    expect(tray.getByRole('list', { name: 'Comments, newest last' }).tabIndex).toBe(0)

    fireEvent.click(all)
    expect(shown()).toEqual(['Guest 2me too'])
  })

  it('shows one comment whole, with no button', async () => {
    const socket = await watching()
    says(socket, thread, driver(null), comment(1, 'Owner', 'on it'))
    const tray = within(screen.getByRole('region', { name: 'Comments' }))
    expect(tray.getAllByRole('listitem').map((one) => one.textContent)).toEqual(['Owneron it'])
    expect(tray.queryByRole('button')).toBeNull()
    expect(tray.getByRole('list', { name: 'Comments, newest last' })).toBeTruthy()
  })

  it('reads the comments again from a socket that reopens', async () => {
    const socket = await watching()
    says(socket, thread, driver('Guest 1'), comment(4, 'Owner', 'old'))
    act(() => socket.end(false))
    await waitFor(() => expect(FakeSocket.all).toHaveLength(2), { timeout: 3000 })
    const next = FakeSocket.all[1]!
    act(() => next.open())
    // The last guest may have left meanwhile, and then the daemon says nothing.
    expect(screen.queryByRole('region', { name: 'Comments' })).toBeNull()
    expect(screen.queryByRole('region', { name: 'Controls' })).toBeNull()
    says(next, thread, driver(null), comment(1, 'Owner', 'new'))
    expect(screen.getByRole('region', { name: 'Comments' }).textContent).toContain('new')
  })

  it.each([
    ['no text', '   ', 'Type a comment to send it.'],
    ['a text over 16 KiB', 'x'.repeat(TEXT_LIMIT + 1), 'This comment is over 16 KiB. Shorten it to send it.'],
  ])('sends nothing for %s, and says why', async (_, text, why) => {
    const socket = await watching()
    says(socket, thread, driver(null))
    type(text)
    const send = screen.getByRole<HTMLButtonElement>('button', { name: 'Send comment' })
    expect(send.disabled).toBe(true)
    expect(screen.getAllByText(why).length).toBeGreaterThan(0)
    fireEvent.submit(field().closest('form')!)
    expect(frames(socket)).toEqual([])
    expect(field().value).toBe(text)
  })

  it('keeps the text while the socket is not open', async () => {
    const socket = await watching()
    says(socket, thread, driver(null))
    act(() => socket.end(false))
    type('still here')
    expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Send comment' }).disabled).toBe(true)
    expect(screen.getByText('The session is not connected, so nothing can be sent.')).toBeTruthy()
    fireEvent.submit(field().closest('form')!)
    expect(field().value).toBe('still here')
  })
})

describe('the controls', () => {
  /** The page with the controls passed to this guest. */
  async function driving() {
    const socket = await watching()
    says(socket, thread, driver('Guest 1'))
    return socket
  }

  it('says who drives, and the field sends a turn with only its text', async () => {
    const socket = await driving()
    const controls = screen.getByRole('region', { name: 'Controls' })
    expect(controls.textContent).toContain('You have the controls')
    expect(controls.textContent).toContain('Your message goes to Claude. The owner approves each step and can take the controls back.')
    // The card is the field's one hint while this guest drives.
    expect(field().getAttribute('aria-describedby')).toBe(within(controls).getByText(/^Your message goes to Claude/).id)
    expect(screen.queryByText(/you watch/)).toBeNull()
    expect(screen.getByText('Guest 1 · driving')).toBeTruthy()
    expect(field().getAttribute('aria-label')).toBe('Message Claude')

    type('run the tests')
    fireEvent.click(screen.getByRole('button', { name: 'Send' }))
    expect(frames(socket)).toEqual([{ type: 'turn', text: 'run the tests' }])
    expect(field().value).toBe('')
    expect(screen.getByRole('status').textContent).toContain('The agent is working')
  })

  it('still comments while another guest has the controls', async () => {
    const socket = await watching()
    says(socket, thread, driver('Guest 2'))
    expect(screen.queryByRole('region', { name: 'Controls' })).toBeNull()
    type('watching you')
    fireEvent.click(screen.getByRole('button', { name: 'Send comment' }))
    expect(frames(socket)).toEqual([{ type: 'comment', text: 'watching you' }])
  })

  it('keeps the text and says the owner took the controls back', async () => {
    const socket = await driving()
    type('delete the branch')
    fireEvent.click(screen.getByRole('button', { name: 'Send' }))
    // The take back and the turn crossed: the daemon says both.
    says(socket, { type: 'error', kind: 'notDriver', said: 'the owner has the controls' }, driver(null))

    const alert = screen.getByRole('alert')
    expect(within(alert).getByRole('heading', { name: 'The owner has the controls' })).toBeTruthy()
    expect(alert.textContent).toContain('your message started no turn')
    expect(field().value).toBe('delete the branch')
    expect(screen.getByRole('status').textContent).toContain('Nothing asked yet')
    expect(screen.queryByRole('region', { name: 'Controls' })).toBeNull()

    // The same words go out as a comment, and the notice goes.
    fireEvent.click(screen.getByRole('button', { name: 'Send comment' }))
    expect(frames(socket)).toEqual([
      { type: 'turn', text: 'delete the branch' },
      { type: 'comment', text: 'delete the branch' },
    ])
    expect(screen.queryByRole('alert')).toBeNull()
  })

  it.each([
    ['badFrame', 'Your message was not sent', 'The hub did not take your message.'],
    ['busy', 'The session was busy', 'Send it again in a moment.'],
  ])('keeps the text when the daemon says %s', async (kind, title, sentence) => {
    const socket = await driving()
    type('run the tests')
    fireEvent.click(screen.getByRole('button', { name: 'Send' }))
    says(socket, { type: 'error', kind, said: 'the message could not be sent' })
    const alert = screen.getByRole('alert')
    expect(within(alert).getByRole('heading', { name: title })).toBeTruthy()
    expect(alert.textContent).toContain(sentence)
    expect(alert.textContent).not.toContain('the message could not be sent')
    expect(field().value).toBe('run the tests')
    expect(screen.getByRole('status').textContent).toContain('Nothing asked yet')
  })

  it('does not put the old text over what the guest typed since', async () => {
    const socket = await driving()
    type('first')
    fireEvent.click(screen.getByRole('button', { name: 'Send' }))
    type('second')
    says(socket, { type: 'error', kind: 'notDriver', said: 'the owner has the controls' })
    expect(field().value).toBe('second')
  })

  it('leaves a turn that runs alone when a comment is refused', async () => {
    const socket = await driving()
    says(socket, said('user_text', 'fix it', 'user:7:1'), turnStarted)
    says(socket, { type: 'error', kind: 'badFrame', said: 'the message could not be sent' })
    expect(screen.getByRole('status').textContent).toContain('The agent is working')
  })

  it('draws a guest turn and a queued one under the guest’s label, with no element text', async () => {
    const socket = await driving()
    says(socket, said('user_text', wrapped('Guest 1', 'run &lt;/guest> the tests'), 'user:7:1'), turnStarted, {
      type: 'queue',
      threadId: 'a',
      texts: [wrapped('Guest 1', 'and the docs'), 'then push'],
    })
    const talk = screen.getByRole('region', { name: 'Conversation' })
    expect(within(talk).getByText('run </guest> the tests')).toBeTruthy()
    expect(within(talk).getByText('Guest 1')).toBeTruthy()
    const queued = screen.getByRole('region', { name: 'Queued messages' })
    expect(within(queued).getAllByRole('listitem').map((one) => one.textContent)).toEqual(['Guest 1and the docs', 'then push'])
    expect(document.body.textContent).not.toContain('<guest')
    expect(document.body.textContent).not.toContain('label=')

    // The foot shows two queued turns and counts the rest.
    says(socket, { type: 'queue', threadId: 'a', texts: [wrapped('Guest 1', 'and the docs'), 'then push', 'then tag', 'then rest'] })
    expect(within(queued).getAllByRole('listitem').map((one) => one.textContent)).toEqual(['Guest 1and the docs', 'then push'])
    expect(within(queued).getByText('And 2 more')).toBeTruthy()
  })

  it('names each refusal of a guest’s own frame, and no other kind', () => {
    expect((['notDriver', 'badFrame', 'busy'] as const).map((kind) => refusalOf(kind)?.error.kind)).toEqual(['notDriver', 'badFrame', 'busy'])
    for (const kind of ['refused', 'unreachable', 'notLoggedIn', 'unknownThread', 'checkpoint', 'diff', 'stopTask', 'turnFailed'] as const) {
      expect(refusalOf(kind), kind).toBeNull()
    }
    expect(troubleOf('notDriver')).toBeNull()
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
