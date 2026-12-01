import type { ChatComment } from '@/api/thread'

/** What every socket of a thread with a guest is told (ADR-0048 decision 6):
 *  who has the controls, and the comments. `driver` is a guest's label, or
 *  `null` for the owner. */
export type Shared = { driver: string | null; comments: ChatComment[] }

export const alone: Shared = { driver: null, comments: [] }

export type SharedAction =
  /** A socket opened. The daemon says the driver and the kept comments again
   *  on each attach, and says nothing when the last guest has left. */
  | { type: 'open' }
  | { type: 'driver'; label: string | null }
  | { type: 'comment'; comment: ChatComment }

export function share(shared: Shared, action: SharedAction): Shared {
  switch (action.type) {
    case 'open':
      return alone
    case 'driver':
      return { ...shared, driver: action.label }
    case 'comment': {
      const last = shared.comments[shared.comments.length - 1]
      // The daemon counts up, so a number at or under the last is a repeat.
      if (last && action.comment.seq <= last.seq) return shared
      return { ...shared, comments: [...shared.comments, action.comment] }
    }
  }
}

/** The most a comment or a guest's turn holds, in bytes of UTF-8: `room::TEXT_LIMIT`. */
export const TEXT_LIMIT = 16 * 1024

const encoder = new TextEncoder()

export function tooLong(text: string): boolean {
  // A character is at most 3 bytes for each UTF-16 unit, so a short text is not measured.
  return text.length * 3 > TEXT_LIMIT && encoder.encode(text).length > TEXT_LIMIT
}

/** One part of a person's message. `from` is a guest's label, or `null` for
 *  the part the owner wrote. */
export type Part = { from: string | null; text: string }

// `lease::said` writes the element and escapes every `<guest` and `</guest`
// in the text, so the first close after an open is the daemon's own.
const GUEST = /<guest label="([^"\n]{1,32})">\n([\s\S]*?)\n<\/guest>/g
const ESCAPED = /&lt;(\/?guest)/gi

/** Splits a person's message at each `<guest label="…">` element the daemon
 *  wrote around a guest's turn. A queue's texts join with a blank line, so one
 *  message may hold the owner's words and several guests'. */
export function partsOf(text: string): Part[] {
  const parts: Part[] = []
  const plain = (from: number, to: number) => {
    const words = text.slice(from, to).trim()
    if (words !== '') parts.push({ from: null, text: words })
  }
  let at = 0
  for (const found of text.matchAll(GUEST)) {
    plain(at, found.index)
    parts.push({ from: found[1]!, text: found[2]!.replace(ESCAPED, '<$1') })
    at = found.index + found[0].length
  }
  plain(at, text.length)
  return parts.length > 0 ? parts : [{ from: null, text }]
}
