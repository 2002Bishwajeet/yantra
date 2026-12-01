import { lazy, Suspense, useEffect, useState } from 'react'
import { Users } from 'lucide-react'
import { Badge } from '@/m3/badge/Badge'
import { ErrorBoundary } from '@/m3/error-boundary/ErrorBoundary'
import { IconButton } from '@/m3/icon-button/IconButton'
import { useGuests } from './hooks'
import './Guests.css'

// The two sheets stay out of the session chunk (ADR-0048 decision 8).
const loadSheets = () => import('./GuestSheets')
const Sheets = lazy(() => loadSheets().then((it) => ({ default: it.GuestSheets })))

export type GuestSheet = 'invite' | 'panel' | null

export type GuestsProps = {
  workspace: string
  thread: string
  /** Which sheet is open. The thread menu's *Invite a guest* sets it too. */
  sheet: GuestSheet
  onSheet: (sheet: GuestSheet) => void
  /** The thread menu is open, so a press on *Invite a guest* may follow. */
  warm: boolean
}

/** The owner's side of a guest visit (Y-845): a header button that counts who
 *  holds a link or a visit, and the invite sheet and the panel behind it. The
 *  button draws only when somebody is listed, and stays while its panel is
 *  open so the focus has a place to go back to. */
export function Guests(props: GuestsProps) {
  const { workspace, thread, sheet, onSheet, warm } = props
  const listed = useGuests(workspace, thread, false).data ?? []
  const watching = listed.filter((one) => one.opened).length
  const links = listed.length - watching
  // React holds a lazy Suspense reveal back for 300 ms, so a sheet first mounted
  // by the press opens late. Mount it closed when its chunk is in.
  const [armed, setArmed] = useState(false)
  const soon = warm || listed.length > 0
  useEffect(() => {
    if (soon) void loadSheets().then(() => setArmed(true), () => {})
  }, [soon])
  if (sheet && !armed) setArmed(true)

  return (
    <>
      {listed.length > 0 || sheet === 'panel' ? (
        <IconButton
          aria-haspopup="dialog"
          badge={<Badge count={listed.length} label={counted(watching, links)} />}
          label="Guests"
          onClick={() => onSheet('panel')}
          variant={watching > 0 ? 'tonal' : 'standard'}
        >
          <Users />
        </IconButton>
      ) : null}
      {armed ? (
        <div className="guests__slot">
          <ErrorBoundary layout="inline" title="The guest sheet could not be drawn">
            <Suspense fallback={null}>
              <Sheets onSheet={onSheet} sheet={sheet} thread={thread} workspace={workspace} />
            </Suspense>
          </ErrorBoundary>
        </div>
      ) : null}
    </>
  )
}

function counted(watching: number, links: number) {
  const said = [
    watching > 0 ? `${watching} watching` : null,
    links > 0 ? `${links} ${links === 1 ? 'link' : 'links'} not opened` : null,
  ]
  return said.filter(Boolean).join(', ')
}
