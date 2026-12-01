import { describe, expect, it } from 'vitest'
import type { Entry, Timeline } from './timeline'
import { formatWorked, timelineRows } from './workLog.logic'

const tool = (id: string, turn: number): Entry => ({
  kind: 'tool',
  id,
  turn,
  itemType: 'command_execution',
  status: 'completed',
  title: id,
  output: null,
})
const say = (id: string, who: 'you' | 'agent' | 'thinking', turn: number): Entry => ({ kind: 'message', id, who, text: id, turn })
const diff = (turn: number): Entry => ({ kind: 'diff', id: `diff:${turn}`, turn, unified: '', truncated: false, reverted: false })

const view = (entries: Entry[], worked: Timeline['worked'] = {}) => ({ entries, worked })
const ids = (rows: ReturnType<typeof timelineRows>) => rows.map((one) => (one.kind === 'entry' ? one.entry.id : one.id))

describe('formatWorked', () => {
  it.each([
    [4000, '4s'],
    [3580, '4s'],
    [100, '1s'],
    [59_000, '59s'],
    [60_000, '1m 0s'],
    [125_000, '2m 5s'],
  ])('writes %i ms as %s', (ms, text) => {
    expect(formatWorked(ms)).toBe(text)
  })
})

describe('timelineRows', () => {
  const turn = [say('q', 'you', 0), say('t', 'thinking', 1), tool('a', 1), say('mid', 'agent', 1), tool('b', 1), say('end', 'agent', 1), diff(1)]

  it('returns the entries in the order they came, folding nothing', () => {
    const rows = timelineRows(view(turn, { 1: { state: 'completed', durationMs: 4000 } }))
    expect(ids(rows)).toEqual(['q', 't', 'a', 'mid', 'b', 'end', 'diff:1'])
  })

  it('adds no end line to a turn that completed', () => {
    expect(timelineRows(view([tool('a', 1)], { 1: { state: 'completed' } })).every((one) => one.kind === 'entry')).toBe(true)
  })

  it('says how long a stopped turn ran, or that it stopped, after its last entry', () => {
    const stopped = (worked: Timeline['worked']) => timelineRows(view([tool('a', 1), say('r', 'agent', 1), tool('b', 2)], worked))
    expect(ids(stopped({ 1: { state: 'cancelled', durationMs: 7000 } }))).toEqual(['a', 'r', 'end:1', 'b'])
    expect(stopped({ 1: { state: 'cancelled', durationMs: 7000 } })[2]).toMatchObject({ label: 'You stopped after 7s' })
    expect(stopped({ 1: { state: 'cancelled' } })[2]).toMatchObject({ label: 'You stopped this response' })
  })

  it('says no "You" to a reader who did not send the turn', () => {
    const stopped = (worked: Timeline['worked']) => timelineRows(view([tool('a', 1)], worked), false)[1]
    expect(stopped({ 1: { state: 'cancelled', durationMs: 7000 } })).toMatchObject({ label: 'Stopped after 7s' })
    expect(stopped({ 1: { state: 'cancelled' } })).toMatchObject({ label: 'Stopped' })
  })

  it('marks a failed turn', () => {
    expect(timelineRows(view([tool('a', 1)], { 1: { state: 'failed', durationMs: 2000 } }))[1]).toMatchObject({ label: 'Failed after 2s' })
    expect(timelineRows(view([tool('a', 1)], { 1: { state: 'failed' } }))[1]).toMatchObject({ label: 'Failed' })
  })
})
