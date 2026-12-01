/** Y-678: a route change runs one view transition, typed by direction; reduce runs none. */
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { cleanup, render, screen } from '@testing-library/react'
import { createMemoryHistory } from '@tanstack/react-router'
import App from './App'
import { makeQueryClient } from '@/api/client'
import { getRouter, transitionTypes } from './router'
import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'

const at = (pathname: string, index: number) => ({ pathname, state: { __TSR_index: index } })

let reduce = false
let calls: string[][]

beforeEach(() => {
  reduce = false
  calls = []
  vi.stubGlobal('scrollTo', () => {})
  vi.stubGlobal('matchMedia', (query: string) => ({
    matches: query.includes('prefers-reduced-motion') ? reduce : query.includes('min-width: 1240px'),
    media: query,
    addEventListener: () => {},
    removeEventListener: () => {},
    addListener: () => {},
    removeListener: () => {},
  }))
  vi.stubGlobal('CSS', { supports: () => true, escape: (s: string) => s })
  vi.stubGlobal(
    'fetch',
    vi.fn(() =>
      Promise.resolve({ ok: true, status: 200, json: () => Promise.resolve({ looked: 'never' }) }),
    ),
  )
  Object.assign(document, {
    startViewTransition: (arg: unknown) => {
      const { update, types } = arg as { update: () => void; types?: string[] }
      calls.push(types ?? [])
      update()
      return { updateCallbackDone: Promise.resolve(), finished: Promise.resolve(), ready: Promise.resolve() }
    },
  })
})

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
  Reflect.deleteProperty(document, 'startViewTransition')
})

describe('transitionTypes', () => {
  it('fades through between two tabs, either way', () => {
    expect(transitionTypes({ fromLocation: at('/', 0), toLocation: at('/machines', 1) })).toEqual(['tab'])
    expect(transitionTypes({ fromLocation: at('/machines', 1), toLocation: at('/', 0) })).toEqual(['tab'])
  })
  it('fades through to a tab from a page under another tab', () => {
    expect(transitionTypes({ fromLocation: at('/m/pi-5', 2), toLocation: at('/usage', 3) })).toEqual(['tab'])
  })
  it('pushes forward into a page under a tab', () => {
    expect(transitionTypes({ fromLocation: at('/machines', 1), toLocation: at('/m/pi-5', 2) })).toEqual(['forward'])
  })
  it('goes back to a lower history index', () => {
    expect(transitionTypes({ fromLocation: at('/m/pi-5', 2), toLocation: at('/machines', 1) })).toEqual(['back'])
  })
  it('marks a change inside Settings as a pane change, keeping the direction for the phone', () => {
    expect(transitionTypes({ fromLocation: at('/settings', 1), toLocation: at('/settings/providers', 2) })).toEqual(['pane', 'forward'])
    expect(transitionTypes({ fromLocation: at('/settings/general', 2), toLocation: at('/settings/agents', 3) })).toEqual(['pane', 'forward'])
    expect(transitionTypes({ fromLocation: at('/settings/agents', 3), toLocation: at('/settings/general', 2) })).toEqual(['pane', 'back'])
  })
  it('does not mark a move into or out of Settings as a pane change', () => {
    expect(transitionTypes({ fromLocation: at('/machines', 1), toLocation: at('/settings/general', 2) })).toEqual(['forward'])
  })
  it('does not animate a search change on the same path', () => {
    expect(transitionTypes({ fromLocation: at('/usage', 1), toLocation: at('/usage', 2) })).toBe(false)
  })
  it('does not animate under reduce', () => {
    reduce = true
    expect(transitionTypes({ fromLocation: at('/', 0), toLocation: at('/machines', 1) })).toBe(false)
  })
})

describe('a route change in the router', () => {
  const mount = () => {
    const history = createMemoryHistory({ initialEntries: ['/'] })
    const router = getRouter(history, makeQueryClient())
    render(<App router={router} />)
    return { history, router }
  }
  const h1 = (name: string) => screen.findByRole('heading', { level: 1, name })

  it('runs one typed transition per navigation', async () => {
    const { history, router } = mount()
    await h1('Dashboard')
    await router.navigate({ to: '/machines' })
    await h1('Machines')
    await router.navigate({ to: '/m/$machine', params: { machine: 'pi-5' } })
    await h1('pi-5')
    history.back()
    await h1('Machines')
    expect(calls.map((c) => c[0])).toEqual(['tab', 'forward', 'back'])
  })

  it('runs none under reduce and still changes the screen', async () => {
    reduce = true
    const { router } = mount()
    await h1('Dashboard')
    await router.navigate({ to: '/machines' })
    await h1('Machines')
    expect(calls).toHaveLength(0)
  })
})

describe('a category change in Settings', () => {
  it('keeps the screen mounted and runs a pane transition', async () => {
    const history = createMemoryHistory({ initialEntries: ['/settings'] })
    const router = getRouter(history, makeQueryClient())
    render(<App router={router} />)
    const nav = await screen.findByRole('navigation', { name: 'Settings' })
    await router.navigate({ to: '/settings/$category', params: { category: 'agents' } })
    await screen.findByRole('heading', { level: 2, name: 'Agents' })
    expect(screen.getByRole('navigation', { name: 'Settings' })).toBe(nav)
    expect(calls).toEqual([['pane', 'forward']])
  })
})

describe('the shell chrome stays out of the slide', () => {
  // The e2e test skips the tablet, so this pins the class each shell's rail really wears.
  it('names the desktop and the tablet rail', () => {
    const shellCss = readFileSync(resolve(process.cwd(), 'src/shell/Shell.css'), 'utf8')
    const block = shellCss.slice(shellCss.indexOf(':root:active-view-transition {'))
    expect(block).toMatch(/\.rail\b[^;]*view-transition-name: shell-rail/)
    expect(block).toMatch(/\.m3-rail\b[^;]*view-transition-name: shell-rail/)
  })
  it('moves only the content slot, never the whole page', () => {
    const shellCss = readFileSync(resolve(process.cwd(), 'src/shell/Shell.css'), 'utf8')
    const block = shellCss.slice(shellCss.indexOf(':root:active-view-transition {'))
    expect(block).toMatch(/\.shell__main \{ view-transition-name: shell-main/)
    expect(block).toMatch(/view-transition-old\(root\),\s*&::view-transition-new\(root\),\s*&::view-transition-group\(root\) \{ animation: none; mix-blend-mode: normal/)
    expect(block).toMatch(/view-transition-group\(shell-main\) \{ animation: none/)
    expect(shellCss).not.toMatch(/view-transition-(old|new)\(root\) \{ animation-name/)
  })
  it('gives the Settings pane its own group and stills the slot for a pane change', () => {
    const shellCss = readFileSync(resolve(process.cwd(), 'src/shell/Shell.css'), 'utf8')
    const block = shellCss.slice(shellCss.indexOf('active-view-transition-type(pane)'))
    expect(block).toMatch(/\.settings__pane \{ view-transition-name: settings-pane/)
    expect(block).toMatch(/view-transition-old\(shell-main\),\s*&::view-transition-new\(shell-main\) \{ animation: none/)
  })
})
