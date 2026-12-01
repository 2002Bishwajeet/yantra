/**
 * The chat client against a real WebSocket server. Every error path ends in a
 * typed `ChatError`, and every frame asserted here crossed a socket.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { waitFor } from '@testing-library/react'
import {
  chatAttached,
  chatBranchDiff,
  chatCheckpoints,
  chatComment,
  chatDiffFailed,
  chatDriver,
  chatEvents,
  chatFailure,
  chatFrames,
  chatNotAttached,
  chatNotDriver,
  chatNotLoggedIn,
  chatQueue,
  chatStopTaskFailed,
} from '@/contract.gen'
import { browser, daemon } from '@/screens/session/harness'
import { AttachError, ChatError, IMAGE_LIMIT, PAUSES, chatAddress, frameOf, openChat, type ChatSocket } from './chat'
import type { ChatBranchDiff, ChatComment, ChatDriver, ChatQueue, ThreadEvent } from './thread'

const settled = <T,>(check: () => T) => waitFor(check, { timeout: 5_000 })

let server: Awaited<ReturnType<typeof daemon>>

const sockets: ChatSocket[] = []

/** A socket that reopens 10 ms after each drop, for as long as the page is visible. */
function connect(url: string | ((after?: string) => string) = chatAddress({ kind: 'workspace', workspace: 'yantra-web' }), pauses: number[] = [10]) {
  const events: ThreadEvent[] = []
  const errors: ChatError[] = []
  const opened = vi.fn()
  const dropped = vi.fn()
  const restarted = vi.fn()
  const diffs: ChatBranchDiff[] = []
  const queues: ChatQueue[] = []
  const comments: ChatComment[] = []
  const drivers: ChatDriver[] = []
  const socket = openChat(typeof url === 'string' ? () => url : url, {
    onEvent: (event) => events.push(event),
    onError: (error) => errors.push(error),
    onOpen: opened,
    onDropped: dropped,
    onRestart: restarted,
    onBranchDiff: (diff) => diffs.push(diff),
    onQueue: (queue) => queues.push(queue),
    onComment: (comment) => comments.push(comment),
    onDriver: (driver) => drivers.push(driver),
    pauses,
  })
  sockets.push(socket)
  return { socket, events, errors, opened, dropped, restarted, diffs, queues, comments, drivers }
}

beforeEach(async () => {
  browser()
  server = await daemon()
  vi.stubGlobal('location', new URL(`http://127.0.0.1:${server.port}/`))
})

afterEach(async () => {
  for (const socket of sockets.splice(0)) socket.close()
  vi.unstubAllGlobals()
  await server.stop()
})

