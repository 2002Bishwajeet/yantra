import { useEffect, useEffectEvent, useReducer, useState } from 'react'
import { openChat, type ChatErrorKind } from '@/api/chat'
import { empty, reduce } from '@/screens/session/timeline'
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

/** The rest are the owner's: a turn that failed is in the timeline, and a
 *  guest sends no frame that the daemon could refuse. */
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
    case 'turnFailed':
      return null
  }
}

/** The heartbeat's refusals that mean this device has no visit any more. */
const OVER: ReadonlySet<VisitErrorKind> = new Set(['ended', 'noPerson'])

/** The guest's socket, the timeline it folds into, and the heartbeat that
 *  keeps the lease (ADR-0048 decisions 3 and 4). It sends nothing but pings.
 *  `onEnded` runs once, with why, when the daemon says the visit is over. */
export function useWatch(onEnded: (why: VisitErrorKind) => void) {
  const [timeline, dispatch] = useReducer(reduce, empty)
  const [link, setLink] = useState<'connecting' | 'open'>('connecting')
  const [trouble, setTrouble] = useState<Trouble | null>(null)
  const [opened, reopen] = useState(0)
  const ended = useEffectEvent(onEnded)

  useEffect(() => {
    let over = false
    // The daemon said `unreachable` and no event followed.
    let unreached = false
    const socket = openChat(guestChatAddress, {
      onOpen: () => setLink('open'),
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
      onQueue: (queue) => dispatch({ type: 'queue', texts: queue.texts, steering: queue.steering }),
      onError: (error) => {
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
    }
  }, [opened])

  return {
    timeline,
    link,
    trouble,
    /** Opens the socket again. An attach replays the thread, so the timeline starts over. */
    retry: () => {
      setTrouble(null)
      setLink('connecting')
      dispatch({ type: 'reset' })
      reopen((n) => n + 1)
    },
  }
}
