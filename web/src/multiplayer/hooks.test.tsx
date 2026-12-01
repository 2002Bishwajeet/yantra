import { afterEach, describe, expect, it, vi } from 'vitest'
import { cleanup, waitFor } from '@testing-library/react'
import * as contract from '@/contract.gen'
import { answer, daemon } from '@/test/daemon'
import { renderHookQueried } from '@/test/inQuery'
import { GUESTS_POLL_MS, told, useDriver, useEndGuest, useGuests, useInvite } from './hooks'

afterEach(() => {
  cleanup()
  vi.useRealTimers()
  vi.unstubAllGlobals()
})

const LIST = '/api/workspaces/site/threads/a1/guests'
const [visit, link] = contract.guests

describe('told', () => {
  it('says when a guest joined and when the visit ends, and how long a link still opens', () => {
    expect(told(visit!)).toBe('Joined 12m ago · ends in 3h 48m')
    expect(told(link!)).toBe('Opens for 29m more')
  })
})

describe('useGuests', () => {
  it("reads the thread's list, with the names escaped", async () => {
    const asked = daemon(200, contract.guests)
    const { result } = renderHookQueried(() => useGuests('my site', 'a/1', false))
    await waitFor(() => expect(result.current.data).toEqual(contract.guests))
    expect(asked.mock.calls[0]![0]).toBe('/api/workspaces/my%20site/threads/a%2F1/guests')
  })

  it('asks once while nobody is listed and the panel is closed', async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true })
    const asked = daemon(200, [])
    const { result } = renderHookQueried(() => useGuests('site', 'a1', false))
    await waitFor(() => expect(result.current.data).toEqual([]))
    await vi.advanceTimersByTimeAsync(3 * GUESTS_POLL_MS)
    expect(asked).toHaveBeenCalledTimes(1)
  })

  it('polls each 10 s while somebody is listed', async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true })
    const asked = daemon(200, contract.guests)
    const { result } = renderHookQueried(() => useGuests('site', 'a1', false))
    await waitFor(() => expect(result.current.data).toHaveLength(2))
    await vi.advanceTimersByTimeAsync(GUESTS_POLL_MS)
    await waitFor(() => expect(asked).toHaveBeenCalledTimes(2))
  })

  it('polls an empty list while the panel is open', async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true })
    const asked = daemon(200, [])
    const { result } = renderHookQueried(() => useGuests('site', 'a1', true))
    await waitFor(() => expect(result.current.data).toEqual([]))
    await vi.advanceTimersByTimeAsync(GUESTS_POLL_MS)
    await waitFor(() => expect(asked).toHaveBeenCalledTimes(2))
  })

  it('reads again when the window takes the focus', async () => {
    const asked = daemon(200, [])
    const { result } = renderHookQueried(() => useGuests('site', 'a1', false))
    await waitFor(() => expect(result.current.data).toEqual([]))
    window.dispatchEvent(new Event('visibilitychange'))
    await waitFor(() => expect(asked).toHaveBeenCalledTimes(2))
  })

  it('calls a body that is not a list a contract error', async () => {
    daemon(200, { guests: [] })
    const { result } = renderHookQueried(() => useGuests('site', 'a1', false))
    await waitFor(() => expect(result.current.error?.kind).toBe('contract'))
  })
})

describe('useInvite', () => {
  it('posts the hours and answers the link', async () => {
    const asked = daemon(201, contract.guestInvited)
    const { result } = renderHookQueried(() => useInvite('site', 'a1'))
    result.current.mutate(4)
    await waitFor(() => expect(result.current.data).toEqual(contract.guestInvited))
    const [path, init] = asked.mock.calls[0]!
    expect(path).toBe('/api/workspaces/site/threads/a1/invite')
    expect(init?.method).toBe('POST')
    expect(JSON.parse(String(init?.body))).toEqual({ hours: 4 })
  })

  it('reads the list again, so the header counts the new link', async () => {
    const asked = vi.fn((path: string, init?: RequestInit) =>
      Promise.resolve(init?.method === 'POST' ? answer(201, contract.guestInvited) : answer(200, path === LIST ? [link] : [])),
    )
    vi.stubGlobal('fetch', asked)
    const { result } = renderHookQueried(() => ({ list: useGuests('site', 'a1', false), invite: useInvite('site', 'a1') }))
    await waitFor(() => expect(result.current.list.data).toHaveLength(1))
    result.current.invite.mutate(1)
    await waitFor(() => expect(asked.mock.calls.filter(([path, init]) => path === LIST && !init?.method)).toHaveLength(2))
  })
})

