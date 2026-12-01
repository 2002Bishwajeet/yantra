import type {
  BackgroundTask,
  ChatItem,
  Harness,
  ItemStatus,
  ItemType,
  RequestOpened,
  SlashCommand,
  ThreadEvent,
  TurnCompleted,
  TurnState,
} from '@/api/thread'

export type Message = {
  kind: 'message'
  id: string
  /** `agent` is whichever harness the thread speaks to. */
  who: 'you' | 'agent' | 'thinking'
  text: string
  /** The count of `turn.started` folded when the message began; a work log groups by it. */
  turn: number
  /** The person sent it into the turn that ran (Y-858), so the turn's work log splits at it. */
  inTurn?: true
}

export type Tool = {
  kind: 'tool'
  id: string
  turn: number
  itemType: ItemType
  status: ItemStatus
  title: string | null
  output: string | null
}

/** What one turn changed in the worktree (Y-448). `reverted` is a turn whose
 *  files a revert put back. */
export type TurnDiff = {
  kind: 'diff'
  id: string
  turn: number
  unified: string
  truncated: boolean
  reverted: boolean
}

export type Entry = Message | Tool | TurnDiff

/** The agent's plan: its steps, and how far each has come (`turn.plan.updated`). */
export type Plan = { step: string; status: 'pending' | 'inProgress' | 'completed' }[]

/** What the chat draws, folded from the socket's events. */
export type Timeline = {
  /** The id `?thread=` keeps, once the daemon has named one. */
  thread: string | null
  /** Who speaks, once the daemon has said; the picker is locked from then on. */
  harness: Harness | null
  entries: Entry[]
  /** Requests the agent is waiting on, oldest first. */
  requests: RequestOpened[]
  usage: { used: number; max: number } | null
  /** The newest plan the agent sent in this turn; a new turn starts with none. */
  plan: Plan
  /** An ACP agent's slash commands, the newest list it sent (Y-563). Claude's are asked for instead. */
  commands: SlashCommand[]
  /** `sent` is the frame on its way, before the agent says it started. */
  turn: 'idle' | 'sent' | 'running' | 'stopping'
  /** How many turns have started. Wake and queued turns count too, each opens with its own `turn.started`. */
  turns: number
  /** How each finished turn ended, by turn number, with the time the agent measured. */
  worked: Record<number, { state: TurnState; durationMs?: number }>
  /** How the last turn ended, until the next one starts. */
  ended: TurnCompleted | null
  /** What the person sent while a turn ran, which the daemon sends when it ends (Y-561). */
  queued: string[]
  /** What the person sent into the running turn, which Claude has not read yet (Y-858). */
  steering: string[]
  /** The tasks the agent runs past its turn, as the agent last listed them (ADR-0041). */
  background: BackgroundTask[]
}

export const empty: Timeline = {
  thread: null,
  harness: null,
  entries: [],
  requests: [],
  usage: null,
  plan: [],
  commands: [],
  turn: 'idle',
  turns: 0,
  worked: {},
  ended: null,
  queued: [],
  steering: [],
  background: [],
}

export type Action =
  | { type: 'event'; event: ThreadEvent }
  | { type: 'sent' }
  | { type: 'stopping' }
  /** The daemon refused the turn, so none is running. */
  | { type: 'refused' }
  /** A reopened socket replays the thread from the start. */
  | { type: 'reset' }
  /** The daemon's lists of queued turns and of texts on their way into the turn, as they are now. */
  | { type: 'queue'; texts: string[]; steering: string[] }

const WHO = { user_text: 'you', assistant_text: 'agent', reasoning_text: 'thinking' } as const

export function reduce(timeline: Timeline, action: Action): Timeline {
  switch (action.type) {
    case 'sent':
      // A turn sent while one runs is queued, and the running one keeps its state.
      return timeline.turn === 'idle' ? { ...timeline, turn: 'sent', ended: null, plan: [] } : timeline
    case 'stopping':
      return timeline.turn === 'idle' ? timeline : { ...timeline, turn: 'stopping' }
    case 'refused':
      return { ...timeline, turn: 'idle' }
    case 'reset':
      return { ...empty, thread: timeline.thread, harness: timeline.harness }
    case 'queue':
      return { ...timeline, queued: action.texts, steering: action.steering }
    case 'event':
      return fold(timeline, action.event)
  }
}

