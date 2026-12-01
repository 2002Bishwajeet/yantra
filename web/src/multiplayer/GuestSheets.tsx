import { useState } from 'react'
import { ExternalLink, Share2, UserPlus } from 'lucide-react'
import type { Guest, GuestInvite } from '@/api'
import { Button } from '@/m3/button/Button'
import { Copyable } from '@/m3/copyable/Copyable'
import { Disclosure } from '@/m3/disclosure/Disclosure'
import { ErrorSurface } from '@/m3/error-surface/ErrorSurface'
import { List, ListItem } from '@/m3/list/List'
import { State, type MarkState } from '@/m3/mark/Mark'
import { Segment, Segmented } from '@/m3/segmented/Segmented'
import { Num, Text } from '@/m3/text/Text'
import { elapsed } from '@/screens/fleet/clock'
import { Sheet } from '@/screens/settings/Sheet'
import type { GuestSheet } from './Guests'
import { told, useDriver, useEndGuest, useGuests, useInvite } from './hooks'

/** Where the owner shares the hub with a friend, once for each friend (ADR-0048 decision 1). */
const ADMIN = 'https://login.tailscale.com/admin/machines'

const CAPS: GuestInvite['hours'][] = [1, 4, 8]

export type GuestSheetsProps = {
  workspace: string
  thread: string
  sheet: GuestSheet
  onSheet: (sheet: GuestSheet) => void
}

/** The invite sheet and the guest panel: a bottom sheet on a phone and a
 *  dialog on a wider screen. Both load in one chunk, on the first press. */
export function GuestSheets(props: GuestSheetsProps) {
  const { workspace, thread, sheet, onSheet } = props
  return (
    <>
      <InviteSheet onOpenChange={(open) => onSheet(open ? 'invite' : null)} open={sheet === 'invite'} thread={thread} workspace={workspace} />
      <GuestsPanel
        onInvite={() => onSheet('invite')}
        onOpenChange={(open) => onSheet(open ? 'panel' : null)}
        open={sheet === 'panel'}
        thread={thread}
        workspace={workspace}
      />
    </>
  )
}

type Opened = { workspace: string; thread: string; open: boolean; onOpenChange: (open: boolean) => void }

/** The owner picks how long the visit may last, makes the link and sends it.
 *  The link holds the code, so it lives in this sheet and goes when it closes. */
function InviteSheet(props: Opened) {
  const { workspace, thread, open, onOpenChange } = props
  const invite = useInvite(workspace, thread)
  const [hours, setHours] = useState<GuestInvite['hours']>(1)
  const made = invite.data
  // A closed sheet forgets the link, and the next one starts at the least access again.
  const close = (next: boolean) => {
    if (!next) {
      invite.reset()
      setHours(1)
    }
    onOpenChange(next)
  }
  return (
    <Sheet
      actions={
        <Button onClick={() => close(false)} variant="text">
          {made ? 'Done' : 'Cancel'}
        </Button>
      }
      description="A guest watches this thread from a device of their own. You can end the visit at any time."
      onOpenChange={close}
      open={open}
      title="Invite a guest"
    >
      <div className="guests__sheet">
        {made ? (
          <Link capped={hours} url={made.url} />
        ) : (
          <>
            <div className="guests__cap">
              <Text scale="label-large">
                The visit may last
              </Text>
              <Segmented
                label="The visit may last"
                onValueChange={(value) => setHours(Number(value) as GuestInvite['hours'])}
                value={String(hours)}
              >
                {CAPS.map((cap) => (
                  <Segment key={cap} value={String(cap)}>
                    {cap} h
                  </Segment>
                ))}
              </Segmented>
            </div>
            <Button disabled={invite.isPending} icon={<UserPlus />} onClick={() => invite.mutate(hours)} size="m">
              {invite.isPending ? 'Making the link…' : 'Make link'}
            </Button>
            {invite.error ? <ErrorSurface.Inline error={invite.error} title="The link could not be made" /> : null}
          </>
        )}
      </div>
    </Sheet>
  )
}

/** The link, how to send it, and the step a new friend needs once. */
function Link(props: { url: string; capped: GuestInvite['hours'] }) {
  const { url, capped } = props
  const [failed, setFailed] = useState(false)
  const share = async () => {
    setFailed(false)
    try {
      await navigator.share({ title: 'A guest link to a Yantra thread', url })
    } catch (cause) {
      if (!(cause instanceof DOMException && cause.name === 'AbortError')) setFailed(true)
    }
  }
  return (
    <>
      <Copyable hero text={url} what="the guest link" />
      {typeof navigator.share === 'function' ? (
        <div className="guests__actions">
          <Button icon={<Share2 />} onClick={() => void share()} variant="tonal">
            Share
          </Button>
        </div>
      ) : null}
      {failed ? (
        <Text render={<p />} aria-live="polite" scale="body-small" tone="variant">
          Sharing failed. Copy still works.
        </Text>
      ) : null}
      <Text render={<p />} scale="body-medium" tone="variant">
        The link opens once, within 30 minutes. The visit ends 5 minutes after the guest closes the page, or after {capped} h.
      </Text>
      <Disclosure action="Show steps" summary={<Text scale="label-large">First visit for this friend?</Text>}>
        <Shared url={url} />
      </Disclosure>
    </>
  )
}