describe('the chat socket', () => {
  it('names the workspace, the thread when there is one, and the cursor after it', () => {
    expect(chatAddress({ kind: 'workspace', workspace: 'a b' })).toBe(`ws://127.0.0.1:${server.port}/api/workspaces/a%20b/chat`)
    expect(chatAddress({ kind: 'workspace', workspace: 'w' }, '1a2b3c4d')).toBe(
      `ws://127.0.0.1:${server.port}/api/workspaces/w/chat?thread=1a2b3c4d`,
    )
    expect(chatAddress({ kind: 'workspace', workspace: 'w' }, '1a2b3c4d', 'Y0a:812:0')).toBe(
      `ws://127.0.0.1:${server.port}/api/workspaces/w/chat?thread=1a2b3c4d&after=Y0a%3A812%3A0`,
    )
    expect(chatAddress({ kind: 'workspace', workspace: 'w' }, undefined, 'Y0a:812:0')).toBe(`ws://127.0.0.1:${server.port}/api/workspaces/w/chat`)
  })

  it('names the machine, with no workspace, for a home chat', () => {
    const home = { kind: 'home', machine: 'mac book' } as const
    expect(chatAddress(home)).toBe(`ws://127.0.0.1:${server.port}/api/machines/mac%20book/chat`)
    expect(chatAddress(home, '6a1b', 'Y0a:1:0')).toBe(
      `ws://127.0.0.1:${server.port}/api/machines/mac%20book/chat?thread=6a1b&after=Y0a%3A1%3A0`,
    )
  })

  it('backs off as the daemon does: 1, 2, 4, then 8 seconds', () => {
    expect(PAUSES).toEqual([1_000, 2_000, 4_000, 8_000])
  })

  it('reopens a dropped socket after the last cursor it drew', async () => {
    const at = (after?: string) => chatAddress({ kind: 'workspace', workspace: 'yantra-web' }, '1a2b3c4d', after)
    const { events, errors, opened, dropped, restarted } = connect(at, [10])
    await settled(() => expect(opened).toHaveBeenCalledTimes(1))
    const drawn = { threadId: '1a2b3c4d', cursor: 'r1:812:0', type: 'turn.started' }
    server.say(JSON.stringify(drawn))
    // A frame the daemon made carries no cursor and does not move the last one.
    server.say(JSON.stringify(chatCheckpoints[0]))
    await settled(() => expect(events).toHaveLength(2))
    server.hangUp()
    await settled(() => expect(opened).toHaveBeenCalledTimes(2))
    expect(dropped).toHaveBeenCalledTimes(1)
    expect(server.asked[1]).toBe('/api/workspaces/yantra-web/chat?thread=1a2b3c4d&after=r1%3A812%3A0')

    server.say(JSON.stringify({ ...chatEvents[0], cursor: 'r1:812:0' }))
    await settled(() => expect(events).toHaveLength(3))
    expect(restarted).not.toHaveBeenCalled()
    expect(errors).toEqual([])
  })

  it('starts over when the daemon cannot continue from the cursor', async () => {
    const at = (after?: string) => chatAddress({ kind: 'workspace', workspace: 'yantra-web' }, '1a2b3c4d', after)
    const { events, opened, restarted } = connect(at, [10])
    await settled(() => expect(opened).toHaveBeenCalledTimes(1))
    server.say(JSON.stringify({ threadId: '1a2b3c4d', cursor: 'r1:812:0', type: 'turn.started' }))
    await settled(() => expect(events).toHaveLength(1))
    server.hangUp()
    await settled(() => expect(opened).toHaveBeenCalledTimes(2))
    server.say(JSON.stringify(chatEvents[0]))
    await settled(() => expect(restarted).toHaveBeenCalledTimes(1))
    expect(events.at(-1)).toEqual(chatEvents[0])
  })

  it('starts over when a reopen has no cursor to ask after', async () => {
    const at = (after?: string) => chatAddress({ kind: 'workspace', workspace: 'yantra-web' }, '1a2b3c4d', after)
    const { events, opened, restarted } = connect(at, [10])
    await settled(() => expect(opened).toHaveBeenCalledTimes(1))
    // An idle thread's transcript carries no cursor.
    const history = {
      threadId: '1a2b3c4d',
      type: 'content.delta',
      payload: { streamKind: 'user_text', delta: 'hi', itemId: 'history:0' },
    }
    server.say(JSON.stringify(chatEvents[0]))
    server.say(JSON.stringify(history))
    await settled(() => expect(events).toHaveLength(2))
    expect(restarted).not.toHaveBeenCalled()
    server.hangUp()
    await settled(() => expect(opened).toHaveBeenCalledTimes(2))
    expect(server.asked[1]).toBe('/api/workspaces/yantra-web/chat?thread=1a2b3c4d')

    server.say(JSON.stringify(chatEvents[0]))
    await settled(() => expect(restarted).toHaveBeenCalledTimes(1))
    expect(events).toHaveLength(3)
  })

  it('does not start over on a reopen when nothing was drawn', async () => {
    const { events, opened, restarted } = connect(chatAddress({ kind: 'workspace', workspace: 'yantra-web' }), [10])
    await settled(() => expect(opened).toHaveBeenCalledTimes(1))
    server.hangUp()
    await settled(() => expect(opened).toHaveBeenCalledTimes(2))
    // The first turn on the reopened socket names the new thread.
    server.say(JSON.stringify(chatEvents[0]))
    await settled(() => expect(events).toHaveLength(1))
    expect(restarted).not.toHaveBeenCalled()
  })

  it('does not reopen a socket the page closed', async () => {
    const { socket, opened } = connect(chatAddress({ kind: 'workspace', workspace: 'yantra-web' }), [10])
    await settled(() => expect(opened).toHaveBeenCalledTimes(1))
    socket.close()
    await new Promise((done) => setTimeout(done, 100))
    expect(server.asked).toHaveLength(1)
  })

  it('sends a turn, an answer and a stop as the frames the daemon reads', async () => {
    const { socket, opened } = connect()
    expect(socket.send('too early')).toBe(false)
    await settled(() => expect(opened).toHaveBeenCalled())

    expect(socket.send('run the tests')).toBe(true)
    expect(socket.answer('r1', 'acceptAlways')).toBe(true)
    expect(socket.stop()).toBe(true)
    await settled(() => expect(server.heard).toHaveLength(3))
    expect(server.heard.map((frame) => ('text' in frame ? JSON.parse(frame.text) : null))).toEqual([
      { type: 'turn', text: 'run the tests' },
      { type: 'answer', requestId: 'r1', decision: 'acceptAlways' },
      { type: 'cancel' },
    ])
    socket.close()
  })

  it('hands every event on, in order', async () => {
    const { events, opened } = connect()
    await settled(() => expect(opened).toHaveBeenCalled())
    for (const event of chatEvents.slice(0, -1)) server.say(JSON.stringify(event))
    await settled(() => expect(events).toHaveLength(chatEvents.length - 1))
    expect(events.map((event) => event.type)).toEqual(chatEvents.slice(0, -1).map((event) => event.type))
  })

  it('reports a failed turn as turnFailed in its own words, after the event', async () => {
    const { events, errors, opened } = connect()
    await settled(() => expect(opened).toHaveBeenCalled())
    server.say(JSON.stringify(chatEvents[chatEvents.length - 1]))
    await settled(() => expect(errors).toHaveLength(1))
    expect(events).toHaveLength(1)
    expect(errors[0]?.kind).toBe('turnFailed')
    expect(errors[0]?.said).toBe('Not logged in · Please run /login')
    expect(errors[0]?.retryable).toBe(false)
    expect(errors[0]?.describe()).toBe('The agent could not finish the turn.')
  })

  it('reports a failed turn once, though each reopen sends its end again', async () => {
    const at = (after?: string) => chatAddress({ kind: 'workspace', workspace: 'yantra-web' }, '1a2b3c4d', after)
    const { events, errors, opened } = connect(at, [10])
    await settled(() => expect(opened).toHaveBeenCalledTimes(1))
    const failed = JSON.stringify(chatEvents[chatEvents.length - 1])
    server.say(failed)
    await settled(() => expect(errors).toHaveLength(1))
    server.hangUp()
    await settled(() => expect(opened).toHaveBeenCalledTimes(2))
    server.say(failed)
    await settled(() => expect(events).toHaveLength(2))
    await new Promise((done) => setTimeout(done, 100))
    expect(errors.map((error) => error.kind)).toEqual(['turnFailed'])

    server.say(JSON.stringify({ threadId: '1a2b3c4d', cursor: 'r1:900:0', type: 'turn.started' }))
    server.say(failed)
    await settled(() => expect(errors).toHaveLength(2))
    expect(errors.map((error) => error.kind)).toEqual(['turnFailed', 'turnFailed'])
  })

  it('reports a second failed turn sent from this tab, though it never started', async () => {
    const { socket, errors, opened } = connect()
    await settled(() => expect(opened).toHaveBeenCalled())
    const failed = JSON.stringify(chatEvents[chatEvents.length - 1])
    server.say(failed)
    await settled(() => expect(errors).toHaveLength(1))
    expect(socket.send('again')).toBe(true)
    server.say(failed)
    await settled(() => expect(errors).toHaveLength(2))
  })

  it.each([
    ['busy', false],
    ['badFrame', false],
    ['unreachable', true],
    ['checkpoint', false],
  ] as const)('types a %s frame from the daemon', async (kind, retryable) => {
    const { errors, opened } = connect()
    await settled(() => expect(opened).toHaveBeenCalled())
    server.say(JSON.stringify({ ...chatFailure, kind, said: `the daemon said ${kind}` }))
    await settled(() => expect(errors).toHaveLength(1))
    expect(errors[0]).toBeInstanceOf(ChatError)
    expect(errors[0]?.kind).toBe(kind)
    expect(errors[0]?.said).toBe(`the daemon said ${kind}`)
    expect(errors[0]?.retryable).toBe(retryable)
  })

  it('types a missing login with whose it is, where, and the command, and says it once', async () => {
    const { errors, opened } = connect(chatAddress({ kind: 'workspace', workspace: 'yantra-web' }, '1a2b3c4d'))
    await settled(() => expect(opened).toHaveBeenCalled())
    server.say(JSON.stringify(chatNotLoggedIn))
    server.hangUp()
    await settled(() => expect(errors).toHaveLength(1))
    await new Promise((done) => setTimeout(done, 100))
    expect(errors.map((error) => error.kind)).toEqual(['notLoggedIn'])
    expect(errors[0]?.login).toEqual({
      harness: 'opencode',
      machine: 'cachyos-g14',
      account: 'work',
      command: 'sudo -iu work opencode auth login',
    })
    expect(errors[0]?.said).toBe('the agent refused: Authentication required (-32000)')
    expect(errors[0]?.describe()).toBe('Run this on cachyos-g14 from your own account, then retry.')
    expect(errors[0]?.retryable).toBe(false)
  })

  it('says only the machine for a missing login that names no account', async () => {
    const { errors, opened } = connect(chatAddress({ kind: 'workspace', workspace: 'yantra-web' }, '1a2b3c4d'))
    await settled(() => expect(opened).toHaveBeenCalled())
    const { account: _, ...unnamed } = chatNotLoggedIn
    server.say(JSON.stringify({ ...unnamed, command: 'opencode auth login' }))
    await settled(() => expect(errors).toHaveLength(1))
    expect(errors[0]?.login).toEqual({ harness: 'opencode', machine: 'cachyos-g14', command: 'opencode auth login' })
    expect(errors[0]?.describe()).toBe('Run this on cachyos-g14, then retry.')
  })

  it('sends the harness on a turn only when it is given, the mode, and only a plan interaction', async () => {
    const { socket, opened } = connect()
    await settled(() => expect(opened).toHaveBeenCalled())
    socket.send('run the tests', 'opencode', 'auto-accept-edits', 'build')
    socket.send('and the docs', undefined, 'supervised', 'plan')
    await settled(() => expect(server.heard).toHaveLength(2))
    expect(server.heard.map((frame) => ('text' in frame ? JSON.parse(frame.text) : frame))).toEqual(
      chatFrames.slice(0, 2),
    )
  })

  it("sends Claude's model, effort and context length only when they are picked", async () => {
    const { socket, opened } = connect()
    await settled(() => expect(opened).toHaveBeenCalled())
    socket.send('and the docs', undefined, 'supervised', 'plan', null, null, null)
    socket.send('think it through', undefined, 'supervised', 'build', 'opus', 'high', 400_000)
    await settled(() => expect(server.heard).toHaveLength(2))
    expect(server.heard.map((frame) => ('text' in frame ? JSON.parse(frame.text) : frame))).toEqual(
      chatFrames.slice(1, 3),
    )
  })

  it('sends a revert with the checkpoint it names, and nothing when the socket is not open', async () => {
    const { socket, opened } = connect()
    expect(socket.revert(0)).toBe(false)
    await settled(() => expect(opened).toHaveBeenCalled())
    expect(socket.revert(0)).toBe(true)
    await settled(() => expect(server.heard).toHaveLength(1))
    expect(server.heard.map((frame) => ('text' in frame ? JSON.parse(frame.text) : frame))).toEqual([
      chatFrames.find((frame) => frame.type === 'revert'),
    ])
  })

  it('passes on a turn diff and a revert as events', async () => {
    const { events, errors, opened } = connect()
    await settled(() => expect(opened).toHaveBeenCalled())
    for (const event of chatCheckpoints) server.say(JSON.stringify(event))
    await settled(() => expect(events).toEqual(chatCheckpoints))
    expect(errors).toEqual([])
  })

  it('says an unknown thread once, not again as a close, and does not reopen', async () => {
    const { errors, opened } = connect(chatAddress({ kind: 'workspace', workspace: 'yantra-web' }, 'ffffffff'), [10])
    await settled(() => expect(opened).toHaveBeenCalled())
    expect(server.asked).toEqual(['/api/workspaces/yantra-web/chat?thread=ffffffff'])
    server.say(JSON.stringify({ type: 'error', kind: 'unknownThread', said: 'web has no chat thread ffffffff' }))
    server.hangUp()
    await settled(() => expect(errors).toHaveLength(1))
    await new Promise((done) => setTimeout(done, 100))
    expect(errors.map((error) => error.kind)).toEqual(['unknownThread'])
    expect(server.asked).toHaveLength(1)
  })

  it('reopens after an error on a socket that stayed open and then dropped', async () => {
    const at = (after?: string) => chatAddress({ kind: 'workspace', workspace: 'yantra-web' }, '1a2b3c4d', after)
    const { errors, opened, dropped } = connect(at, [10])
    await settled(() => expect(opened).toHaveBeenCalledTimes(1))
    server.say(JSON.stringify({ type: 'error', kind: 'unreachable', said: 'ssh: connection reset' }))
    await settled(() => expect(errors).toHaveLength(1))
    server.drop()
    await settled(() => expect(opened).toHaveBeenCalledTimes(2))
    expect(dropped).toHaveBeenCalledTimes(1)
    expect(errors.map((error) => error.kind)).toEqual(['unreachable'])
  })

  it('reopens after an unreachable error and a clean close, every time', async () => {
    const at = (after?: string) => chatAddress({ kind: 'workspace', workspace: 'yantra-web' }, '1a2b3c4d', after)
    const { errors, opened, dropped } = connect(at)
    for (const n of [1, 2, 3, 4]) {
      await settled(() => expect(opened).toHaveBeenCalledTimes(n))
      server.say(JSON.stringify({ type: 'error', kind: 'unreachable', said: 'ssh: connection refused' }))
      await settled(() => expect(errors).toHaveLength(n))
      server.hangUp()
    }
    await settled(() => expect(opened).toHaveBeenCalledTimes(5))
    expect(errors.map((error) => error.kind)).toEqual(['unreachable', 'unreachable', 'unreachable', 'unreachable'])
    expect(dropped).toHaveBeenCalledTimes(4)
  })

  it('keeps reopening when each one says thread.started and then unreachable', async () => {
    const at = (after?: string) => chatAddress({ kind: 'workspace', workspace: 'yantra-web' }, '1a2b3c4d', after)
    const { errors, opened, dropped } = connect(at)
    for (const n of [1, 2, 3]) {
      await settled(() => expect(opened).toHaveBeenCalledTimes(n))
      server.say(JSON.stringify({ threadId: '1a2b3c4d', type: 'thread.started', payload: { thread: '1a2b3c4d', harness: 'opencode' } }))
      server.say(JSON.stringify({ type: 'error', kind: 'unreachable', said: 'the agent did not open a session' }))
      await settled(() => expect(errors).toHaveLength(n))
      server.hangUp()
    }
    await settled(() => expect(opened).toHaveBeenCalledTimes(4))
    expect(errors.map((error) => error.kind)).toEqual(['unreachable', 'unreachable', 'unreachable'])
    expect(dropped).toHaveBeenCalledTimes(3)
  })

  it('reports a failed turn once, though a reopen replays its start and a send went nowhere', async () => {
    const at = (after?: string) => chatAddress({ kind: 'workspace', workspace: 'yantra-web' }, '1a2b3c4d', after)
    const { socket, errors, opened, dropped } = connect(at, [200])
    await settled(() => expect(opened).toHaveBeenCalledTimes(1))
    const started = JSON.stringify({ threadId: '1a2b3c4d', cursor: 'r1:812:0', type: 'turn.started' })
    const failed = JSON.stringify(chatEvents[chatEvents.length - 1])
    server.say(started)
    server.say(failed)
    await settled(() => expect(errors).toHaveLength(1))
    server.hangUp()
    await settled(() => expect(dropped).toHaveBeenCalledTimes(1))
    expect(socket.send('while closed')).toBe(false)
    await settled(() => expect(opened).toHaveBeenCalledTimes(2))
    server.say(failed)
    server.say(started)
    server.say(failed)
    await new Promise((done) => setTimeout(done, 100))
    expect(errors.map((error) => error.kind)).toEqual(['turnFailed'])
  })

  it('reports a frame it cannot read as badFrame with a sentence of its own', async () => {
    const { errors, opened } = connect()
    await settled(() => expect(opened).toHaveBeenCalled())
    server.say('not json')
    server.say(JSON.stringify({ type: 'error', kind: 'mystery', said: 'x' }))
    server.print('bytes')
    await settled(() => expect(errors).toHaveLength(3))
    expect(errors.map((error) => error.kind)).toEqual(['badFrame', 'badFrame', 'badFrame'])
    expect(errors[0]?.describe()).toBe('The daemon sent a frame this dashboard cannot read.')
    expect(errors[0]?.said).toBe('not json')
  })

  it('reports a socket that never opened as refused', async () => {
    const port = server.port
    await server.stop()
    const { errors } = connect(`ws://127.0.0.1:${port}/api/workspaces/w/chat`)
    await settled(() => expect(errors).toHaveLength(1))
    expect(errors[0]?.kind).toBe('refused')
    expect(errors[0]?.retryable).toBe(false)
    server = await daemon()
  })

  it('reports nothing once it is closed on purpose', async () => {
    const { socket, errors, opened } = connect()
    await settled(() => expect(opened).toHaveBeenCalled())
    socket.close()
    await settled(() => expect(server.ended()).toBe(true))
    expect(errors).toEqual([])
    expect(socket.send('after')).toBe(false)
  })
})

