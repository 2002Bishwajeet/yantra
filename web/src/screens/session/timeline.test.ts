import { describe, expect, it } from 'vitest'
import type { SlashCommand, ThreadEvent } from '@/api/thread'
import { chatCheckpoints, chatEvents, chatQueue } from '@/contract.gen'
import { empty, reduce, type Action, type Timeline } from './timeline'

const event = (e: ThreadEvent): Action => ({ type: 'event', event: e })
const fold = (actions: Action[], from: Timeline = empty) => actions.reduce(reduce, from)

describe('the timeline', () => {
  it('folds what the daemon really sends into one tool, one message and the usage', () => {
    // The last event is a second, failed ending; the fold keeps the first's turn.
    const timeline = fold(chatEvents.slice(0, -1).map(event))

    expect(timeline.thread).toBe('1a2b3c4d')
    expect(timeline.harness).toBe('opencode')
    expect(timeline.entries).toEqual([
      { kind: 'message', id: 'msg_1:1', who: 'agent', text: 'Running the tests.', turn: 1 },
      {
        kind: 'tool',
        id: 'toolu_1',
        turn: 1,
        itemType: 'command_execution',
        status: 'completed',
        title: 'cargo test',
        output: 'test result: ok',
      },
    ])
    expect(timeline.requests).toEqual([])
    expect(timeline.usage).toEqual({ used: 29_149, max: 200_000 })
    expect(timeline.turn).toBe('idle')
    expect(timeline.ended).toEqual({ state: 'completed', stopReason: 'end_turn' })
  })

  it('joins deltas by item id, and by voice when there is none', () => {
    const delta = (streamKind: 'assistant_text' | 'user_text', text: string, itemId?: string) =>
      event({ threadId: 't', type: 'content.delta', payload: { streamKind, delta: text, itemId } })
    const timeline = fold([
      delta('user_text', 'hi', 'user:1'),
      delta('assistant_text', 'Hel', 'm:1'),
      delta('assistant_text', 'lo', 'm:1'),
      delta('assistant_text', ' there'),
      delta('assistant_text', '!'),
      delta('user_text', 'again'),
    ])
    expect(timeline.entries.map((one) => (one.kind === 'message' ? [one.who, one.text] : null))).toEqual([
      ['you', 'hi'],
      ['agent', 'Hello there!'],
      ['you', 'again'],
    ])
  })

  it('draws a prompt the daemon sends again after a reopen once', () => {
    const prompt = event({
      threadId: 't',
      type: 'content.delta',
      payload: { streamKind: 'user_text', delta: 'run the tests', itemId: 'user:r1:1' },
    })
    const timeline = fold([prompt, { type: 'event', event: { threadId: 't', type: 'turn.started' } }, prompt])
    expect(timeline.entries).toEqual([{ kind: 'message', id: 'user:r1:1', who: 'you', text: 'run the tests', turn: 0 }])
  })

  it('keeps an open request until it is resolved or the turn ends', () => {
    const opened = chatEvents.find((one) => one.type === 'request.opened')!
    const asking = fold([{ type: 'sent' }, event(opened)])
    expect(asking.turn).toBe('sent')
    expect(asking.requests.map((one) => one.requestId)).toEqual(['r1'])

    const resolved = chatEvents.find((one) => one.type === 'request.resolved')!
    expect(fold([event(resolved)], asking).requests).toEqual([])

    const failed = chatEvents[chatEvents.length - 1]!
    const ended = fold([event(failed)], asking)
    expect(ended.requests).toEqual([])
    expect(ended.turn).toBe('idle')
    expect(ended.ended).toEqual({ state: 'failed', message: 'Not logged in · Please run /login' })
  })

  it('walks a turn from sent through stopping to idle, and a refusal ends it', () => {
    const started = fold([{ type: 'sent' }, event({ threadId: 't', type: 'turn.started' })])
    expect(started.turn).toBe('running')
    const stopping = reduce(started, { type: 'stopping' })
    expect(stopping.turn).toBe('stopping')
    // A late turn.started does not take the stop back.
    expect(fold([event({ threadId: 't', type: 'turn.started' })], stopping).turn).toBe('stopping')
    expect(reduce(empty, { type: 'stopping' })).toBe(empty)
    expect(reduce(started, { type: 'refused' }).turn).toBe('idle')
  })

  it('keeps the queued turns the daemon names, and clears them with an empty list', () => {
    const started = fold([{ type: 'sent' }, event({ threadId: 't', type: 'turn.started' })])
    const queued = fold([{ type: 'queue', texts: chatQueue.texts, steering: [] }, { type: 'sent' }], started)
    expect(queued.queued).toEqual(['and the docs'])
    expect(queued.turn).toBe('running')
    expect(reduce(queued, { type: 'queue', texts: [], steering: [] }).queued).toEqual([])
    expect(reduce(queued, { type: 'reset' }).queued).toEqual([])
  })

  it('keeps what is on its way into the turn beside what is queued (Y-858)', () => {
    const started = fold([{ type: 'sent' }, event({ threadId: 't', type: 'turn.started' })])
    const sent = reduce(started, { type: 'queue', texts: chatQueue.texts, steering: chatQueue.steering })
    expect(sent.steering).toEqual(['use the new name'])
    expect(sent.queued).toEqual(['and the docs'])
    expect(reduce(sent, { type: 'queue', texts: chatQueue.texts, steering: [] }).steering).toEqual([])
    expect(reduce(sent, { type: 'reset' }).steering).toEqual([])
  })

  it('gives a message that comes while a turn runs the turn it went into, and draws it once (Y-858)', () => {
    const delta = (text: string, itemId: string) =>
      event({ threadId: 't', type: 'content.delta', payload: { streamKind: 'user_text', delta: text, itemId } })
    const turn = event({ threadId: 't', type: 'turn.started' })
    const done = event({ threadId: 't', type: 'turn.completed', payload: { state: 'completed' } })
    const read = fold([
      { type: 'sent' },
      delta('fix it', 'user:1:1'),
      turn,
      delta('use the new name', 'user:1:s:u1'),
      // A reopen sends the copy again, and it is drawn once.
      delta('use the new name', 'user:1:s:u1'),
      done,
      delta('and the docs', 'user:1:2'),
    ])
    expect(read.entries).toEqual([
      { kind: 'message', id: 'user:1:1', who: 'you', text: 'fix it', turn: 0 },
      { kind: 'message', id: 'user:1:s:u1', who: 'you', text: 'use the new name', turn: 1 },
      { kind: 'message', id: 'user:1:2', who: 'you', text: 'and the docs', turn: 1 },
    ])
  })

  it('numbers each turn that starts, and keeps how each ended', () => {
    const started = event({ threadId: 't', type: 'turn.started' })
    const ended = (state: 'completed' | 'cancelled', durationMs?: number) =>
      event({ threadId: 't', type: 'turn.completed', payload: { state, durationMs } })
    const call = (itemId: string) =>
      event({ threadId: 't', type: 'item.started', payload: { itemId, itemType: 'command_execution' } })
    const timeline = fold([started, call('a'), ended('completed', 4000), started, call('b'), ended('cancelled')])
    expect(timeline.turns).toBe(2)
    expect(timeline.entries.map((one) => one.kind === 'tool' && one.turn)).toEqual([1, 2])
    expect(timeline.worked).toEqual({ 1: { state: 'completed', durationMs: 4000 }, 2: { state: 'cancelled' } })
    expect(reduce(timeline, { type: 'reset' })).toMatchObject({ turns: 0, worked: {} })
  })

  it('starts over on a reset and keeps the thread and its harness', () => {
    const timeline = fold(chatEvents.map(event))
    expect(reduce(timeline, { type: 'reset' })).toEqual({ ...empty, thread: '1a2b3c4d', harness: 'opencode' })
  })

  it('keeps the harness the daemon names, Claude included', () => {
    const started = (harness: 'claude' | 'grok') =>
      event({ threadId: 't', type: 'thread.started', payload: { thread: 't', harness } })
    expect(fold([started('claude')]).harness).toBe('claude')
    expect(fold([started('grok')]).harness).toBe('grok')
    expect(empty.harness).toBeNull()
  })

  it("appends a card for each turn's diff, and a revert marks the turns above it", () => {
    const [diff, reverted] = chatCheckpoints
    const turn = (n: number) => event({ threadId: 't', type: 'turn.diff.updated', payload: { turn: n, unifiedDiff: `+${n}\n`, truncated: n === 2 } })
    const two = fold([event(diff!), turn(2)])
    expect(two.entries).toEqual([
      {
        kind: 'diff',
        id: 'diff:0',
        turn: 1,
        unified: 'diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-one\n+two\n',
        truncated: false,
        reverted: false,
      },
      { kind: 'diff', id: 'diff:1', turn: 2, unified: '+2\n', truncated: true, reverted: false },
    ])

    const back = fold([event({ threadId: 't', type: 'thread.reverted', payload: { turn: 1 } })], two)
    expect(back.entries.map((one) => one.kind === 'diff' && one.reverted)).toEqual([false, true])
    // The next turn takes number 2 again, and gets a card of its own.
    const again = fold([turn(2), event(reverted!)], back)
    expect(again.entries.map((one) => (one.kind === 'diff' ? [one.id, one.turn, one.reverted] : null))).toEqual([
      ['diff:0', 1, true],
      ['diff:1', 2, true],
      ['diff:2', 2, true],
    ])
    expect(again.turn).toBe('idle')
  })

  it("draws a turn's diff once when a reopen sends it again", () => {
    const turn = (n: number, text: string) =>
      event({ threadId: 't', type: 'turn.diff.updated', payload: { turn: n, unifiedDiff: text, truncated: false } })
    const once = fold([turn(1, '+1\n'), turn(1, '+1\n')])
    expect(once.entries).toEqual([
      { kind: 'diff', id: 'diff:0', turn: 1, unified: '+1\n', truncated: false, reverted: false },
    ])
    const back = fold([event({ threadId: 't', type: 'thread.reverted', payload: { turn: 0 } }), turn(1, '+new\n')], once)
    expect(back.entries.map((one) => (one.kind === 'diff' ? [one.unified, one.reverted] : null))).toEqual([
      ['+1\n', true],
      ['+new\n', false],
    ])
  })

  it('draws nothing for a title', () => {
    const named = event({ threadId: 't', type: 'thread.metadata.updated', payload: { name: 'x' } })
    expect(fold([named])).toEqual(empty)
  })

  it('keeps the newest plan, and starts it over with the thread', () => {
    const steps = [
      { step: 'Read the tests', status: 'completed' as const },
      { step: 'Fix the parser', status: 'inProgress' as const },
    ]
    const plan = (list: typeof steps) => event({ threadId: 't', type: 'turn.plan.updated', payload: { plan: list } })
    expect(fold([plan(steps)]).plan).toEqual(steps)
    expect(fold([plan(steps), plan([steps[0]!])]).plan).toEqual([steps[0]])
    expect(fold([plan(steps), { type: 'reset' }]).plan).toEqual([])
  })

  it('keeps the newest command list across turns (Y-563)', () => {
    const list: SlashCommand[] = [{ name: 'review', description: 'review changes', hint: '<branch>' }]
    const commands = (one: SlashCommand[]) => event({ threadId: 't', type: 'thread.commands.updated', payload: { commands: one } })
    const held = fold([commands([{ name: 'init', description: '' }]), commands(list), event({ threadId: 't', type: 'turn.started' })])
    expect(held.commands).toEqual(list)
    expect(reduce(held, { type: 'sent' }).commands).toEqual(list)
  })

  it("drops the last turn's plan when a new turn starts", () => {
    const steps = [{ step: 'Fix the parser', status: 'inProgress' as const }]
    const planned = fold([
      event({ threadId: 't', type: 'turn.started' }),
      event({ threadId: 't', type: 'turn.plan.updated', payload: { plan: steps } }),
      event({ threadId: 't', type: 'turn.completed', payload: { state: 'cancelled', stopReason: 'cancelled' } }),
    ])
    expect(planned.plan).toEqual(steps)
    expect(reduce(planned, { type: 'sent' }).plan).toEqual([])
    expect(fold([event({ threadId: 't', type: 'turn.started' })], planned).plan).toEqual([])
  })

  it('keeps the background tasks the agent last listed, and a reset drops them', () => {
    const [running, none] = chatEvents.filter((one) => one.type === 'thread.background.updated')
    const listed = fold([event(running!)])
    expect(listed.background).toEqual([
      { taskId: 'b561loltj', kind: 'local_bash', description: 'Background sleep then echo completion marker' },
    ])
    expect(fold([event(none!)], listed).background).toEqual([])
    expect(reduce(listed, { type: 'reset' }).background).toEqual([])
  })

  it('keeps the tasks across a turn end, since they outlive the turn', () => {
    const [running] = chatEvents.filter((one) => one.type === 'thread.background.updated')
    const ended = chatEvents.find((one) => one.type === 'turn.completed')!
    expect(fold([event(running!), event(ended)]).background).toHaveLength(1)
  })
})