/** The one-time Tailscale share. The hub's name and port come from the link,
 *  because the daemon made it from the address it serves. */
function Shared(props: { url: string }) {
  const { hostname, port } = new URL(props.url)
  return (
    <div className="guests__help">
      <Text render={<p />} scale="body-medium">
        Share this hub with your friend in Tailscale, once. After that, each visit needs only a link.
      </Text>
      <Text render={<ol />} className="guests__steps" scale="body-medium">
        <li>Open the Tailscale admin console.</li>
        <li>
          Find <strong>{hostname.split('.')[0]}</strong> in the list of machines.
        </li>
        <li>Press Share, and send the invite to your friend.</li>
      </Text>
      <Button icon={<ExternalLink />} render={<a href={ADMIN} rel="noreferrer" target="_blank" />} variant="outlined">
        Open the admin console
      </Button>
      <Text render={<p />} scale="body-small" tone="variant">
        Your friend needs a Tailscale account that owns its tailnet. A new free account does. The link opens on port{' '}
        {port || '443'} of {hostname}, so your tailnet policy must let a shared user reach that port.
      </Text>
    </div>
  )
}

/** Who drives and who watches, with *End* for each link and each visit, and
 *  the controls: *Pass the controls* for a guest who watches, *Take back* for
 *  the one who drives (ADR-0048 decision 6). The list polls while the panel is
 *  open, so a guest who leaves goes from it. */
function GuestsPanel(props: Opened & { onInvite: () => void }) {
  const { workspace, thread, open, onOpenChange, onInvite } = props
  const guests = useGuests(workspace, thread, open)
  const end = useEndGuest(workspace, thread)
  const drive = useDriver(workspace, thread)
  const listed = guests.data
  const driver = listed?.find((one) => one.driving)
  const busy = end.isPending || drive.isPending
  const controls = (guest: Guest) => {
    // The controls go to the guest, or back to the owner from the guest who has them.
    const to = guest.driving ? null : guest.id
    const moving = drive.isPending && drive.variables === to
    return (
      <Button
        aria-label={guest.driving ? `Take the controls back from ${guest.label}` : `Pass the controls to ${guest.label}`}
        disabled={busy}
        onClick={() => drive.mutate(to)}
        variant="tonal"
      >
        {guest.driving ? (moving ? 'Taking back…' : 'Take back') : moving ? 'Passing…' : 'Pass the controls'}
      </Button>
    )
  }
  return (
    <Sheet
      actions={
        <>
          <Button icon={<UserPlus />} onClick={onInvite} variant="tonal">
            Invite a guest
          </Button>
          <Button onClick={() => onOpenChange(false)} variant="text">
            Done
          </Button>
        </>
      }
      description={
        driver
          ? `${driver.label} has the controls, and you approve each step. Take them back at any time.`
          : 'You drive this thread. A guest watches, and sends messages only when you pass the controls.'
      }
      onOpenChange={onOpenChange}
      open={open}
      title="Guests"
    >
      <div className="guests__sheet">
        <List aria-label="On this thread">
          <ListItem headline={<Who driving={!driver} name="You" />} />
          {listed?.map((guest) => (
            <ListItem
              headline={
                guest.opened ? <Who driving={guest.driving} name={guest.label ?? 'Guest'} /> : <Who name="Guest link" />
              }
              key={guest.id}
              stack={guest.opened}
              supporting={<Num>{told(guest)}</Num>}
              trailing={
                <>
                  {guest.opened ? controls(guest) : null}
                  <Button
                  aria-label={
                    guest.opened
                      ? `End the visit that began ${elapsed(guest.since)} ago`
                      : `End the link that you made ${elapsed(guest.since)} ago`
                  }
                  disabled={busy}
                  onClick={() => end.mutate(guest.id)}
                  tone="error"
                  variant="text"
                >
                  {end.isPending && end.variables === guest.id ? 'Ending…' : 'End'}
                </Button>
                </>
              }
            />
          ))}
        </List>
        {listed?.length === 0 ? (
          <Text render={<p />} scale="body-medium" tone="variant">
            No guest holds a link or a visit to this thread.
          </Text>
        ) : null}
        {guests.error ? (
          <ErrorSurface.Inline error={guests.error} reset={() => void guests.refetch()} title="The guests could not be read" />
        ) : null}
        {end.error ? <ErrorSurface.Inline error={end.error} title="The visit could not be ended" /> : null}
        {drive.error ? (
          <ErrorSurface.Inline
            error={drive.error}
            title={drive.variables === null ? 'The controls were not taken back' : 'The controls were not passed'}
          />
        ) : null}
      </div>
    </Sheet>
  )
}

/** A row's name with what that person is doing: a mark and a word, never colour alone.
 *  No `driving` is a link that nobody opened. */
function Who(props: { name: string; driving?: boolean }) {
  const { name, driving } = props
  const [state, word]: [MarkState, string] =
    driving === undefined ? ['unknown', 'Not opened'] : driving ? ['running', 'Driving'] : ['idle', 'Watching']
  return (
    <span className="guests__who">
      {name}
      <State size="small" state={state}>
        {word}
      </State>
    </span>
  )
}
