import { afterEach, describe, expect, it, vi } from 'vitest'
import { useState } from 'react'
import { fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import * as contract from '@/contract.gen'
import { READ_ONLY_SENTENCE } from '@/api/errors'
import { answer } from '@/test/daemon'
import type { GuestSheet } from './Guests'
import { GuestSheets } from './GuestSheets'

afterEach(() => vi.unstubAllGlobals())

const [visit, link] = contract.guests
const driving = { ...visit!, driving: true }
const URL = contract.guestInvited.url
const CODE = URL.split('/').pop()!
const HEX = /[0-9a-f]{32}/
const READ_ONLY = 'this session is read-only: it reads the dashboard and changes nothing'

type Reply = [number, unknown?] | 'offline'

/** The daemon as these sheets ask it: the list for a GET, and `write` for the POST or the DELETE. */
function daemon(list: Reply[], write: Reply = [201, contract.guestInvited]) {
  let read = 0
  const reply = (one: Reply) => (one === 'offline' ? Promise.reject(new TypeError('Failed to fetch')) : Promise.resolve(answer(...one)))
  const asked = vi.fn((_path: string, init?: RequestInit) =>
    reply(init?.method ? write : list[Math.min(read++, list.length - 1)]!),
  )
  vi.stubGlobal('fetch', asked)
  return asked
}

function show(first: GuestSheet) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  const sheets: GuestSheet[] = []
  function Held() {
    const [sheet, setSheet] = useState(first)
    return (
      <GuestSheets
        onSheet={(next) => {
          sheets.push(next)
          setSheet(next)
        }}
        sheet={sheet}
        thread="a1"
        workspace="site"
      />
    )
  }
  render(
    <QueryClientProvider client={client}>
      <Held />
    </QueryClientProvider>,
  )
  return { client, sheets }
}

const writes = (asked: ReturnType<typeof daemon>) =>
  asked.mock.calls.filter(([, init]) => init?.method).map(([path, init]) => `${init!.method} ${path} ${init!.body ?? ''}`.trim())

