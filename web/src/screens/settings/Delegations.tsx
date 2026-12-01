import { useState } from 'react'
import { Bot, KeyRound, Plus, ShieldAlert } from 'lucide-react'
import type { Delegation, DelegationRefusal, DelegationUse } from '@/api'
import {
  APPROVAL_SAYS,
  MODE_LABEL,
  MODES,
  approvalFailure,
  modeSays,
  useApproveDelegation,
  useDelegations,
  useRevokeDelegation,
  type OfferedMode,
} from '@/api/delegation'
import { loaded, useWorkspaces } from '@/api/hooks'
import { Button } from '@/m3/button/Button'
import { FilterChip } from '@/m3/chip/Chip'
import { Disclosure } from '@/m3/disclosure/Disclosure'
import { EmptyState } from '@/m3/empty-state/EmptyState'
import { ErrorSurface } from '@/m3/error-surface/ErrorSurface'
import { Lead } from '@/m3/lead/Lead'
import { ListItem } from '@/m3/list/List'
import { Segment, Segmented } from '@/m3/segmented/Segmented'
import { Skeleton } from '@/m3/skeleton/Skeleton'
import { Num, Text } from '@/m3/text/Text'
import { TextField } from '@/m3/text-field/TextField'
import { day } from '@/lib/time'
import { Group } from './Group'
import { Sheet } from './Sheet'

const when = (seconds: number) => day(new Date(seconds * 1000))
const clock = (seconds: number) =>
  new Date(seconds * 1000).toLocaleTimeString(undefined, { hour: '2-digit', minute: '2-digit' })

const DAYS = [1, 7, 30] as const
type Days = (typeof DAYS)[number]

const ACTION: Record<DelegationUse['action'], string> = { start: 'Started a turn', steer: 'Steered a turn', stop: 'Stopped a turn' }

function Refused(props: { refusal: DelegationRefusal }) {
  const { refusal } = props
  return (
    <ListItem
      headline={`Refused ${refusal.action}`}
      leading={
        <Lead tone="error">
          <ShieldAlert />
        </Lead>
      }
      supporting={
        <>
          Answered <Num>{refusal.status}</Num> · {refusal.said} · <Num>{when(refusal.at)}</Num>
        </>
      }
    />
  )
}

function Used(props: { use: DelegationUse }) {
  const { use } = props
  return (
    <li className="delegations__use">
      <Text scale="body-medium">
        {ACTION[use.action]} in {use.workspace}
      </Text>
      <Text scale="body-small" tone="variant">
        thread {use.thread.slice(0, 8)}
        {use.promptBytes > 0 ? (
          <>
            {' '}
            · prompt of <Num>{use.promptBytes}</Num> bytes
          </>
        ) : null}{' '}
        · <Num>{when(use.at)}</Num> <Num>{clock(use.at)}</Num>
      </Text>
    </li>
  )
}

/** One delegation: what it lends, then what needs the owner (each refused
 *  call), then its uses behind a disclosure. */
