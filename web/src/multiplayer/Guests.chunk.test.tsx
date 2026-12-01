/**
 * The sheets' chunk, in a file of its own: these tests count its load and need it to fail.
 */
import { afterEach, describe, expect, it, vi } from 'vitest'
import { fireEvent, screen, waitFor } from '@testing-library/react'
import { useState } from 'react'
import * as contract from '@/contract.gen'
import { daemon } from '@/test/daemon'
import { renderInApp } from '@/test/inApp'
import type { GuestSheet } from './Guests'

afterEach(() => vi.unstubAllGlobals())

/** The header piece, loaded fresh, with the sheets module the factory gives it. */
async function guestsWith(sheets: () => Record<string, unknown>) {
  vi.resetModules()
  vi.doMock('./GuestSheets', sheets)
  const { Guests } = await import('./Guests')
  return function Held(props: { warm?: boolean }) {
    const [sheet, setSheet] = useState<GuestSheet>(null)
    return (
      <>
        <button onClick={() => setSheet('invite')} type="button">
          Invite
        </button>
        <Guests onSheet={setSheet} sheet={sheet} thread="a1" warm={props.warm ?? false} workspace="site" />
      </>
    )
  }
}

describe("the guest sheets' chunk", () => {
  it('does not load while nobody is listed and the thread menu is closed', async () => {
    daemon(200, [])
    const loads = vi.fn(() => ({ GuestSheets: () => null }))
    const Held = await guestsWith(loads)
    await renderInApp(<Held />)
    await new Promise((done) => setTimeout(done, 50))
    expect(loads).not.toHaveBeenCalled()
  })

  it('loads when the thread menu opens, before the press', async () => {
    daemon(200, [])
    const loads = vi.fn(() => ({ GuestSheets: () => null }))
    const Held = await guestsWith(loads)
    await renderInApp(<Held warm />)
    await waitFor(() => expect(loads).toHaveBeenCalledTimes(1))
  })

  it('loads with the header button, when somebody is listed', async () => {
    daemon(200, contract.guests)
    const loads = vi.fn(() => ({ GuestSheets: () => null }))
    const Held = await guestsWith(loads)
    await renderInApp(<Held />)
    expect(await screen.findByRole('button', { name: /^Guests/ })).toBeTruthy()
    await waitFor(() => expect(loads).toHaveBeenCalledTimes(1))
  })

  it('says the sheet could not be drawn when the chunk does not arrive, and the header button stays', async () => {
    const quiet = vi.spyOn(console, 'error').mockImplementation(() => {})
    daemon(200, contract.guests)
    const fails = vi.fn(() => {
      throw new Error('Failed to fetch dynamically imported module')
    })
    const Held = await guestsWith(fails)
    await renderInApp(<Held />)
    const button = await screen.findByRole('button', { name: /^Guests/ })
    // The load that starts with the button fails without a word.
    await waitFor(() => expect(fails).toHaveBeenCalledTimes(1))
    expect(screen.queryByRole('alert')).toBeNull()

    fireEvent.click(screen.getByRole('button', { name: 'Invite' }))
    expect(await screen.findByText('The guest sheet could not be drawn')).toBeTruthy()
    expect(screen.getByRole('button', { name: /^Guests/ })).toBe(button)
    quiet.mockRestore()
  })
})
