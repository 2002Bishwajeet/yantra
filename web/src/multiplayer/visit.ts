import type { GuestJoin, GuestVisit } from '@/api'
import { fromProxy } from '@/api/client'

/** The start of each refusal `guest.rs` sends a guest. The page reads the
 *  kind from the status and these words, as `errors.ts` does for OWN_ADDRESS. */
export const NO_LINK = 'this guest link is not open'
export const FULL = 'five guests already watch this session'
export const NO_PERSON = 'Tailscale names no person for this device'
export const NO_LEASE = 'no guest visit is live'

/** Every way a guest's request can fail (ADR-0048 decisions 2 to 4). */
export type VisitErrorKind =
  // The code is spent, older than 30 minutes, or was never made.
  | 'link'
  // The session holds 5 guests. The link still opens when one leaves.
  | 'full'
  // The device is a tagged node, or Tailscale knows no user for it.
  | 'noPerson'
  // No lease is live: 5 minutes of silence, the cap, End, or a restart.
  | 'ended'
  // The daemon could not ask Tailscale who calls, so it decided nothing. An
  // answer this page does not know counts too.
  | 'unasked'
  // The request got no answer.
  | 'network'

/** The one error this module rejects with. `said` is the daemon's text, kept
 *  for a test and never drawn. */
export class VisitError extends Error {
  readonly kind: VisitErrorKind
  readonly said: string

  constructor(kind: VisitErrorKind, said = '') {
    super(said || kind)
    this.name = 'VisitError'
    this.kind = kind
    this.said = said
  }
}

export function visitErrorOf(status: number, said: string): VisitError {
  if (status === 403) {
    if (said.startsWith(NO_LINK)) return new VisitError('link', said)
    if (said.startsWith(FULL)) return new VisitError('full', said)
    if (said.startsWith(NO_PERSON)) return new VisitError('noPerson', said)
    if (said.startsWith(NO_LEASE)) return new VisitError('ended', said)
  }
  // A gateway with no sentence never reached the daemon.
  return new VisitError(fromProxy(status, said) ? 'network' : 'unasked', said)
}

async function ask(path: string, init?: RequestInit): Promise<Response> {
  let response: Response
  try {
    response = await fetch(path, init)
  } catch (cause) {
    throw new VisitError('network', String(cause))
  }
  if (response.ok) return response
  throw visitErrorOf(response.status, await response.text().catch(() => ''))
}

/** Opens the link. A `POST`, because a chat app's link preview is a `GET`. */
export async function join(code: string): Promise<void> {
  await ask('/api/guest/join', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ code } satisfies GuestJoin),
  })
}

export async function visit(): Promise<GuestVisit> {
  const response = await ask('/api/guest/visit')
  // A 200 is a live lease, whatever the body holds.
  const body = (await response.json().catch(() => null)) as Partial<GuestVisit> | null
  return {
    title: typeof body?.title === 'string' ? body.title : null,
    // An older daemon names no guest, and one word still labels the page.
    label: typeof body?.label === 'string' && body.label !== '' ? body.label : 'Guest',
  }
}

/** Says the page is still here. The lease ends after 5 minutes without one. */
export async function beat(): Promise<void> {
  await ask('/api/guest/heartbeat', { method: 'POST' })
}

/** The guest's chat socket. The lease names the thread, so the address names none. */
export function guestChatAddress(after?: string): string {
  const base = `${location.origin.replace(/^http/, 'ws')}/api/guest/chat`
  return after ? `${base}?after=${encodeURIComponent(after)}` : base
}

/** Opens the link, or finds the lease a reload still holds. The join goes
 *  first, so a new link replaces an old lease's cookie. */
export async function enter(code: string): Promise<GuestVisit> {
  try {
    await join(code)
  } catch (error) {
    if (!(error instanceof VisitError) || error.kind !== 'link') throw error
    try {
      return await visit()
    } catch (again) {
      // No lease either, so the link is what failed.
      throw again instanceof VisitError && again.kind === 'ended' ? error : again
    }
  }
  return visit()
}