function Lent(props: { delegation: Delegation }) {
  const { delegation } = props
  const { account, workspaces, uses, refused } = delegation
  const revoke = useRevokeDelegation()
  const [asking, setAsking] = useState(false)
  const names = workspaces.map((one) => one.name).join(', ')
  return (
    <>
      <Group
        label={account}
        note={workspaces.map((one) => `${one.name} is ${one.repo} on ${one.machine}`).join(' · ')}
      >
        <ListItem
          headline={`Chat threads in ${names}`}
          leading={
            <Lead tone="tertiary">
              <Bot />
            </Lead>
          }
          stack
          supporting={
            <>
              {MODE_LABEL[delegation.mode]} · ends <Num>{when(delegation.ends)}</Num> · approved with {delegation.passkey}
            </>
          }
          trailing={
            <Button variant="text" tone="error" onClick={() => setAsking(true)} disabled={revoke.isPending}>
              Revoke
            </Button>
          }
        />
        {revoke.error ? (
          <li className="devices__failed">
            <ErrorSurface.Inline error={revoke.error} folded title={`The delegation of ${account} was not revoked`} />
          </li>
        ) : null}
        {refused.map((one, at) => (
          <Refused key={`${one.at}-${at}`} refusal={one} />
        ))}
        {uses.length > 0 ? (
          <li className="delegations__log">
            <Disclosure
              summary={
                <Text scale="body-medium">
                  <Num>{uses.length}</Num> {uses.length === 1 ? 'use' : 'uses'} since the hub started
                </Text>
              }
              variant="quiet"
            >
              <ul className="delegations__uses">
                {uses.map((one, at) => (
                  <Used key={`${one.at}-${at}`} use={one} />
                ))}
              </ul>
            </Disclosure>
          </li>
        ) : null}
      </Group>
      <Sheet
        actions={
          <>
            <Button variant="text" onClick={() => setAsking(false)}>
              Keep it
            </Button>
            <Button
              tone="error"
              onClick={() => {
                setAsking(false)
                revoke.mutate(account)
              }}
            >
              Revoke
            </Button>
          </>
        }
        description={`The next request of ${account} is refused, and the turns it started stop. Its threads and worktrees stay.`}
        onOpenChange={setAsking}
        open={asking}
        title={`Revoke the delegation of ${account}?`}
      />
    </>
  )
}

/** The sheet that makes one (ADR-0049 decision 3). Approve runs a passkey
 *  prompt, and the finish sends these fields again. */
function ApproveSheet(props: { open: boolean; onOpenChange: (open: boolean) => void; hub: string | null }) {
  const { open, onOpenChange, hub } = props
  const workspaces = loaded(useWorkspaces())
  const approve = useApproveDelegation()
  const [account, setAccount] = useState('')
  const [picked, setPicked] = useState<readonly string[]>([])
  const [days, setDays] = useState<Days>(7)
  const [mode, setMode] = useState<OfferedMode>('auto-accept-edits')
  const name = account.trim()
  const ready = name !== '' && picked.length > 0 && !approve.isPending

  const close = (next: boolean) => {
    if (!next) {
      approve.reset()
      setAccount('')
      setPicked([])
      setDays(7)
      setMode('auto-accept-edits')
    }
    onOpenChange(next)
  }
  const submit = () => {
    if (!ready) return
    approve.mutate({ account: name, workspaces: [...picked], days, mode }, { onSuccess: () => close(false) })
  }
  const failure = approve.error ? approvalFailure(approve.error) : null

  return (
    <Sheet
      actions={
        <>
          <Button variant="text" onClick={() => close(false)}>
            Cancel
          </Button>
          <Button disabled={!ready} icon={<KeyRound />} onClick={submit}>
            {approve.isPending ? 'Waiting for the passkey…' : 'Approve'}
          </Button>
        </>
      }
      description="The account starts, steers and stops Chat threads in the workspaces you pick, with no passkey. You see each turn in Chat and answer its requests."
      onOpenChange={close}
      open={open}
      title="Lend Chat threads to an account"
    >
      <form
        className="settings__form"
        onSubmit={(event) => {
          event.preventDefault()
          submit()
        }}
      >
        <TextField
          autoCapitalize="none"
          autoComplete="off"
          autoCorrect="off"
          enterKeyHint="done"
          label="Account on the hub"
          onChange={(event) => setAccount(event.currentTarget.value)}
          spellCheck={false}
          supporting={`A login account on ${hub ?? 'the hub'}, as whoami prints it there.`}
          value={account}
        />
        <div aria-label="Workspaces" className="delegations__field" role="group">
          <Text scale="label-large">Workspaces</Text>
          {workspaces.looked === 'ok' && workspaces.data.length > 0 ? (
            <div className="delegations__picks">
              {workspaces.data.map((one) => (
                <FilterChip
                  key={one.name}
                  onPressedChange={(pressed) =>
                    setPicked((now) => (pressed ? [...now, one.name] : now.filter((other) => other !== one.name)))
                  }
                  pressed={picked.includes(one.name)}
                >
                  {one.name}
                </FilterChip>
              ))}
            </div>
          ) : workspaces.looked === 'pending' ? (
            <Skeleton shape="text" style={{ width: '60%' }} />
          ) : (
            <Text scale="body-small" tone="variant">
              {workspaces.looked === 'failed' ? 'The workspaces could not be read.' : 'No workspace loads yet. Make one first.'}
            </Text>
          )}
          <Text scale="body-small" tone="variant">
            Each one is lent with the machine and the repository it has now. A change to either ends its part.
          </Text>
        </div>
        <div className="delegations__field">
          <Text scale="label-large">Lifetime</Text>
          <Segmented label="Lifetime" onValueChange={(value) => setDays(Number(value) as Days)} value={String(days)}>
            {DAYS.map((one) => (
              <Segment key={one} value={String(one)}>
                {one === 1 ? '1 day' : `${one} days`}
              </Segment>
            ))}
          </Segmented>
        </div>
        <div className="delegations__field">
          <Text scale="label-large">What a turn does with no request</Text>
          <Segmented label="Permission mode" onValueChange={(value) => setMode(value as OfferedMode)} value={mode}>
            {MODES.map((one) => (
              <Segment key={one} value={one}>
                {MODE_LABEL[one]}
              </Segment>
            ))}
          </Segmented>
          <Text aria-live="polite" render={<p />} scale="body-small" tone={mode === 'full-access' ? 'error' : 'variant'}>
            {modeSays(mode, name)}
          </Text>
        </div>
        {approve.error && failure ? (
          <div className="settings__outcome" role="alert">
            <Text render={<p />} scale="body-medium" tone="error" emphasized>
              {APPROVAL_SAYS[failure].title}
            </Text>
            <Text render={<p />} scale="body-small">
              {APPROVAL_SAYS[failure].next}
            </Text>
            {failure === 'other' ? (
              <Text className="settings__said" scale="body-small">
                {approve.error.said}
              </Text>
            ) : null}
          </div>
        ) : null}
      </form>
    </Sheet>
  )
}

