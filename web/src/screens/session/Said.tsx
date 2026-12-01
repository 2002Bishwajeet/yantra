import { Disclosure } from '@/m3/disclosure/Disclosure'
import { Text } from '@/m3/text/Text'
import { ChatMarkdown } from './markdown/ChatMarkdown'
import type { Message } from './timeline'

/** One message of the timeline. `you` labels the prompts with who wrote them, for a
 *  reader who is not that person. No `worktree` draws no editor link. */
export function Said(props: {
  message: Message
  machine: string
  worktree: string | null
  you?: string
}) {
  const { message, machine, worktree, you } = props
  if (message.who === 'thinking') {
    return (
      <Disclosure className="chat__thinking" summary="Thinking" variant="quiet">
        <p>{message.text}</p>
      </Disclosure>
    )
  }
  return (
    <article className="turn" data-who={message.who}>
      {message.who === 'you' && you ? (
        <Text className="turn__label" scale="label-small" tone="variant">
          {you}
        </Text>
      ) : null}
      {message.who === 'you' ? (
        <p className="turn__text">{message.text}</p>
      ) : (
        // ADR-0026 decision 4: GFM, sanitised, and no raw HTML is parsed.
        <div className="turn__text chat__markdown">
          <ChatMarkdown machine={machine} text={message.text} worktree={worktree} />
        </div>
      )}
    </article>
  )
}
