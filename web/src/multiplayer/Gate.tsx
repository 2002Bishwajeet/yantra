import { useEffect, type ReactNode } from 'react'
import type { LucideIcon } from 'lucide-react'
import { announce } from '@/m3/live/live'
import { Eyebrow, Text } from '@/m3/text/Text'
import './Gate.css'

export type Gate = { icon: LucideIcon; title: string; why: string; again?: true }

export function GateScreen(props: { gate: Gate; busy?: boolean; action?: ReactNode }) {
  const { gate, busy, action } = props
  const Icon = gate.icon
  const words = `${gate.title}. ${gate.why}`
  useEffect(() => announce(words), [words])
  return (
    <main aria-busy={busy || undefined} className="guest-gate">
      <div className="guest-gate__card">
        <span aria-hidden="true" className="guest-gate__mark">
          <Icon />
        </span>
        <Eyebrow>Yantra guest link</Eyebrow>
        <h1 className="guest-gate__title">{gate.title}</h1>
        <Text className="guest-gate__why" render={<p />} scale="body-medium" tone="variant">
          {gate.why}
        </Text>
        {action ? <div className="guest-gate__actions">{action}</div> : null}
      </div>
    </main>
  )
}
