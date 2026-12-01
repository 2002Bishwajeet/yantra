import { Disclosure } from '@/m3/disclosure/Disclosure'
import { Eyebrow } from '@/m3/text/Text'
import { partsOf } from '@/multiplayer/shared'
import { ChatMarkdown } from './markdown/ChatMarkdown'
import type { Message } from './timeline'

/** One message of the timeline. `you` names who wrote the prompts, for a
 *  reader who is not that person. A guest's turn draws under the guest's
 *  label, not as the element the agent got. No `worktree` draws no editor link. */
export function Said(props: {
  message: Message
  agent: string
  machine: string
  worktree: string | null
  you?: string
}) {
  const { message, agent, machine, worktree, you } = props
  if (message.who === 'thinking') {
    return (
      <Disclosure className="chat__thinking" summary="Thinking" variant="quiet">
        <p>{message.text}</p>
      </Disclosure>
    )
  }
  if (message.who === 'you') {
    return partsOf(message.text).map((part, n) => (
      <article className="turn" data-guest={part.from ? '' : undefined} data-who="you" key={n}>
        <header className="turn__head">
          <Eyebrow>{part.from ?? you ?? 'you'}</Eyebrow>
        </header>
        <p className="turn__text">{part.text}</p>
      </article>
    ))
  }
  return (
    <article className="turn" data-who="agent">
      <header className="turn__head">
        <Eyebrow>{agent}</Eyebrow>
      </header>
      {/* ADR-0026 decision 4: GFM, sanitised, and no raw HTML is parsed. */}
      <div className="turn__text chat__markdown">
        <ChatMarkdown machine={machine} text={message.text} worktree={worktree} />
      </div>
    </article>
  )
}
