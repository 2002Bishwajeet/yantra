import type { Page } from '@playwright/test'
import { axe, expect, scenario, screenshot, test } from './lib/test'

/** Y-842, ADR-0048 decision 4: a guest link opens one read-only timeline, in
 *  its own chunk, with no machine name and no other route. The fixture's guest
 *  routes answer as `guest.rs` does. */
const CODE = 'fedcba9876543210fedcba9876543210'
const FULL = 'f'.repeat(32)
const TITLE = 'Fix the flaky test'

const heading = (page: Page, name: string) => page.getByRole('heading', { level: 1, name })

/** Every `/api` path and every script the page asks for, sockets too. */
function traffic(page: Page) {
  const api: string[] = []
  const scripts: string[] = []
  page.on('request', (request) => {
    const { pathname } = new URL(request.url())
    if (pathname.startsWith('/api/')) api.push(pathname)
    if (pathname.endsWith('.js')) scripts.push(pathname)
  })
  page.on('websocket', (socket) => api.push(new URL(socket.url()).pathname))
  return { api, scripts }
}

async function watching(page: Page) {
  await page.goto(`/join/${CODE}`)
  await expect(heading(page, TITLE)).toBeVisible()
  await expect(page.getByText('Live', { exact: true })).toBeVisible()
}

test.beforeEach(async ({ page }) => {
  await scenario(page, 'busy')
})

test('a guest link streams one thread, read-only, and asks nothing outside /api/guest/', async ({ page, size }) => {
  const { api, scripts } = traffic(page)
  await watching(page)

  const talk = page.getByRole('region', { name: 'Conversation' })
  await expect(talk.getByText('Is the core crate green?')).toBeVisible()
  await expect(talk.getByText('Run the core tests')).toBeVisible()
  await expect(talk.getByText('Running the tests.')).toBeVisible()
  const waits = page.getByRole('region', { name: 'Waiting for the owner' })
  await expect(waits).toContainText('Claude wants to run a command')
  await expect(waits).toContainText('cargo test')
  await expect(page.getByRole('status')).toHaveText('The agent waits for the owner')

  // Nothing to write with, and no way to another page of the dashboard.
  await expect(page.getByRole('navigation')).toHaveCount(0)
  await expect(page.getByRole('textbox')).toHaveCount(0)
  await expect(waits.getByRole('button')).toHaveCount(0)
  for (const name of [/approve/i, /decline/i, /allow/i, /stop/i, /send/i, /revert/i]) {
    await expect(page.getByRole('button', { name })).toHaveCount(0)
  }
  const inside = await page
    .getByRole('link')
    .evaluateAll((links) => links.map((link) => (link as HTMLAnchorElement).href).filter((href) => new URL(href).origin === location.origin))
  expect(inside, 'links into the dashboard').toEqual([])
  await expect(page.locator('body')).not.toContainText('cachyos-g14')

  expect(api).toContain('/api/guest/join')
  expect(api).toContain('/api/guest/chat')
  expect(api.filter((path) => !path.startsWith('/api/guest/'))).toEqual([])
  expect(scripts.filter((path) => /\/Guest-[\w-]+\.js$/.test(path))).toHaveLength(1)

  // A phone gets one column and no sideways scroll.
  expect(await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth)).toBe(0)

  await axe(page)
  await screenshot(page, 'guest-watching', 'busy', size)
})

test('the dashboard never loads the guest chunk', async ({ page }) => {
  const { scripts } = traffic(page)
  await page.goto('/')
  await expect(heading(page, 'Dashboard')).toBeVisible()
  expect(scripts.filter((path) => path.includes('Guest-'))).toEqual([])
})

test('a reload keeps the visit while the lease lives', async ({ page }) => {
  await watching(page)
  await page.reload()
  await expect(heading(page, TITLE)).toBeVisible()
  await expect(page.getByRole('region', { name: 'Conversation' }).getByText('Is the core crate green?')).toBeVisible()
})

test('a full session says so and keeps the link', async ({ page }) => {
  await page.goto(`/join/${FULL}`)
  await expect(heading(page, 'The session is full')).toBeVisible()
  const again = page.getByRole('button', { name: 'Try again' })
  await expect(again).toBeVisible()
  // A thumb's target, with no hover needed.
  expect((await again.boundingBox())!.height).toBeGreaterThanOrEqual(48)
  await expect(page.getByRole('navigation')).toHaveCount(0)
  await expect(page.getByRole('link')).toHaveCount(0)
  await axe(page)
})

test('a spent or unknown code shows that the link is not open', async ({ page }) => {
  const { api } = traffic(page)
  await page.goto('/join/0123456789abcdef0123456789abcdef')
  await expect(heading(page, 'This link is not open')).toBeVisible()
  await expect(page.getByRole('button')).toHaveCount(0)
  expect(api.filter((path) => !path.startsWith('/api/guest/'))).toEqual([])
  await axe(page)
})

test('the visit ends when the owner ends it, and the link does not open again', async ({ page }) => {
  await watching(page)
  // The owner's End: the lease goes and the daemon closes the socket.
  expect((await page.request.post('/api/fixture/guest-end')).status()).toBe(204)
  await expect(heading(page, 'The visit ended')).toBeVisible()
  await expect(page.getByRole('region', { name: 'Conversation' })).toHaveCount(0)
  await axe(page)

  await page.reload()
  await expect(heading(page, 'This link is not open')).toBeVisible()
})
