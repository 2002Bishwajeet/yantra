import { useEffect, useEffectEvent, useReducer, useRef, useState } from 'react'
import { ChatError, openChat, type ChatErrorKind, type ChatSocket } from '@/api/chat'
import { empty, reduce } from '@/screens/session/timeline'
import { alone, share } from './shared'
import { beat, guestChatAddress, VisitError, type VisitErrorKind } from './visit'

/** How often the page says it is still here. The lease ends after 5 minutes of silence. */
export const BEAT_EVERY = 60_000

/** What stops a guest from seeing the session now. */
export type Trouble =
  // The socket did not open and the lease is live: Try again opens another.
  | 'refused'
  // The thread was removed.
  | 'gone'
  // The daemon could not attach the thread and closed the socket, which reopens by itself.
  | 'unreachable'

/** Why the daemon did not take a comment or a turn, as the page draws it. */
export type Refusal = { title: string; error: ChatError }

const REFUSALS: Partial<Record<ChatErrorKind, [title: string, sentence: string]>> = {
  notDriver: [
    'The owner has the controls',
    'The owner has the controls again, so your message started no turn. It is back in the field, and you can send it as a comment.',
  ],
  badFrame: ['Your message was not sent', 'The hub did not take your message. It is back in the field.'],
  busy: [
    'The session was busy',
    'A turn was starting or a revert was running, so your message was not sent. It is back in the field. Send it again in a moment.',
  ],
}

/** The refusal of this guest's own frame, in a guest's words. The daemon's
 *  text is fixed for a guest and says less, so it is not drawn. */
export function refusalOf(kind: ChatErrorKind): Refusal | null {
  const words = REFUSALS[kind]
  return words ? { title: words[0], error: new ChatError(kind, '', words[1]) } : null
}

/** The rest are the owner's: a turn that failed is in the timeline, and
 *  [`refusalOf`] has what the daemon says to a guest's own frame. */
export function troubleOf(kind: ChatErrorKind): Trouble | null {
  switch (kind) {
    case 'refused':
      return 'refused'
    case 'unknownThread':
      return 'gone'
    case 'unreachable':
      return 'unreachable'
    case 'notLoggedIn':
    case 'busy':
    case 'badFrame':
    case 'checkpoint':
    case 'diff':
    case 'stopTask':
    case 'notDriver':
    case 'turnFailed':
      return null
  }
}

/** The heartbeat's refusals that mean this device has no visit any more. */
const OVER: ReadonlySet<VisitErrorKind> = new Set(['ended', 'noPerson'])

/** The guest's socket, the timeline it folds into, and the heartbeat that
 *  keeps the lease (ADR-0048 decisions 3, 4 and 6). It sends a comment, and a
 *  turn while this guest has the controls. `onEnded` runs once, with why, when
 *  the daemon says the visit is over. */
export function useWatch(onEnded: (why: VisitErrorKind) => void) {
  const [timeline, dispatch] = useReducer(reduce, empty)
  const [shared, tell] = useReducer(share, alone)
  const [link, setLink] = useState<'connecting' | 'open'>('connecting')
  const [trouble, setTrouble] = useState<Trouble | null>(null)
  const [refusal, setRefusal] = useState<Refusal | null>(null)
  const [opened, reopen] = useState(0)
  const live = useRef<ChatSocket | null>(null)
  const ended = useEffectEvent(onEnded)

  useEffect(() => {
    let over = false
    // The daemon said `unreachable` and no event followed.
    let unreached = false
    const socket = openChat(guestChatAddress, {
      onOpen: () => {
        setLink('open')
        tell({ type: 'open' })
      },
      onDropped: () => {
        setLink('connecting')
        if (unreached) setTrouble('unreachable')
        check()
      },
      onRestart: () => dispatch({ type: 'reset' }),
      onEvent: (event) => {
        unreached = false
        // The daemon attached the thread again, so it answers.
        if (event.type === 'thread.started') setTrouble(null)
        dispatch({ type: 'event', event })
      },
      onQueue: (queue) => dispatch({ type: 'queue', texts: queue.texts }),
      onComment: (comment) => tell({ type: 'comment', comment }),
      onDriver: (driver) => tell({ type: 'driver', label: driver.label }),
      onError: (error) => {
        const refused = refusalOf(error.kind)
        if (refused) {
          setRefusal(refused)
          dispatch({ type: 'unsent' })
          return
        }
        const next = troubleOf(error.kind)
        if (next === null) return
        // A failed turn says this too, on a socket that stays open, and the
        // timeline has that turn's end. Only the close after it is trouble.
        if (next === 'unreachable') {
          unreached = true
          return
        }
        setTrouble(next)
        // A lease that ended refuses the upgrade, and only the heartbeat can say so.
        if (next === 'refused') check()
      },
    })
    // A beat that got no answer, or no decision, says nothing about the lease.
    function check() {
      beat().catch((error: unknown) => {
        if (over || !(error instanceof VisitError) || !OVER.has(error.kind)) return
        over = true
        socket.close()
        ended(error.kind)
      })
    }
    live.current = socket
    const timer = setInterval(check, BEAT_EVERY)
    const shown = () => {
      if (document.visibilityState !== 'hidden') check()
    }
    document.addEventListener('visibilitychange', shown)
    window.addEventListener('online', check)
    return () => {
      over = true
      clearInterval(timer)
      document.removeEventListener('visibilitychange', shown)
      window.removeEventListener('online', check)
      socket.close()
      live.current = null
    }
  }, [opened])

  return {
    timeline,
    shared,
    link,
    trouble,
    /** Why the daemon did not take the last comment or turn, until the next one goes. */
    refusal,
    /** `false` when the socket is not open, so nothing was sent. */
    comment: (text: string) => {
      if (!live.current?.comment(text)) return false
      setRefusal(null)
      return true
    },
    /** A turn, which the daemon takes only while this guest has the controls. */
    turn: (text: string) => {
      if (!live.current?.send(text)) return false
      setRefusal(null)
      dispatch({ type: 'sent' })
      return true
    },
    /** Opens the socket again. An attach replays the thread, so the timeline starts over. */
    retry: () => {
      setTrouble(null)
      setLink('connecting')
      dispatch({ type: 'reset' })
      reopen((n) => n + 1)
    },
  }
}