describe('a daemon frame', () => {
  it('is an event, a failure, or nothing', () => {
    expect(frameOf(JSON.stringify(chatEvents[0]))).toEqual(chatEvents[0])
    expect(frameOf(JSON.stringify(chatFailure))).toEqual(chatFailure)
    expect(frameOf('[]')).toBeNull()
    expect(frameOf('{"type":"turn.started"}')).toBeNull()
    expect(frameOf('{"type":"error","kind":"busy"}')).toBeNull()
  })

  it('is a branch diff, and never an event, though it carries a thread id', () => {
    expect(frameOf(JSON.stringify(chatBranchDiff))).toEqual(chatBranchDiff)
    expect(frameOf(JSON.stringify({ ...chatBranchDiff, files: 'x' }))).toBeNull()
    expect(frameOf(JSON.stringify(chatDiffFailed))).toEqual(chatDiffFailed)
  })

  it('sends a task stop and a stop of all as the frames the daemon reads, and types a failed stop', async () => {
    const { socket, errors, opened } = connect()
    expect(socket.stopTask('b561loltj')).toBe(false)
    await settled(() => expect(opened).toHaveBeenCalledTimes(1))
    expect(socket.stopTask('b561loltj')).toBe(true)
    expect(socket.stopAll()).toBe(true)
    await settled(() => expect(server.heard).toHaveLength(2))
    const sent = server.heard.map((frame) => ('text' in frame ? JSON.parse(frame.text) : null))
    expect(sent).toEqual(chatFrames.filter((frame) => frame.type === 'stopTask' || frame.type === 'stopAll'))
    server.say(JSON.stringify(chatStopTaskFailed))
    await settled(() => expect(errors.map((error) => error.kind)).toEqual(['stopTask']))
    expect(errors[0]?.said).toBe(chatStopTaskFailed.said)
    expect(errors[0]?.describe()).toBe('The agent could not stop that background task. It may have ended already.')
    socket.close()
  })

  it('reaches onBranchDiff, and a failed diff is its own kind', async () => {
    const { socket, events, errors, diffs, opened } = connect()
    await settled(() => expect(opened).toHaveBeenCalledTimes(1))
    expect(socket.diff()).toBe(true)
    await settled(() => expect(server.heard.map((frame) => ('text' in frame ? frame.text : ''))).toContain('{"type":"diff"}'))
    server.say(JSON.stringify(chatBranchDiff))
    await settled(() => expect(diffs).toEqual([chatBranchDiff]))
    expect(events).toEqual([])
    server.say(JSON.stringify(chatDiffFailed))
    await settled(() => expect(errors.map((error) => error.kind)).toEqual(['diff']))
    expect(errors[0]?.describe()).toBe("git on the workspace's machine could not diff this chat's branch.")
  })

  it('is a missing login only with a known harness, a machine and a command', () => {
    expect(frameOf(JSON.stringify(chatNotLoggedIn))).toEqual(chatNotLoggedIn)
    const { account: _, ...unnamed } = chatNotLoggedIn
    expect(frameOf(JSON.stringify(unnamed))).toEqual(unnamed)
    for (const broken of [
      { account: 7 },
      { account: '' },
      { harness: 'aider' },
      { harness: undefined },
      { machine: 7 },
      { command: '' },
      { command: undefined },
    ]) {
      expect(frameOf(JSON.stringify({ ...chatNotLoggedIn, ...broken }))).toBeNull()
    }
  })
})

