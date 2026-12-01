import { partsOf } from '@/multiplayer/shared'

/** The turns that wait for the running one (Y-561). A guest's waits under the guest's label.
 *  `most` is how many a short foot shows; it counts the rest in one line. */
export function Queued(props: { texts: string[]; agent: string; most?: number }) {
  if (props.texts.length === 0) return null
  const parts = props.texts.flatMap(partsOf)
  const shown = parts.slice(0, props.most ?? parts.length)
  const more = parts.length - shown.length
  return (
    <section aria-label="Queued messages" className="chat__queued">
      <p className="chat__queued-title">Queued, sends when {props.agent} ends</p>
      <ul>
        {shown.map((part, n) => (
          <li key={`${n}:${part.text}`}>
            {part.from ? <span className="chat__queued-from">{part.from}</span> : null}
            {part.text}
          </li>
        ))}
      </ul>
      {more > 0 ? <p className="chat__queued-more">{`And ${more} more`}</p> : null}
    </section>
  )
}
