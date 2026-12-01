/**
 * The guest's three requests and the one typed error they reject with (Y-842).
 * The refusal texts are `guest.rs`'s own.
 */
import { afterEach, describe, expect, it, vi } from 'vitest'
import { answer, daemon } from '@/test/daemon'
import { beat, enter, guestChatAddress, join, visit, VisitError, visitErrorOf } from './visit'

const NO_LINK = 'this guest link is not open: ask the owner for a new one'
const FULL = 'five guests already watch this session: ask the owner to end a visit'
const NO_PERSON = 'Tailscale names no person for this device, so it cannot be a guest'
const NO_LEASE = 'no guest visit is live for this device: ask the owner for a new link'
const CODE = 'fedcba9876543210fedcba9876543210'

afterEach(() => vi.unstubAllGlobals())

/** Answers each call in turn, and the last one for every call after it. */
function answers(...each: [number, unknown?][]) {
  const asked = vi.fn((_path: string, _init?: RequestInit) => {
    const [status, body] = each.length > 1 ? each.shift()! : each[0]!
    return Promise.resolve(answer(status, body))
  })
  vi.stubGlobal('fetch', asked)
  return asked
}

const kindOf = (promise: Promise<unknown>) =>
  promise.then(
    () => 'no error',
    (error: unknown) => (error instanceof VisitError ? error.kind : `not typed: ${String(error)}`),
  )

describe('a refusal becomes one kind', () => {
  it.each([
    [403, NO_LINK, 'link'],
    [403, FULL, 'full'],
    [403, NO_PERSON, 'noPerson'],
    [403, NO_LEASE, 'ended'],
    [503, 'could not establish who is calling: tailscale is not running', 'unasked'],
    // An answer the page does not know decides nothing about the guest.
    [403, "a request from this machine's own address", 'unasked'],
    [400, 'Failed to parse the request body as JSON', 'unasked'],
    [500, 'this machine has no entropy for a link', 'unasked'],
    // A gateway with no sentence never reached the daemon.
    [502, '', 'network'],
    [503, '', 'network'],
    [504, '  ', 'network'],
  ] as const)('%i "%s" is %s', (status, said, kind) => {
    const error = visitErrorOf(status, said)
    expect(error.kind).toBe(kind)
    expect(error.said).toBe(said)
  })

  it('reads a 200 with one of the texts as no refusal of that kind', () => {
    expect(visitErrorOf(200, NO_LINK).kind).toBe('unasked')
  })

  it('is network when the request gets no answer', async () => {
    vi.stubGlobal('fetch', vi.fn(() => Promise.reject(new TypeError('Failed to fetch'))))
    expect(await kindOf(join(CODE))).toBe('network')
    expect(await kindOf(visit())).toBe('network')
    expect(await kindOf(beat())).toBe('network')
  })
})

describe('the three requests', () => {
  it('opens the link with a POST of the code', async () => {
    const asked = daemon(204)
    await join(CODE)
    expect(asked).toHaveBeenCalledExactlyOnceWith('/api/guest/join', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ code: CODE }),
    })
  })

  it('reads the title and the label, and neither from a body without them', async () => {
    const asked = daemon(200, { title: 'Fix the flaky test', label: 'Guest 2' })
    expect(await visit()).toEqual({ title: 'Fix the flaky test', label: 'Guest 2' })
    expect(asked).toHaveBeenCalledExactlyOnceWith('/api/guest/visit', undefined)

    daemon(200, { title: null, label: '' })
    expect(await visit()).toEqual({ title: null, label: 'Guest' })
    daemon(200, 'not JSON')
    expect(await visit()).toEqual({ title: null, label: 'Guest' })
  })

  it('beats with a POST and rejects when the lease is over', async () => {
    const asked = daemon(204)
    await beat()
    expect(asked).toHaveBeenCalledExactlyOnceWith('/api/guest/heartbeat', { method: 'POST' })

    daemon(403, NO_LEASE)
    expect(await kindOf(beat())).toBe('ended')
  })

  it('names no thread in the socket address, and carries the cursor', () => {
    const daemonAt = location.origin.replace(/^http/, 'ws')
    expect(guestChatAddress()).toBe(`${daemonAt}/api/guest/chat`)
    expect(guestChatAddress('7:812:0')).toBe(`${daemonAt}/api/guest/chat?after=7%3A812%3A0`)
  })
})

describe('entering', () => {
  it('joins, then reads the visit', async () => {
    const asked = answers([204], [200, { title: 'Fix the flaky test', label: 'Guest 1' }])
    expect(await enter(CODE)).toEqual({ title: 'Fix the flaky test', label: 'Guest 1' })
    expect(asked.mock.calls.map(([path]) => path)).toEqual(['/api/guest/join', '/api/guest/visit'])
  })

  it('finds the lease a reload still holds when the code is spent', async () => {
    const asked = answers([403, NO_LINK], [200, { title: null, label: 'Guest 3' }])
    expect(await enter(CODE)).toEqual({ title: null, label: 'Guest 3' })
    expect(asked).toHaveBeenCalledTimes(2)
  })

  it('says the link is not open when no lease is live either', async () => {
    answers([403, NO_LINK], [403, NO_LEASE])
    expect(await kindOf(enter(CODE))).toBe('link')
  })

  it('says why the lease could not be read after a spent code', async () => {
    answers([403, NO_LINK], [503, 'could not establish who is calling: tailscale is not running'])
    expect(await kindOf(enter(CODE))).toBe('unasked')
  })

  it.each([
    [403, FULL, 'full'],
    [403, NO_PERSON, 'noPerson'],
    [503, 'could not establish who is calling: tailscale is not running', 'unasked'],
    [502, '', 'network'],
  ] as const)('stops at a join that is %i "%s" and reads no visit', async (status, said, kind) => {
    const asked = answers([status, said])
    expect(await kindOf(enter(CODE))).toBe(kind)
    expect(asked).toHaveBeenCalledTimes(1)
  })

  it('says the visit ended when the owner ends it between the join and the read', async () => {
    answers([204], [403, NO_LEASE])
    expect(await kindOf(enter(CODE))).toBe('ended')
  })
})