/** A PNG's magic and a little more, as a pasted screenshot starts. */
const PNG = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 1, 2, 3]
const png = (name = 'shot.png') => new File([new Uint8Array(PNG)], name, { type: 'image/png' })

async function refusedWith(landing: Promise<string>) {
  const error = await landing.then(
    () => null,
    (error: unknown) => error,
  )
  expect(error).toBeInstanceOf(AttachError)
  return error as AttachError
}

describe('attaching an image', () => {
  it('sends it as one binary frame and resolves to the path the daemon names', async () => {
    const { socket, opened } = connect()
    await settled(() => expect(opened).toHaveBeenCalled())
    const landing = socket.attach(png())
    await settled(() => expect(server.heard).toHaveLength(1))
    expect(server.heard[0]).toEqual({ bytes: PNG })
    server.say(JSON.stringify(chatAttached))
    await expect(landing).resolves.toBe(chatAttached.path)
  })

  it('matches each reply to the image it answers, in the order they went', async () => {
    const { socket, opened } = connect()
    await settled(() => expect(opened).toHaveBeenCalled())
    const first = socket.attach(png('a.png'))
    const second = socket.attach(png('b.png'))
    await settled(() => expect(server.heard).toHaveLength(2))
    server.say(JSON.stringify(chatNotAttached))
    server.say(JSON.stringify(chatAttached))
    const refused = await refusedWith(first)
    expect(refused.kind).toBe('notAnImage')
    expect(refused.said).toBe('that is not a PNG, JPEG, GIF or WebP image')
    expect(refused.describe()).toBe('The chat takes PNG, JPEG, GIF and WebP images only.')
    await expect(second).resolves.toBe(chatAttached.path)
  })

  it('refuses an image over the limit before it is sent', async () => {
    const { socket, opened } = connect()
    await settled(() => expect(opened).toHaveBeenCalled())
    const big = new File([new Uint8Array(IMAGE_LIMIT + 1)], 'big.png', { type: 'image/png' })
    const refused = await refusedWith(socket.attach(big))
    expect(refused.kind).toBe('tooLarge')
    expect(refused.describe()).toBe('The image is larger than 16 MiB, the most the chat takes.')
    expect(server.heard).toEqual([])
  })

  it('refuses a file that is not one of the four formats before it is sent', async () => {
    const { socket, opened } = connect()
    await settled(() => expect(opened).toHaveBeenCalled())
    const svg = new File(['<svg/>'], 'logo.svg', { type: 'image/svg+xml' })
    expect((await refusedWith(socket.attach(svg))).kind).toBe('notAnImage')
    expect(server.heard).toEqual([])
  })

  it('types an image the machine did not take as unreachable, in its own words', async () => {
    const { socket, opened } = connect()
    await settled(() => expect(opened).toHaveBeenCalled())
    const landing = socket.attach(png())
    await settled(() => expect(server.heard).toHaveLength(1))
    server.say(JSON.stringify({ type: 'notAttached', kind: 'unreachable', said: 'ssh: connection reset' }))
    const refused = await refusedWith(landing)
    expect(refused.kind).toBe('unreachable')
    expect(refused.said).toBe('ssh: connection reset')
    expect(refused.describe()).toBe("The workspace's machine did not take the image.")
  })

  it('refuses an image while the socket is not open', async () => {
    const { socket } = connect()
    expect((await refusedWith(socket.attach(png()))).kind).toBe('closed')
    socket.close()
  })

  it('rejects every image still waiting when the socket closes', async () => {
    const { socket, opened } = connect()
    await settled(() => expect(opened).toHaveBeenCalled())
    const first = socket.attach(png('a.png'))
    const second = socket.attach(png('b.png'))
    await settled(() => expect(server.heard).toHaveLength(2))
    server.hangUp()
    expect((await refusedWith(first)).kind).toBe('closed')
    expect((await refusedWith(second)).kind).toBe('closed')
  })

  it('rejects an image still waiting when the page closes the socket', async () => {
    const { socket, opened } = connect()
    await settled(() => expect(opened).toHaveBeenCalled())
    const landing = socket.attach(png())
    socket.close()
    expect((await refusedWith(landing)).kind).toBe('closed')
  })

  it('reports a reply to no image as badFrame', async () => {
    const { errors, opened } = connect()
    await settled(() => expect(opened).toHaveBeenCalled())
    server.say(JSON.stringify(chatAttached))
    await settled(() => expect(errors).toHaveLength(1))
    expect(errors[0]?.kind).toBe('badFrame')
    expect(errors[0]?.describe()).toBe('The daemon answered an image this dashboard did not send.')
  })
})

