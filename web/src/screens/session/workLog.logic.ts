/*
 * The end line adapts T3 Code's formatWorkingTimer:
 * https://github.com/pingdotgg/t3code/blob/main/apps/web/src/components/chat/MessagesTimeline.logic.ts
 * Copyright (c) 2026 T3 Tools Inc. Used under the MIT licence; the full text is in
 * THIRD_PARTY_NOTICES.md at the repository root.
 */
import type { Entry, Timeline } from './timeline'

export type Row = { kind: 'entry'; entry: Entry } | { kind: 'end'; id: string; label: string }

/** `Ns` under a minute, then `Xm Ys`. */
export function formatWorked(ms: number): string {
  const seconds = Math.max(1, Math.round(ms / 1000))
  return seconds < 60 ? `${seconds}s` : `${Math.floor(seconds / 60)}m ${seconds % 60}s`
}

/** What a turn that did not finish says of itself. A turn that completed says nothing. */
function labelOf(ended: Timeline['worked'][number], own: boolean): string | null {
  const time = ended.durationMs === undefined ? null : formatWorked(ended.durationMs)
  if (ended.state === 'cancelled') {
    if (own) return time ? `You stopped after ${time}` : 'You stopped this response'
    return time ? `Stopped after ${time}` : 'Stopped'
  }
  if (ended.state === 'failed') return time ? `Failed after ${time}` : 'Failed'
  return null
}

/** The entries in the order they came, with one quiet end line after the last entry of a turn that
 *  was stopped or failed. `own` is false for a reader who did not send the turns, so no label says "You". */
export function timelineRows(timeline: Pick<Timeline, 'entries' | 'worked'>, own = true): Row[] {
  const { entries, worked } = timeline
  const last = new Map<number, number>()
  entries.forEach((entry, at) => last.set(entry.turn, at))
  return entries.flatMap((entry, at): Row[] => {
    const row: Row = { kind: 'entry', entry }
    const ended = last.get(entry.turn) === at ? worked[entry.turn] : undefined
    const label = ended ? labelOf(ended, own) : null
    return label ? [row, { kind: 'end', id: `end:${entry.turn}`, label }] : [row]
  })
}