/** ADR-0049 decisions 3, 12 and 13: each delegation, what it was refused,
 *  its uses, and the ways to make and to end one. */
export function Delegations() {
  const listed = useDelegations()
  const [lending, setLending] = useState(false)
  if (listed.error) {
    return (
      <ErrorSurface
        eyebrow="Delegations read"
        title="The delegations could not be read"
        error={listed.error}
        reset={() => void listed.refetch()}
      />
    )
  }
  if (!listed.data) {
    return (
      <Group label="Delegations">
        <li aria-busy="true">
          <Skeleton shape="row" />
        </li>
      </Group>
    )
  }
  const { delegations, hub } = listed.data
  return (
    <>
      {delegations.map((one) => (
        <Lent delegation={one} key={one.account} />
      ))}
      <Group
        label="Lend to an account"
        note="A delegation lasts 1, 7 or 30 days. You approve it with your passkey, and you can revoke it at once. Or run yantra delegation list on the hub."
      >
        {delegations.length === 0 ? (
          <li>
            <EmptyState compact title="No account holds a delegation">
              An agent in a hub account can then start Chat threads on your machines, and you watch them here.
            </EmptyState>
          </li>
        ) : null}
        <ListItem
          headline="Chat threads for one hub account"
          leading={
            <Lead tone="primary">
              <Plus />
            </Lead>
          }
          supporting="It starts, steers and stops threads in the workspaces you pick"
          trailing={
            <Button variant="tonal" onClick={() => setLending(true)}>
              Lend
            </Button>
          }
        />
      </Group>
      <ApproveSheet hub={hub} onOpenChange={setLending} open={lending} />
    </>
  )
}
