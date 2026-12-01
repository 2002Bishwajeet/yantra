/*
 * The breadcrumb with a thread menu and the actions at the right adapt T3 Code's chat header:
 * https://github.com/pingdotgg/t3code/blob/810e8f62/apps/web/src/components/chat/ChatHeader.tsx
 * The grouping and the status marks adapt its thread list, as threads.ts says.
 * Copyright (c) 2026 T3 Tools Inc. Used under the MIT licence; the full text is in
 * THIRD_PARTY_NOTICES.md at the repository root.
 */
import { useEffect, useId, useRef, useState, type RefObject } from 'react'
import { createPortal } from 'react-dom'
import { useQuery } from '@tanstack/react-query'
import { Link, useNavigate } from '@tanstack/react-router'
import { ChevronDown, Diff, Plus, SquareTerminal, UserPlus } from 'lucide-react'
import type { ChatTarget } from '@/api/chat'
import { startedBy } from '@/api/delegation'
import { useGithub, useGithubReadiness } from '@/api/hooks'
import { useThreads } from '@/api/mutations'
import { aboutQuery, useThreadStates } from '@/api/queries'
import { grant } from '@/lib/github'
import { Guests, type GuestSheet } from '@/multiplayer/Guests'
import { ConnectSheet } from '@/screens/settings/ConnectSheet'
import { useTick } from '@/useTick'
import { EmptyState } from '@/m3/empty-state/EmptyState'
import { ErrorSurface } from '@/m3/error-surface/ErrorSurface'
import { IconButton } from '@/m3/icon-button/IconButton'
import { State } from '@/m3/mark/Mark'
import { Menu, MenuItem, MenuLinkItem, MenuPopup, MenuSeparator, MenuTrigger } from '@/m3/menu/Menu'
import { Skeleton } from '@/m3/skeleton/Skeleton'
import { Text } from '@/m3/text/Text'
import { useRegisterLoopCommands } from '@/shell/loopCommands'
import { Checks } from './Checks'
import { GitActions } from './GitActions'
import { HomeHeader } from './HomeHeader'
import { elapsed, groupThreads, presenceWord, prMark, readOnlyWhy, threadTitle } from './threads'

export type ChatHeaderProps = {
  /** A home chat draws the thread menu, with Remove inside it, and no git (ADR-0046). */
  target: ChatTarget
  /** The thread the daemon named for this chat; null until it has. */
  thread: string | null
  /** `?thread=`: the chat to continue, known before the daemon names it. */
  urlThread?: string
  busy: boolean
  /** Turn diffs in the timeline, for the git quick action. */
  diffs: number
  diff: { open: boolean; onToggle: () => void; onRefresh: () => void }
  diffRef: RefObject<HTMLButtonElement | null>
  /** Y-498: the drawer with a shell in the thread's worktree. */
  terminal: { open: boolean; onToggle: () => void }
  terminalRef: RefObject<HTMLButtonElement | null>
  /** The polite note a comment added from the diff leaves. */
  added: boolean
  /** The page's tab bar. Undefined draws the header in place; null draws nothing, for a tab that is not Chat. */
  into?: HTMLElement | null
  /** Fix with agent: put this block in the composer, and send nothing. */
  onFix: (block: string) => void
  /** Why the open thread is read-only as the list read it (ADR-0045), or null. */
  onReadOnly?: (why: string | null) => void
}

export function ChatHeader(props: ChatHeaderProps) {
  const { target, thread, urlThread, busy, into } = props
  if (target.kind === 'home') {
    return <HomeHeader busy={busy} into={into} machine={target.machine} thread={thread} urlThread={urlThread} />
  }
  return <WorkspaceHeader {...props} workspace={target.workspace} />
}

/** Y-633: the Chat tab's top line. The threads read on mount and on Refresh, and never poll:
 *  each read is an ssh to the machine and a call to GitHub (Y-489). */
