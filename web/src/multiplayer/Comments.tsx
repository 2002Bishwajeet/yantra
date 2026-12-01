import { useEffect, useRef } from 'react'
import type { ChatComment } from '@/api/thread'
import { announce } from '@/m3/live/live'
import { Eyebrow } from '@/m3/text/Text'
import './Comments.css'

/** The comments of a thread that has a guest (ADR-0048 decision 6), the
 *  newest last. Each has the label the daemon wrote; `me` is the reader's own,
 *  drawn as *You*. Nothing draws while there is none. */
export function Comments(props: { comments: ChatComment[]; me: string }) {
  const { comments, me } = props
  const list = useRef<HTMLOListElement>(null)
  const last = comments[comments.length - 1]
  // The newest comment is the one to read, so the list stays at its end.
  useEffect(() => {
    const box = list.current
    if (box) box.scrollTop = box.scrollHeight
    if (last && last.from !== me) announce(`${last.from} commented: ${last.text}`)
  }, [last, me])
  if (comments.length === 0) return null
  return (
    <section aria-label="Comments" className="comments">
      <Eyebrow>Comments</Eyebrow>
      {/* It scrolls, so a keyboard must reach it. */}
      <ol aria-label="Comments, newest last" className="comments__list" ref={list} tabIndex={0}>
        {comments.map((one) => (
          <li className="comments__one" data-mine={one.from === me ? '' : undefined} key={one.seq}>
            <span className="comments__from">{one.from === me ? 'You' : one.from}</span>
            <span className="comments__text">{one.text}</span>
          </li>
        ))}
      </ol>
    </section>
  )
}
