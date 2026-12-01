import { CloudOff, TriangleAlert } from 'lucide-react'
import { Button } from '@/m3/button/Button'
import { LiveRegion } from '@/m3/live/Live'
import { type Gate, GateScreen } from './Gate'

/** Every way the guest page itself is not on the screen. */
export type GuestFailure =
  // The page's code did not arrive from the hub.
  | 'chunk'
  // The page threw while it drew.
  | 'broke'

const FAILED: Record<GuestFailure, Gate> = {
  chunk: {
    icon: CloudOff,
    title: 'This page did not load',
    why: 'The hub did not send this page. Check that Tailscale is connected on this device, then reload.',
  },
  broke: {
    icon: TriangleAlert,
    title: 'This page stopped working',
    why: 'Something on this page broke. Reload to open the session again.',
  },
}

/** What `/join/<code>` shows in place of a guest page that did not draw. It
 *  imports nothing of that page, and it never shows the error: an error can
 *  name a path or a machine. A reload finds the lease the visit still holds. */
export function GuestFailed({ kind, reload }: { kind: GuestFailure; reload?: () => void }) {
  return (
    <>
      <LiveRegion />
      <GateScreen
        action={
          <Button onClick={reload ?? (() => location.reload())} size="m">
            Reload
          </Button>
        }
        gate={FAILED[kind]}
      />
    </>
  )
}