describe('a reply to an image', () => {
  it('is attached with a path, or not attached with a known kind and words', () => {
    expect(frameOf(JSON.stringify(chatAttached))).toEqual(chatAttached)
    expect(frameOf(JSON.stringify(chatNotAttached))).toEqual(chatNotAttached)
    expect(frameOf('{"type":"attached"}')).toBeNull()
    expect(frameOf('{"type":"attached","path":""}')).toBeNull()
    expect(frameOf('{"type":"notAttached","kind":"tooBig","said":"x"}')).toBeNull()
    expect(frameOf('{"type":"notAttached","kind":"unreachable"}')).toBeNull()
  })
})

describe('the branch diff', () => {
  it('sends a diff frame, and says false when the socket is not open', async () => {
    const { socket, opened } = connect()
    expect(socket.diff()).toBe(false)
    await settled(() => expect(opened).toHaveBeenCalled())
    expect(socket.diff()).toBe(true)
    await settled(() => expect(server.heard).toHaveLength(1))
    expect(JSON.parse((server.heard[0] as { text: string }).text)).toEqual({ type: 'diff' })
    expect(chatFrames).toContainEqual({ type: 'diff' })
  })

  it('hands a valid reply over, and draws no event from it', async () => {
    const { diffs, events, errors, opened } = connect()
    await settled(() => expect(opened).toHaveBeenCalled())
    server.say(JSON.stringify(chatBranchDiff))
    await settled(() => expect(diffs).toEqual([chatBranchDiff]))
    expect(events).toEqual([])
    expect(errors).toEqual([])
  })

  it('refuses a malformed reply as badFrame', async () => {
    const { diffs, errors, opened } = connect()
    await settled(() => expect(opened).toHaveBeenCalled())
    server.say(JSON.stringify({ ...chatBranchDiff, files: 'src/new.rs' }))
    await settled(() => expect(errors).toHaveLength(1))
    expect(errors[0]?.kind).toBe('badFrame')
    expect(diffs).toEqual([])
  })

  it('hands the queue over, and draws no event from it', async () => {
    const { queues, events, errors, opened } = connect()
    await settled(() => expect(opened).toHaveBeenCalled())
    server.say(JSON.stringify(chatQueue))
    server.say(JSON.stringify({ ...chatQueue, texts: [] }))
    await settled(() => expect(queues).toEqual([chatQueue, { ...chatQueue, texts: [] }]))
    expect(events).toEqual([])
    expect(errors).toEqual([])
  })

  it('reads a comment and a driver, and neither is an event though each carries a thread id', () => {
    expect(frameOf(JSON.stringify(chatComment))).toEqual(chatComment)
    for (const driver of chatDriver) expect(frameOf(JSON.stringify(driver))).toEqual(driver)
    expect(frameOf(JSON.stringify(chatNotDriver))).toEqual(chatNotDriver)

    const comment = (change: object) => frameOf(JSON.stringify({ ...chatComment, ...change }))
    for (const bad of [{ threadId: 7 }, { seq: '3' }, { seq: 1.5 }, { from: '' }, { from: null }, { text: null }]) {
      expect(comment(bad), JSON.stringify(bad)).toBeNull()
    }
    const driver = (change: object) => frameOf(JSON.stringify({ ...chatDriver[0], ...change }))
    for (const bad of [{ threadId: null }, { label: '' }, { label: 1 }, { label: undefined }]) {
      expect(driver(bad), JSON.stringify(bad)).toBeNull()
    }
  })

  it('hands a comment and a driver over, sends a comment, and types a turn that is not the driver’s', async () => {
    const { socket, comments, drivers, events, errors, opened } = connect()
    expect(socket.comment('too early')).toBe(false)
    await settled(() => expect(opened).toHaveBeenCalled())
    for (const frame of [chatDriver[0], chatComment, chatDriver[1]]) server.say(JSON.stringify(frame))
    await settled(() => expect(drivers).toEqual(chatDriver))
    expect(comments).toEqual([chatComment])
    expect(events).toEqual([])

    expect(socket.comment('Try the main branch')).toBe(true)
    await settled(() => expect(server.heard).toHaveLength(1))
    expect(JSON.parse((server.heard[0] as { text: string }).text)).toEqual(chatFrames.find((frame) => frame.type === 'comment'))

    server.say(JSON.stringify(chatNotDriver))
    await settled(() => expect(errors).toHaveLength(1))
    expect([errors[0]?.kind, errors[0]?.retryable, errors[0]?.said]).toEqual(['notDriver', false, chatNotDriver.said])
    expect(errors[0]?.describe()).toMatch(/^A guest has the controls/)
  })

  it('refuses a malformed queue as badFrame', async () => {
    const bad = (change: object) => frameOf(JSON.stringify({ ...chatQueue, ...change }))
    expect(bad({ threadId: 7 })).toBeNull()
    expect(bad({ texts: 'and the docs' })).toBeNull()
    expect(bad({ texts: [3] })).toBeNull()
    const { queues, errors, opened } = connect()
    await settled(() => expect(opened).toHaveBeenCalled())
    server.say(JSON.stringify({ ...chatQueue, texts: null }))
    await settled(() => expect(errors).toHaveLength(1))
    expect(errors[0]?.kind).toBe('badFrame')
    expect(queues).toEqual([])
  })

  it('reads a reply field by field', () => {
    const bad = (change: object) => frameOf(JSON.stringify({ ...chatBranchDiff, ...change }))
    expect(frameOf(JSON.stringify(chatBranchDiff))).toEqual(chatBranchDiff)
    expect(bad({ threadId: 7 })).toBeNull()
    expect(bad({ base: undefined })).toBeNull()
    expect(bad({ unifiedDiff: null })).toBeNull()
    expect(bad({ truncated: 'no' })).toBeNull()
    expect(bad({ filesTruncated: undefined })).toBeNull()
    expect(bad({ files: [null] })).toBeNull()
    expect(bad({ files: [{ path: '' }] })).toBeNull()
    expect(bad({ files: [{ path: 'a', from: 3 }] })).toBeNull()
    expect(bad({ files: [{ path: 'a', added: -1 }] })).toBeNull()
    expect(bad({ files: [{ path: 'a', deleted: '2' }] })).toBeNull()
    expect(bad({ files: [] })).not.toBeNull()
  })
})