describe('useEndGuest', () => {
  it('deletes the id and reads the list again', async () => {
    const asked = vi.fn((_path: string, init?: RequestInit) =>
      Promise.resolve(init?.method === 'DELETE' ? answer(204) : answer(200, [visit])),
    )
    vi.stubGlobal('fetch', asked)
    const { result } = renderHookQueried(() => ({ list: useGuests('site', 'a1', false), end: useEndGuest('site', 'a1') }))
    await waitFor(() => expect(result.current.list.data).toHaveLength(1))
    result.current.end.mutate(visit!.id)
    await waitFor(() => expect(result.current.end.isSuccess).toBe(true))
    expect(asked.mock.calls.map(([path, init]) => `${init?.method ?? 'GET'} ${path}`)).toEqual([
      `GET ${LIST}`,
      `DELETE /api/guests/${visit!.id}`,
      `GET ${LIST}`,
    ])
  })

  it('takes a 404 as a visit that already ended: no error, and the list reads again', async () => {
    const asked = vi.fn((_path: string, init?: RequestInit) =>
      Promise.resolve(init?.method === 'DELETE' ? answer(404, 'no guest link or visit has that id') : answer(200, [])),
    )
    vi.stubGlobal('fetch', asked)
    const { result } = renderHookQueried(() => ({ list: useGuests('site', 'a1', false), end: useEndGuest('site', 'a1') }))
    await waitFor(() => expect(result.current.list.data).toEqual([]))
    result.current.end.mutate(visit!.id)
    await waitFor(() => expect(result.current.end.isSuccess).toBe(true))
    expect(result.current.end.error).toBeNull()
    expect(asked.mock.calls.filter(([, init]) => !init?.method)).toHaveLength(2)
  })
})

describe('useDriver', () => {
  const DRIVER = '/api/workspaces/site/threads/a1/driver'

  it.each([
    ['passes the controls to a visit', visit!.id],
    ['takes them back', null],
  ])('%s with a PUT, and reads the list again', async (_, guest) => {
    const asked = vi.fn((_path: string, init?: RequestInit) => Promise.resolve(init?.method ? answer(204) : answer(200, [visit])))
    vi.stubGlobal('fetch', asked)
    const { result } = renderHookQueried(() => ({ list: useGuests('site', 'a1', false), drive: useDriver('site', 'a1') }))
    await waitFor(() => expect(result.current.list.data).toHaveLength(1))
    result.current.drive.mutate(guest)
    await waitFor(() => expect(result.current.drive.isSuccess).toBe(true))
    const [path, init] = asked.mock.calls[1]!
    expect([path, init?.method, JSON.parse(String(init?.body))]).toEqual([DRIVER, 'PUT', { guest }])
    await waitFor(() => expect(asked.mock.calls.filter(([, init]) => !init?.method)).toHaveLength(2))
  })

  it('keeps a 404 as an error, and still reads the list again', async () => {
    const asked = vi.fn((_path: string, init?: RequestInit) =>
      Promise.resolve(init?.method ? answer(404, 'no guest visit to this session has that id') : answer(200, [])),
    )
    vi.stubGlobal('fetch', asked)
    const { result } = renderHookQueried(() => ({ list: useGuests('site', 'a1', false), drive: useDriver('site', 'a1') }))
    await waitFor(() => expect(result.current.list.data).toEqual([]))
    result.current.drive.mutate(visit!.id)
    await waitFor(() => expect(result.current.drive.error?.kind).toBe('missing'))
    await waitFor(() => expect(asked.mock.calls.filter(([, init]) => !init?.method)).toHaveLength(2))
  })
})
