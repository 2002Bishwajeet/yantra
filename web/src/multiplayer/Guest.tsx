import { useEffect, useRef, useState, type ReactNode } from 'react'
import { CircleQuestionMark, DoorClosed, Eye, Link2Off, type LucideIcon, Users, UserX, WifiOff } from 'lucide-react'
import { LABEL, type RequestOpened, type RequestType } from '@/api/thread'
import { Button } from '@/m3/button/Button'
import { Card } from '@/m3/card/Card'
import { Disclosure } from '@/m3/disclosure/Disclosure'
import { EmptyState } from '@/m3/empty-state/EmptyState'
import { LiveRegion } from '@/m3/live/Live'
import { announce } from '@/m3/live/live'
import { State, type MarkState } from '@/m3/mark/Mark'
import { Eyebrow, Mono, Num, Text } from '@/m3/text/Text'
import { Said } from '@/screens/session/Said'
import type { Timeline, TurnDiff } from '@/screens/session/timeline'
import { filesOf } from '@/screens/session/turnDiff.logic'
import { WorkLog } from '@/screens/session/WorkLog'
import { workRows } from '@/screens/session/workLog.logic'
import { type Trouble, useWatch } from './useWatch'
import { enter, VisitError, type VisitErrorKind } from './visit'
import '@/screens/session/Session.css'
import './Guest.css'

type Gate = { icon: LucideIcon; title: string; why: string; again?: true }

/** One screen for each way a visit does not start, or stops. */
const GATES: Record<VisitErrorKind, Gate> = {
  link: {
    icon: Link2Off,
    title: 'This link is not open',
    why: 'A guest link opens once, and only in its first 30 minutes. Ask the owner for a new one.',
  },
  full: {
    icon: Users,
    title: 'The session is full',
    why: 'Five guests watch this session now. This link still opens when one of them leaves.',
    again: true,
  },
  noPerson: {
    icon: UserX,
    title: 'This device cannot be a guest',
    why: 'Tailscale names no person for this device. Open the link on a device where you are signed in to Tailscale.',
  },
  unasked: {
    icon: CircleQuestionMark,
    title: 'The visit could not be checked',
    why: 'The hub could not confirm who is calling, so it decided nothing. Try again in a moment.',
    again: true,
  },
  network: {
    icon: WifiOff,
    title: 'The hub did not answer',
    why: 'Check that Tailscale is connected on this device, then try again.',
    again: true,
  },
  ended: {
    icon: DoorClosed,
    title: 'The visit ended',
    why: 'A visit ends when the owner ends it, at its time limit, or 5 minutes after this page closes. Ask the owner for a new link to come back.',
  },
}