function fold(timeline: Timeline, event: ThreadEvent): Timeline {
  switch (event.type) {
    case 'thread.started':
      return { ...timeline, thread: event.payload.thread, harness: event.payload.harness }
    case 'turn.started':
      return {
        ...timeline,
        turn: timeline.turn === 'stopping' ? 'stopping' : 'running',
        turns: timeline.turns + 1,
        ended: null,
        plan: [],
      }
    case 'turn.completed': {
      const { state, durationMs } = event.payload
      return {
        ...timeline,
        turn: 'idle',
        requests: [],
        ended: event.payload,
        worked: { ...timeline.worked, [timeline.turns]: { state, durationMs } },
      }
    }
    case 'thread.token-usage.updated':
      return { ...timeline, usage: { used: event.payload.usedTokens, max: event.payload.maxTokens } }
    case 'content.delta': {
      const { streamKind, delta, itemId } = event.payload
      // A prompt comes before its turn starts. A message that comes while a turn runs went into it.
      const inTurn = streamKind === 'user_text' && (timeline.turn === 'running' || timeline.turn === 'stopping')
      return { ...timeline, entries: said(timeline.entries, WHO[streamKind], delta, itemId, timeline.turns, inTurn) }
    }
    case 'item.started':
    case 'item.updated':
    case 'item.completed':
      return { ...timeline, entries: tool(timeline.entries, event.payload, timeline.turns) }
    case 'request.opened':
      return { ...timeline, requests: [...timeline.requests, event.payload] }
    case 'turn.diff.updated': {
      const { turn, unifiedDiff, truncated } = event.payload
      // A reopen sends the last turn's diff again (ADR-0035 decision 8). Only a
      // revert frees a turn's number for a new card.
      if (timeline.entries.some((one) => one.kind === 'diff' && one.turn === turn && !one.reverted)) {
        return timeline
      }
      // A turn's number comes back after a revert, so the id cannot be it.
      const diff: TurnDiff = {
        kind: 'diff',
        id: `diff:${timeline.entries.length}`,
        turn,
        unified: unifiedDiff,
        truncated,
        reverted: false,
      }
      return { ...timeline, entries: [...timeline.entries, diff] }
    }
    case 'thread.reverted': {
      const kept = event.payload.turn
      return {
        ...timeline,
        entries: timeline.entries.map((one) =>
          one.kind === 'diff' && one.turn > kept && !one.reverted ? { ...one, reverted: true } : one,
        ),
      }
    }
    case 'request.resolved':
      return {
        ...timeline,
        requests: timeline.requests.filter((one) => one.requestId !== event.payload.requestId),
      }
    case 'turn.plan.updated':
      return { ...timeline, plan: event.payload.plan }
    case 'thread.commands.updated':
      return { ...timeline, commands: event.payload.commands }
    case 'thread.background.updated':
      return { ...timeline, background: event.payload.tasks }
    case 'thread.metadata.updated':
      return timeline
  }
}

/** A delta joins the message it names, or the last message when it names
 *  none and the same voice is still speaking. */
function said(
  entries: Entry[],
  who: Message['who'],
  delta: string,
  itemId: string | undefined,
  turn: number,
  inTurn: boolean,
): Entry[] {
  const last = entries[entries.length - 1]
  const at =
    itemId === undefined
      ? last?.kind === 'message' && last.who === who
        ? entries.length - 1
        : -1
      : entries.findIndex((one) => one.kind === 'message' && one.id === itemId)
  if (at === -1) {
    const message: Message = { kind: 'message', id: itemId ?? `said:${entries.length}`, who, text: delta, turn }
    return [...entries, inTurn ? { ...message, inTurn } : message]
  }
  // The daemon makes a prompt (`user:<run>…`) whole and without a cursor, so
  // a reopen may send it again (ADR-0035 decision 8); a second copy repeats it.
  if (itemId?.startsWith('user:')) return entries
  const found = entries[at] as Message
  return entries.with(at, { ...found, text: found.text + delta })
}

function tool(entries: Entry[], item: ChatItem, turn: number): Entry[] {
  const at = entries.findIndex((one) => one.kind === 'tool' && one.id === item.itemId)
  if (at === -1) {
    return [
      ...entries,
      {
        kind: 'tool',
        id: item.itemId,
        turn,
        itemType: item.itemType ?? 'dynamic_tool_call',
        status: item.status ?? 'inProgress',
        title: item.title ?? null,
        output: item.output ?? null,
      },
    ]
  }
  const found = entries[at] as Tool
  return entries.with(at, {
    ...found,
    itemType: item.itemType ?? found.itemType,
    status: item.status ?? found.status,
    title: item.title ?? found.title,
    output: item.output ?? found.output,
  })
}
