import { useEffect, useId, useRef, useState } from 'react'
import { ChevronDown } from 'lucide-react'
import type { ChatComment } from '@/api/thread'
import { Button } from '@/m3/button/Button'
import { announce } from '@/m3/live/live'
import { Eyebrow, Num } from '@/m3/text/Text'
import './Comments.css'

/** The comments of a thread that has a guest (ADR-0048 decision 6). Each has
 *  the label the daemon wrote; `me` is the reader's own, drawn as *You*. The
 *  tray shows the newest one, and *All* opens the rest, the newest last.
 *  Nothing draws while there is none. */
export function Comments(props: { comments: ChatComment[]; me: string }) {
  const { comments, me } = props
  const [all, setAll] = useState(false)
  const id = useId()
  const list = useRef<HTMLOListElement>(null)
  const last = comments[comments.length - 1]
  const many = comments.length > 1
  // One comment has no rest to hide, so it shows whole.
  const open = all || !many
  useEffect(() => {
    if (last && last.from !== me) announce(`${last.from} commented: ${last.text}`)
  }, [last, me])
  // The newest comment is the one to read, so the open list stays at its end.
  useEffect(() => {
    const box = list.current
    if (box) box.scrollTop = box.scrollHeight
  }, [last, open])
  if (!last) return null
  return (
    <section aria-label="Comments" className="comments" data-open={open ? '' : undefined}>
      <p className="comments__title">
        <Eyebrow>Comments</Eyebrow>
        {many ? <Num>{comments.length}</Num> : null}
      </p>
      {many ? (
        <Button
          aria-controls={id}
          aria-expanded={all}
          aria-label={`All ${comments.length} comments`}
          className="comments__all"
          onClick={() => setAll(!all)}
          variant="text"
        >
          All
          <ChevronDown aria-hidden="true" className="comments__chevron" />
        </Button>
      ) : null}
      {/* The open list scrolls, so a keyboard must reach it. */}
      <ol
        aria-label={open ? 'Comments, newest last' : 'The newest comment'}
        className="comments__list"
        id={id}
        ref={list}
        tabIndex={open ? 0 : undefined}
      >
        {(open ? comments : [last]).map((one) => (
          <li className="comments__one" data-mine={one.from === me ? '' : undefined} key={one.seq}>
            <span className="comments__from">{one.from === me ? 'You' : one.from}</span>
            <span className="comments__text">{one.text}</span>
          </li>
        ))}
      </ol>
    </section>
  )
}