function GateScreen(props: { gate: Gate; busy?: boolean; action?: ReactNode }) {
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

const JOINING: Gate = { icon: Eye, title: 'Opening the session', why: 'This takes a moment.' }

const ASKS: Record<RequestType, string> = {
  exec_command_approval: 'wants to run a command',
  file_change_approval: 'wants to change a file',
  file_read_approval: 'wants to read a file',
  dynamic_tool_call: 'wants to use a tool',
}

/** The request the agent waits on. A guest never answers one (ADR-0048 decision 7), so it has no button. */
function Waits(props: { request: RequestOpened; agent: string; more: number }) {
  const { request, agent, more } = props
  const asks = request.questions?.length ? 'asks the owner a question' : ASKS[request.requestType]
  const what = request.questions?.[0]?.question ?? request.detail
  return (
    <Card className="guest__waits" render={<section aria-label="Waiting for the owner" />} surface="tertiary">
      <Eyebrow>Waiting for the owner</Eyebrow>
      <Text render={<p />} scale="title-medium">{`${agent} ${asks}`}</Text>
      {request.title ? <Mono className="chat__code">{request.title}</Mono> : null}
      {what ? (
        <Text render={<p />} scale="body-medium">
          {what}
        </Text>
      ) : null}
      <Text render={<p />} scale="body-small">
        {more > 0 ? `${more} more ${more === 1 ? 'request waits' : 'requests wait'}. ` : ''}Only the owner can answer.
      </Text>
    </Card>
  )
}

/** What one turn changed, as file names. The diff itself is the owner's panel. */
function Changed({ diff }: { diff: TurnDiff }) {
  const files = filesOf(diff.unified)
  if (files.length === 0) return null
  return (
    <Card
      className="chat__diff"
      data-reverted={diff.reverted ? '' : undefined}
      render={<article aria-label={`What turn ${diff.turn} changed`} />}
      surface="low"
    >
      <Disclosure
        action="Files"
        summary={
          <span className="chat__diff-summary">
            {/* The spaces keep the words apart in the trigger's name. */}
            <Eyebrow>Changed files</Eyebrow> <Num>{files.length}</Num>{' '}
            {diff.reverted ? <span className="chat__diff-reverted">Reverted</span> : null}
          </span>
        }
      >
        <ul aria-label="Changed files" className="chat__diff-files">
          {files.map((file) => (
            <li key={file}>
              <Text scale="body-small">{file}</Text>
            </li>
          ))}
        </ul>
      </Disclosure>
    </Card>
  )
}

/** What the session does now, as the one line a guest reads first. */
function nowOf(timeline: Timeline, trouble: Trouble | null): { state: MarkState; text: string } {
  if (trouble === 'unreachable') {
    return { state: 'unknown', text: 'The session cannot be reached now. This page tries again.' }
  }
  if (timeline.requests.length > 0) return { state: 'needs', text: 'The agent waits for the owner' }
  if (timeline.turn !== 'idle') return { state: 'running', text: 'The agent is working' }
  if (timeline.ended?.state === 'failed') return { state: 'failed', text: 'The last turn failed' }
  if (timeline.ended?.state === 'cancelled') return { state: 'idle', text: 'The owner stopped the turn' }
  if (timeline.ended?.state === 'completed') return { state: 'done', text: 'The agent finished' }
  return { state: 'idle', text: timeline.entries.length > 0 ? 'No turn is running' : 'Nothing asked yet' }
}

/** The thread's live timeline, read-only: no composer, no answer, no revert,
 *  no stop, no link to a route and no machine name (ADR-0048 decision 4). */
function Watching(props: { title: string | null; onEnded: (why: VisitErrorKind) => void }) {
  const { timeline, link, trouble, retry } = useWatch(props.onEnded)
  const agent = timeline.harness ? LABEL[timeline.harness] : 'The agent'
  const rows = workRows(timeline, false)
  const end = useRef<HTMLDivElement>(null)
  const pinned = useRef(true)
  const now = nowOf(timeline, trouble)
  const request = timeline.requests[0]

  // A reader who scrolled up is not dragged down by every delta, as in the owner's chat.
  useEffect(() => {
    const foot = end.current
    if (!foot || typeof IntersectionObserver === 'undefined') return
    const watching = new IntersectionObserver((seen) => {
      pinned.current = seen[seen.length - 1]?.isIntersecting ?? true
    })
    watching.observe(foot)
    return () => watching.disconnect()
  }, [])
  useEffect(() => {
    if (pinned.current) end.current?.scrollIntoView?.({ block: 'end' })
  }, [timeline.entries, timeline.requests])

  const live = link === 'open' && trouble === null
  return (
    <main className="guest">
      <header className="guest__bar">
        <div className="guest__in guest__head">
          <div className="guest__name">
            <Eyebrow>Guest view</Eyebrow>
            <h1 className="guest__title m3-clip">{props.title?.trim() || 'Shared session'}</h1>
          </div>
          <State className="guest__link" state={live ? 'running' : 'unknown'}>
            {live ? 'Live' : trouble === 'gone' ? 'Closed' : 'Connecting'}
          </State>
        </div>
      </header>
      <section aria-label="Conversation" className="guest__in guest__turns chat__turns">
        {trouble === 'gone' ? (
          <EmptyState state="unknown" title="This session was removed">
            The owner removed it, so there is nothing more to watch.
          </EmptyState>
        ) : trouble === 'refused' ? (
          <EmptyState
            action={
              <Button onClick={retry} variant="tonal">
                Try again
              </Button>
            }
            state="unknown"
            title="The session did not open"
          >
            The hub refused the connection.
          </EmptyState>
        ) : (
          rows.map((row) =>
            row.kind === 'work' ? (
              <WorkLog
                harness={timeline.harness}
                key={row.id}
                said={(message) => <Said agent={agent} machine="" message={message} worktree={null} />}
                work={row}
              />
            ) : row.entry.kind === 'message' ? (
              <Said agent={agent} key={row.entry.id} machine="" message={row.entry} worktree={null} you="Owner" />
            ) : row.entry.kind === 'diff' ? (
              <Changed diff={row.entry} key={row.entry.id} />
            ) : null,
          )
        )}
      </section>
      <footer className="guest__now">
        <div className="guest__in guest__foot">
          {request ? <Waits agent={agent} more={timeline.requests.length - 1} request={request} /> : null}
          <p className="guest__status" role="status">
            <State state={now.state}>{now.text}</State>
          </p>
          <Text render={<p />} scale="body-small" tone="variant">
            You watch this session. Only the owner can send a message.
          </Text>
        </div>
      </footer>
      {/* After the footer, so the end of the page is the end a pinned reader is carried to. */}
      <div ref={end} />
    </main>
  )
}

type Stage = { at: 'joining' } | { at: 'watching'; title: string | null } | { at: 'stopped'; kind: VisitErrorKind }

/** The guest page of `/join/<code>` (ADR-0048 decisions 1 to 4). It opens the
 *  link, then shows one thread. It has no router, so no other route exists here. */
export function Guest({ code }: { code: string }) {
  const [stage, setStage] = useState<Stage>({ at: 'joining' })
  const [tries, setTries] = useState(0)

  useEffect(() => {
    let current = true
    enter(code).then(
      (visit) => {
        if (current) setStage({ at: 'watching', title: visit.title })
      },
      (error: unknown) => {
        if (current) setStage({ at: 'stopped', kind: error instanceof VisitError ? error.kind : 'unasked' })
      },
    )
    return () => {
      current = false
    }
  }, [code, tries])

  const again = () => {
    setStage({ at: 'joining' })
    setTries((n) => n + 1)
  }
  return (
    <>
      <LiveRegion />
      {stage.at === 'watching' ? (
        <Watching onEnded={(kind) => setStage({ at: 'stopped', kind })} title={stage.title} />
      ) : stage.at === 'joining' ? (
        <GateScreen busy gate={JOINING} />
      ) : (
        <GateScreen
          action={GATES[stage.kind].again ? <Button onClick={again} size="m">Try again</Button> : undefined}
          gate={GATES[stage.kind]}
        />
      )}
    </>
  )
}