describe('the invite sheet', () => {
  it('offers 1, 4 and 8 hours, with the least access chosen', async () => {
    daemon([[200, []]])
    show('invite')
    const sheet = await screen.findByRole('dialog', { name: 'Invite a guest' })
    const caps = within(sheet).getByRole('radiogroup', { name: 'The visit may last' })
    expect(within(caps).getAllByRole('radio').map((one) => [one.textContent, one.getAttribute('aria-checked')])).toEqual([
      ['1 h', 'true'],
      ['4 h', 'false'],
      ['8 h', 'false'],
    ])
  })

  it('posts the chosen hours and shows the link, with what ends the visit', async () => {
    const asked = daemon([[200, []]])
    show('invite')
    fireEvent.click(await screen.findByRole('radio', { name: '4 h' }))
    fireEvent.click(screen.getByRole('button', { name: 'Make link' }))

    expect(await screen.findByText(URL)).toBeTruthy()
    expect(writes(asked)).toEqual(['POST /api/workspaces/site/threads/a1/invite {"hours":4}'])
    expect(screen.getByRole('button', { name: 'Copy the guest link' })).toBeTruthy()
    expect(
      screen.getByText('The link opens once, within 30 minutes. The visit ends 5 minutes after the guest closes the page, or after 4 h.'),
    ).toBeTruthy()
    expect(screen.queryByRole('button', { name: 'Make link' })).toBeNull()
    expect(screen.getByRole('button', { name: 'Done' })).toBeTruthy()
  })

  it('shows the one-time Tailscale step, with the hub and the port that the link names', async () => {
    daemon([[200, []]], [201, { id: visit!.id, url: 'https://yantra-box.tail3a1b.ts.net/join/' + CODE }])
    show('invite')
    fireEvent.click(await screen.findByRole('button', { name: 'Make link' }))
    fireEvent.click(await screen.findByRole('button', { name: /First visit for this friend\?/ }))

    const console_ = await screen.findByRole('link', { name: 'Open the admin console' })
    expect(console_.getAttribute('href')).toBe('https://login.tailscale.com/admin/machines')
    expect(console_.getAttribute('target')).toBe('_blank')
    const steps = screen.getAllByRole('listitem').map((one) => one.textContent)
    expect(steps).toEqual([
      'Open the Tailscale admin console.',
      'Find yantra-box in the list of machines.',
      'Press Share, and send the invite to your friend.',
    ])
    expect(screen.getByText(/Your friend needs a Tailscale account that owns its tailnet/).textContent).toContain(
      'The link opens on port 443 of yantra-box.tail3a1b.ts.net',
    )
  })

  it('reads port 8443 from a link that names it', async () => {
    daemon([[200, []]])
    show('invite')
    fireEvent.click(await screen.findByRole('button', { name: 'Make link' }))
    fireEvent.click(await screen.findByRole('button', { name: /First visit for this friend\?/ }))
    expect((await screen.findByText(/Your friend needs/)).textContent).toContain('port 8443 of hub.example.ts.net')
    expect(screen.getByText('hub').tagName).toBe('STRONG')
  })

  it('keeps the link out of the query cache, the address and the storage', async () => {
    daemon([[200, []]])
    const { client } = show('invite')
    fireEvent.click(await screen.findByRole('button', { name: 'Make link' }))
    await screen.findByText(URL)

    const held = JSON.stringify(client.getQueryCache().getAll().map((query) => [query.queryKey, query.state.data]))
    expect(held).not.toContain(CODE)
    expect(window.location.href).not.toContain(CODE)
    expect(JSON.stringify([{ ...localStorage }, { ...sessionStorage }])).not.toContain(CODE)
  })

  it('drops the link when the sheet closes, and a new press makes a new one', async () => {
    const asked = daemon([[200, []]])
    const { client, sheets } = show('invite')
    fireEvent.click(await screen.findByRole('button', { name: 'Make link' }))
    await screen.findByText(URL)

    fireEvent.click(screen.getByRole('button', { name: 'Done' }))
    expect(sheets).toEqual([null])
    await waitFor(() => expect(screen.queryByText(URL)).toBeNull())
    expect(JSON.stringify(client.getMutationCache().getAll().map((one) => one.state.data))).not.toContain(CODE)
    expect(writes(asked)).toHaveLength(1)
  })

  it('offers Share where the browser can share, and sends the link', async () => {
    const share = vi.fn(() => Promise.resolve())
    vi.stubGlobal('navigator', { userAgent: navigator.userAgent, clipboard: { writeText: vi.fn() }, share })
    daemon([[200, []]])
    show('invite')
    fireEvent.click(await screen.findByRole('button', { name: 'Make link' }))
    fireEvent.click(await screen.findByRole('button', { name: 'Share' }))
    await waitFor(() => expect(share).toHaveBeenCalledWith({ title: 'A guest link to a Yantra thread', url: URL }))
  })

  it('has no Share where the browser cannot share, and Copy stays', async () => {
    daemon([[200, []]])
    show('invite')
    fireEvent.click(await screen.findByRole('button', { name: 'Make link' }))
    await screen.findByRole('button', { name: 'Copy the guest link' })
    expect(screen.queryByRole('button', { name: 'Share' })).toBeNull()
  })

  it('says so when the share fails, and stays silent when the person closes the share sheet', async () => {
    const share = vi
      .fn()
      .mockRejectedValueOnce(new DOMException('closed', 'AbortError'))
      .mockRejectedValueOnce(new DOMException('no', 'NotAllowedError'))
    vi.stubGlobal('navigator', { userAgent: navigator.userAgent, clipboard: { writeText: vi.fn() }, share })
    daemon([[200, []]])
    show('invite')
    fireEvent.click(await screen.findByRole('button', { name: 'Make link' }))
    fireEvent.click(await screen.findByRole('button', { name: 'Share' }))
    await waitFor(() => expect(share).toHaveBeenCalledTimes(1))
    expect(screen.queryByText('Sharing failed. Copy still works.')).toBeNull()
    fireEvent.click(screen.getByRole('button', { name: 'Share' }))
    expect(await screen.findByText('Sharing failed. Copy still works.')).toBeTruthy()
  })

  it.each([
    ['no daemon', 'offline', 'The daemon did not answer.', 'TypeError: Failed to fetch'],
    ['a read-only session', [403, READ_ONLY], READ_ONLY_SENTENCE, READ_ONLY],
    [
      'a hub that does not know its address',
      [503, 'this hub does not know its HTTPS address yet, so it cannot make a link: try again in a minute'],
      'Nothing could be asked, so nothing was decided and nothing ran.',
      'this hub does not know its HTTPS address yet, so it cannot make a link: try again in a minute',
    ],
    ['a thread the store has not seen', [404, 'workspace site has no thread a1'], 'The daemon knows nothing by that name.', 'workspace site has no thread a1'],
    ['a device that is not signed in', [401, 'sign in with a passkey'], 'This device is not signed in.', 'sign in with a passkey'],
  ] as [string, Reply, string, string][])('draws %s as its own error, and keeps Make link', async (_why, reply, sentence, said) => {
    daemon([[200, []]], reply)
    show('invite')
    fireEvent.click(await screen.findByRole('button', { name: 'Make link' }))

    const alert = await screen.findByRole('alert')
    expect(within(alert).getByRole('heading', { name: 'The link could not be made' })).toBeTruthy()
    expect(within(alert).getByText(sentence)).toBeTruthy()
    expect(within(alert).getByText(said)).toBeTruthy()
    expect(screen.getByRole('button', { name: 'Make link' })).toBeTruthy()
    expect(screen.queryByRole('button', { name: /^Cop/ })).toBeNull()
  })
})