function WorkspaceHeader(props: ChatHeaderProps & { workspace: string }) {
  const { workspace, thread, urlThread, busy, diffs, diff, diffRef, terminal, terminalRef, added, into, onFix, onReadOnly } =
    props
  const active = thread ?? urlThread ?? null
  const threads = useThreads(workspace)
  const { mutate } = threads
  const navigate = useNavigate()
  // A refresh keeps the last list on screen until the new one lands.
  const [shown, setShown] = useState(threads.data)
  if (threads.data && threads.data !== shown) setShown(threads.data)
  useEffect(() => mutate(), [mutate, workspace])
  // The chat named a thread the list has not seen: read once more, but once per thread.
  const tried = useRef(active)
  useEffect(() => {
    if (!active || !shown || tried.current === active) return
    if (!shown.some((one) => one.id === active)) mutate()
    tried.current = active
  }, [active, shown, mutate])

  // The live read polls only while the menu is open, and the clock ticks only then too.
  const [open, setOpen] = useState(false)
  const states = useThreadStates(workspace, open)
  const now = useTick(open)
  const live = states.data
  // The socket knows the open thread best, then the daemon's memory, then the list's read.
  const listed = shown?.map((one) => {
    const read = live?.find((state) => state.id === one.id) ?? one
    if (one.id !== active) return { ...one, state: read.state, since: read.since }
    return { ...one, state: busy ? ('working' as const) : ('idle' as const), since: busy ? read.since : null }
  })

  const current = listed?.find((one) => one.id === active)
  const pr = thread ? shown?.find((one) => one.id === thread)?.pr : undefined
  const title = current ? threadTitle(current) : active ? 'Thread' : 'New thread'
  const readOnly = readOnlyWhy(current)
  useEffect(() => onReadOnly?.(readOnly), [onReadOnly, readOnly])
  // ADR-0049 decision 11: a thread a delegate opened says who started it. About names the hub,
  // and it is read only when such a thread is listed.
  const about = useQuery({ ...aboutQuery(), enabled: shown?.some((one) => one.openedBy) ?? false }).data
  const lent = current?.openedBy ? startedBy(current.openedBy, about) : null
  const groupId = useId()
  const noTerminal = useId()
  // The daemon's per-thread PR reason names the CLI when no grant is held, so the menu says it once and offers the sign-in (Y-753).
  const unconnected = grant(useGithub().data, useGithubReadiness()).kind === 'none'
  const [connecting, setConnecting] = useState(false)
  const [guestSheet, setGuestSheet] = useState<GuestSheet>(null)

  useRegisterLoopCommands(into === null ? [] : [{ id: 'diff', disabled: false, reason: null }], () => diff.onToggle())
  if (into === null) return null

  const header = (
    <header className="chat__header">
      <nav aria-label="Thread" className="chat__crumbs">
        {into === undefined ? (
          <>
            <Text className="chat__crumb" scale="label-large" tone="variant">
              {workspace}
            </Text>
            <span aria-hidden="true">/</span>
          </>
        ) : null}
        <Menu onOpenChange={setOpen}>
          <MenuTrigger
            className="chat__title m3-interactive"
            aria-label={lent ? `Threads, ${title}, ${lent}` : `Threads, ${title}`}
          >
            <span className="chat__title-text">{title}</span>
            <ChevronDown aria-hidden="true" />
          </MenuTrigger>
          <MenuPopup align="start" className="chat__threads">
            {active ? (
              <MenuLinkItem
                render={
                  <Link
                    activeOptions={{ exact: true, includeSearch: true }}
                    params={{ name: workspace }}
                    search={{ view: 'chat' }}
                    to="/w/$name"
                  />
                }
              >
                <Plus aria-hidden="true" />
                New thread
              </MenuLinkItem>
            ) : null}
            {threads.isPending && !shown ? (
              <div aria-busy="true" className="threads__pending">
                <Skeleton shape="text" style={{ width: '50%' }} />
                <Skeleton shape="text" style={{ width: '35%' }} />
              </div>
            ) : null}
            {threads.error ? (
              <ErrorSurface.Inline
                action={
                  <MenuItem closeOnClick={false} onClick={() => mutate()}>
                    Try again
                  </MenuItem>
                }
                error={threads.error}
                title="The threads could not be listed"
              />
            ) : null}
            {states.error ? (
              <ErrorSurface.Inline error={states.error} title="The thread states could not be read" />
            ) : null}
            {shown && shown.length === 0 ? (
              <EmptyState title="No threads yet">Send a message in Chat to start one.</EmptyState>
            ) : null}
            {listed
              ? groupThreads(listed).map((group) => (
                  <div aria-labelledby={`${groupId}-${group.title}`} className="threads__group" key={group.title} role="group">
                    <Text id={`${groupId}-${group.title}`} scale="body-small" tone="variant">
                      {group.title}
                    </Text>
                    {group.items.map((one) => {
                      const mark = prMark(one.pr)
                      const name = threadTitle(one)
                      const isWorking = one.state === 'working'
                      const doing = isWorking ? (one.since === null ? 'Working' : `Working · ${elapsed(one.since, now)}`) : 'Idle'
                      const presence = presenceWord(one, now)
                      const by = one.openedBy ? startedBy(one.openedBy, about) : null
                      return (
                        <MenuLinkItem
                          aria-current={one.id === active ? 'true' : undefined}
                          aria-label={`${name}${by ? `, ${by}` : ''}${one.from ? `, from ${one.from}` : ''}${presence ? `, ${presence}` : ''}, ${doing}, ${mark.word}`}
                          className="threads__row"
                          key={one.id}
                          render={
                            <Link params={{ name: workspace }} replace search={{ view: 'chat', thread: one.id }} to="/w/$name" />
                          }
                        >
                          <span className="threads__title">{name}</span>
                          {by ? (
                            <Text className="threads__by" scale="body-small" tone="variant">
                              {by}
                            </Text>
                          ) : null}
                          {one.from ? (
                            <Text className="threads__from" scale="body-small" tone="variant">
                              from {one.from}
                            </Text>
                          ) : null}
                          {presence ? (
                            <State className="threads__presence" state={one.presence === 'gone' ? 'failed' : 'unknown'}>
                              {presence}
                            </State>
                          ) : null}
                          <State className="threads__doing" state={isWorking ? 'running' : 'idle'}>
                            {doing}
                          </State>
                          <State className="threads__pr" state={mark.state}>
                            {mark.word}
                          </State>
                          {one.pr.state === 'unknown' && !presence && !unconnected ? (
                            <Text className="threads__said" scale="body-small" tone="variant">
                              {one.pr.said}
                            </Text>
                          ) : null}
                        </MenuLinkItem>
                      )
                    })}
                  </div>
                ))
              : null}
            {unconnected ? (
              <div aria-labelledby={`${groupId}-github`} className="threads__group" role="group">
                <Text id={`${groupId}-github`} scale="body-small" tone="variant">
                  GitHub is not connected
                </Text>
                <MenuItem onClick={() => setConnecting(true)}>Connect GitHub</MenuItem>
              </div>
            ) : null}
            <MenuSeparator />
            {/* A home chat has no invite route, and neither has a chat that the daemon has not named. */}
            {thread ? (
              <MenuItem onClick={() => setGuestSheet('invite')}>
                <UserPlus aria-hidden="true" />
                Invite a guest
              </MenuItem>
            ) : null}
            <MenuItem closeOnClick={false} disabled={threads.isPending} onClick={() => mutate()}>
              Refresh threads
            </MenuItem>
          </MenuPopup>
        </Menu>
        {lent ? (
          <Text className="chat__by" scale="body-small" title={lent} tone="variant">
            {lent}
          </Text>
        ) : null}
      </nav>
      {thread ? <Guests onSheet={setGuestSheet} sheet={guestSheet} thread={thread} warm={open} workspace={workspace} /> : null}
      {/* An icon, as T3 Code draws it: a labelled button wraps the desktop header onto two lines. */}
      <IconButton
        aria-describedby={thread && !readOnly ? undefined : noTerminal}
        aria-pressed={terminal.open}
        disabled={!thread || readOnly !== null}
        focusableWhenDisabled
        label="Terminal"
        onClick={terminal.onToggle}
        ref={terminalRef}
        variant={terminal.open ? 'tonal' : 'standard'}
      >
        <SquareTerminal />
      </IconButton>
      <IconButton
        aria-pressed={diff.open}
        label="Diff"
        onClick={diff.onToggle}
        ref={diffRef}
        variant={diff.open ? 'tonal' : 'standard'}
      >
        <Diff />
      </IconButton>
      <Checks onFix={onFix} pr={pr?.state === 'open' ? pr : null} />
      <GitActions
        busy={busy}
        diffs={diffs}
        gone={current?.presence === 'gone'}
        key={thread ?? ''}
        listed={pr}
        onRemoved={() => {
          mutate()
          void navigate({ to: '/w/$name', params: { name: workspace }, search: { view: 'chat' }, replace: true })
        }}
        readOnly={readOnly}
        refresh={() => mutate()}
        refreshDiff={diff.open ? diff.onRefresh : undefined}
        thread={thread}
        workspace={workspace}
      />
      {thread && !readOnly ? null : (
        <span className="m3-sr-only" id={noTerminal}>
          {readOnly ?? "The terminal opens in the thread's worktree, which the first turn makes."}
        </span>
      )}
      <span aria-live="polite" className="chat__added">
        {added ? 'Comment added to your message.' : ''}
      </span>
      <ConnectSheet onOpenChange={setConnecting} open={connecting} />
    </header>
  )
  return into ? createPortal(header, into) : header
}
