import { partsOf } from '@/multiplayer/shared'

/** The turns that wait for the running one (Y-561). A guest's waits under the guest's label. */
export function Queued(props: { texts: string[]; agent: string }) {
  if (props.texts.length === 0) return null
  return (
    <section aria-label="Queued messages" className="chat__queued">
      <p className="chat__queued-title">Queued, sends when {props.agent} ends</p>
      <ul>
        {props.texts.flatMap(partsOf).map((part, n) => (
          <li key={`${n}:${part.text}`}>
            {part.from ? <span className="chat__queued-from">{part.from}</span> : null}
            {part.text}
          </li>
        ))}
      </ul>
    </section>
  )
}