describe('the guest panel', () => {
  it('lists who drives, who watches and each link nobody opened, and no raw id', async () => {
    daemon([[200, contract.guests]])
    show('panel')
    const panel = await screen.findByRole('dialog', { name: 'Guests' })
    const list = await within(panel).findByRole('list', { name: 'On this thread' })
    await waitFor(() => expect(within(list).getAllByRole('listitem')).toHaveLength(3))
    const rows = within(list).getAllByRole('listitem')
    expect(rows[0]!.textContent).toBe('YouDriving')
    expect(rows[1]!.textContent).toBe('Guest 1WatchingJoined 12m ago · ends in 3h 48mPass the controlsEnd')
    expect(rows[2]!.textContent).toBe('Guest linkNot openedOpens for 29m moreEnd')
    expect(panel.textContent).not.toMatch(HEX)
    expect(within(rows[0]!).queryByRole('button')).toBeNull()
  })

  it('passes the controls to a guest who watches, and the rows follow', async () => {
    const asked = daemon([[200, contract.guests], [200, [driving, link]]], [204])
    show('panel')
    const panel = await screen.findByRole('dialog', { name: 'Guests' })
    expect(panel.textContent).toContain('You drive this thread.')
    // A link nobody opened has nobody to drive.
    expect(await within(panel).findAllByRole('button', { name: /^Pass the controls/ })).toHaveLength(1)
    fireEvent.click(within(panel).getByRole('button', { name: 'Pass the controls to Guest 1' }))

    const list = within(panel).getByRole('list', { name: 'On this thread' })
    await waitFor(() => expect(within(list).getAllByRole('listitem')[0]!.textContent).toBe('YouWatching'))
    expect(within(list).getAllByRole('listitem')[1]!.textContent).toBe('Guest 1DrivingJoined 12m ago · ends in 3h 48mTake backEnd')
    expect(writes(asked)).toEqual([`PUT /api/workspaces/site/threads/a1/driver {"guest":"${visit!.id}"}`])
    expect(panel.textContent).toContain('Guest 1 has the controls, and you approve each step.')
    expect(screen.queryByRole('button', { name: /^Pass the controls/ })).toBeNull()
    expect(screen.queryByRole('alert')).toBeNull()
  })

  it('takes the controls back from the guest who drives', async () => {
    const asked = daemon([[200, [driving, link]], [200, contract.guests]], [204])
    show('panel')
    fireEvent.click(await screen.findByRole('button', { name: 'Take the controls back from Guest 1' }))

    expect(await screen.findByRole('button', { name: 'Pass the controls to Guest 1' })).toBeTruthy()
    expect(writes(asked)).toEqual(['PUT /api/workspaces/site/threads/a1/driver {"guest":null}'])
    const rows = within(screen.getByRole('list', { name: 'On this thread' })).getAllByRole('listitem')
    expect(rows[0]!.textContent).toBe('YouDriving')
  })

  it.each([
    ['no daemon', 'offline', 'The daemon did not answer.'],
    ['a read-only session', [403, READ_ONLY], READ_ONLY_SENTENCE],
    ['a visit that ended', [404, 'no guest visit to this session has that id'], 'no guest visit to this session has that id'],
  ] as [string, Reply, string][])('draws %s on Pass the controls as its own error', async (_why, reply, sentence) => {
    daemon([[200, contract.guests]], reply)
    show('panel')
    fireEvent.click(await screen.findByRole('button', { name: 'Pass the controls to Guest 1' }))

    const alert = await screen.findByRole('alert')
    expect(within(alert).getByRole('heading', { name: 'The controls were not passed' })).toBeTruthy()
    expect(alert.textContent).toContain(sentence)
    expect(screen.getByText('Driving')).toBeTruthy()
  })

  it('draws a failed Take back as its own error, and the guest still drives', async () => {
    daemon([[200, [driving]]], 'offline')
    show('panel')
    fireEvent.click(await screen.findByRole('button', { name: 'Take the controls back from Guest 1' }))

    const alert = await screen.findByRole('alert')
    expect(within(alert).getByRole('heading', { name: 'The controls were not taken back' })).toBeTruthy()
    expect(within(alert).getByText('The daemon did not answer.')).toBeTruthy()
    expect(screen.getByRole('button', { name: 'Take the controls back from Guest 1' })).toBeTruthy()
  })

  it('names each End button by its row', async () => {
    daemon([[200, contract.guests]])
    show('panel')
    expect(await screen.findByRole('button', { name: 'End the visit that began 12m ago' })).toBeTruthy()
    expect(screen.getByRole('button', { name: 'End the link that you made 1m ago' })).toBeTruthy()
  })

  it('End deletes that visit, and its row goes', async () => {
    const asked = daemon([[200, contract.guests], [200, [link]]], [204])
    show('panel')
    fireEvent.click(await screen.findByRole('button', { name: /^End the visit/ }))

    await waitFor(() => expect(screen.queryByText('Watching')).toBeNull())
    expect(writes(asked)).toEqual([`DELETE /api/guests/${visit!.id}`])
    expect(screen.getByText('Not opened')).toBeTruthy()
    expect(screen.queryByRole('alert')).toBeNull()
  })

  it('takes a 404 on End as a visit that already ended: the row goes, and no error draws', async () => {
    daemon([[200, [link]], [200, []]], [404, 'no guest link or visit has that id'])
    show('panel')
    fireEvent.click(await screen.findByRole('button', { name: /^End the link/ }))

    expect(await screen.findByText('No guest holds a link or a visit to this thread.')).toBeTruthy()
    expect(screen.queryByText('Not opened')).toBeNull()
    expect(screen.queryByRole('alert')).toBeNull()
  })

  it.each([
    ['no daemon', 'offline', 'The daemon did not answer.'],
    ['a read-only session', [403, READ_ONLY], READ_ONLY_SENTENCE],
    ['a device that is not signed in', [401, 'sign in with a passkey'], 'This device is not signed in.'],
  ] as [string, Reply, string][])('draws %s on End as its own error, and keeps the row', async (_why, reply, sentence) => {
    daemon([[200, contract.guests]], reply)
    show('panel')
    fireEvent.click(await screen.findByRole('button', { name: /^End the visit/ }))

    const alert = await screen.findByRole('alert')
    expect(within(alert).getByRole('heading', { name: 'The visit could not be ended' })).toBeTruthy()
    expect(within(alert).getByText(sentence)).toBeTruthy()
    expect(screen.getByText('Watching')).toBeTruthy()
  })

  it('says the list could not be read, and Try again reads it', async () => {
    const asked = daemon(['offline', [200, contract.guests]])
    show('panel')
    const alert = await screen.findByRole('alert')
    expect(within(alert).getByRole('heading', { name: 'The guests could not be read' })).toBeTruthy()
    expect(screen.getByText('Driving')).toBeTruthy()

    fireEvent.click(within(alert).getByRole('button', { name: 'Try again' }))
    expect(await screen.findByText('Watching')).toBeTruthy()
    expect(screen.queryByRole('alert')).toBeNull()
    expect(asked).toHaveBeenCalledTimes(2)
  })

  it('opens the invite sheet from Invite a guest', async () => {
    daemon([[200, contract.guests]])
    const { sheets } = show('panel')
    fireEvent.click(await screen.findByRole('button', { name: 'Invite a guest' }))
    expect(sheets).toEqual(['invite'])
    expect(await screen.findByRole('dialog', { name: 'Invite a guest' })).toBeTruthy()
  })

  it('is a bottom sheet on a phone, with the same rows', async () => {
    vi.stubGlobal('matchMedia', (query: string) => ({ matches: false, media: query, addEventListener() {}, removeEventListener() {} }))
    daemon([[200, contract.guests]])
    show('panel')
    const panel = await screen.findByRole('dialog', { name: 'Guests' })
    expect(panel.className).toContain('m3-bottom-sheet')
    expect(await within(panel).findByText('Watching')).toBeTruthy()
  })
})
