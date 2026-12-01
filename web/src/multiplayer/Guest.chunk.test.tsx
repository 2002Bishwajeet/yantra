/**
 * The guest page's chunk, in a file of its own: these tests need it to fail (Y-842).
 */
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { fireEvent, render, screen } from '@testing-library/react'
import { GuestFailed } from './GuestFailed'

const CODE = 'fedcba9876543210fedcba9876543210'
// What an error can hold and a guest must never read.
const SECRET = 'cachyos-g14 /home/biswa/.config/yantra'

beforeEach(() => {
  window.history.replaceState({}, '', `/join/${CODE}`)
  // React logs each error a boundary catches.
  vi.spyOn(console, 'error').mockImplementation(() => {})
})

afterEach(() => {
  vi.restoreAllMocks()
  vi.doUnmock('@/multiplayer/Guest')
  window.history.replaceState({}, '', '/')
})

/** The app at `/join/<code>`, loaded fresh, with the guest module the factory gives it. */
async function appWith(guest: () => Record<string, unknown>) {
  vi.resetModules()
  vi.doMock('@/multiplayer/Guest', guest)
  const { default: App } = await import('@/App')
  render(<App />)
}

/** The fallback is a whole page with one way on, and it says nothing of what broke. */
function expectAGate(title: string) {
  expect(screen.getByRole('heading', { level: 1, name: title })).toBeTruthy()
  expect(screen.getByRole('button', { name: 'Reload' })).toBeTruthy()
  expect(screen.queryByRole('link')).toBeNull()
  expect(screen.queryByRole('navigation')).toBeNull()
  expect(document.body.textContent).not.toContain('cachyos-g14')
  expect(document.body.textContent).not.toContain('/home/')
}

describe('the guest page that does not draw', () => {
  it('says the page did not load when its chunk does not arrive', async () => {
    await appWith(() => {
      throw new Error(`Failed to fetch dynamically imported module: ${SECRET}`)
    })
    expect(await screen.findByText(/The hub did not send this page/)).toBeTruthy()
    expectAGate('This page did not load')
  })

  it('says the page stopped when the guest page throws while it draws', async () => {
    await appWith(() => ({
      Guest: () => {
        throw new TypeError(SECRET)
      },
    }))
    expect(await screen.findByText(/Something on this page broke/)).toBeTruthy()
    expectAGate('This page stopped working')
  })

  it('reloads the page from the one button, and reads the screen to a screen reader', async () => {
    const reload = vi.fn()
    render(<GuestFailed kind="chunk" reload={reload} />)
    fireEvent.click(screen.getByRole('button', { name: 'Reload' }))
    expect(reload).toHaveBeenCalledTimes(1)
    const said = [...document.querySelectorAll('[data-live]')].map((region) => region.textContent).join('')
    expect(said).toContain('This page did not load.')
  })
})
