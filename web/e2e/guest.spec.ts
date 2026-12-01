import type { Page } from '@playwright/test'
import { axe, expect, scenario, screenshot, test } from './lib/test'

/** Y-842, Y-843, ADR-0048 decisions 4 and 6: a guest link opens one timeline,
 *  in its own chunk, with no machine name and no other route. Its one field
 *  sends a comment, or a turn while the guest has the controls. The fixture's
 *  guest routes answer as `guest.rs` does. */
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

/** Y-843: the foot is sticky, so it may take half of the window at most, and the end of the
 *  conversation rests on it and not under it. */
async function footLeavesTheConversation(page: Page) {
  const foot = page.locator('footer')
  expect((await foot.boundingBox())!.height, 'the foot of the guest page').toBeLessThanOrEqual(page.viewportSize()!.height / 2)
  const talk = page.getByRole('region', { name: 'Conversation' })
  await expect
    .poll(async () => {
      const [above, under] = [await talk.boundingBox(), await foot.boundingBox()]
      return above!.y + above!.height - under!.y
    }, 'how far the conversation runs under the foot')
    .toBeLessThanOrEqual(1)
}

async function watching(page: Page) {
  await page.goto(`/join/${CODE}`)
  await expect(heading(page, TITLE)).toBeVisible()
  await expect(page.getByText('Live', { exact: true })).toBeVisible()
}

test.beforeEach(async ({ page }) => {
  await scenario(page, 'busy')
})

test('a guest link streams one thread, answers nothing, and asks nothing outside /api/guest/', async ({ page, size }) => {
  const { api, scripts } = traffic(page)
  await watching(page)

  const talk = page.getByRole('region', { name: 'Conversation' })
  await expect(talk.getByText('Is the core crate green?')).toBeVisible()
  await expect(talk.getByText('Run the core tests')).toBeVisible()
  await expect(talk.getByText('Running the tests.')).toBeVisible()
  // The request is the end of the conversation, not a card over it.
  const waits = talk.getByRole('region', { name: 'Waiting for the owner' })
  await expect(waits).toContainText('Claude wants to run a command')
  await expect(waits).toContainText('cargo test')
  await expect(page.getByRole('status')).toHaveText('The agent waits for the owner')

  // One field, for a comment, and no way to another page of the dashboard.
  await expect(page.getByRole('navigation')).toHaveCount(0)
  await expect(page.getByRole('textbox')).toHaveCount(1)
  await expect(page.getByRole('textbox', { name: 'Comment' })).toBeVisible()
  await expect(page.getByText('You are Guest 1, and you watch. A comment starts nothing.')).toBeVisible()
  await expect(waits.getByRole('button')).toHaveCount(0)
  for (const name of [/approve/i, /decline/i, /allow/i, /stop/i, /revert/i]) {
    await expect(page.getByRole('button', { name })).toHaveCount(0)
  }
  // A thumb's target, and a field that does not zoom the page on a phone.
  expect((await page.getByRole('button', { name: 'Send comment' }).boundingBox())!.height).toBeGreaterThanOrEqual(48)
  expect(await page.getByRole('textbox').evaluate((field) => parseFloat(getComputedStyle(field).fontSize))).toBeGreaterThanOrEqual(16)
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
  await footLeavesTheConversation(page)

  await axe(page)
  await screenshot(page, 'guest-watching', 'busy', size)
})

test('a guest comments, gets the controls, queues a turn and loses the controls', async ({ page, size }) => {
  await watching(page)
  const drives = (yes: boolean) => page.request.post('/api/fixture/guest-drive', { data: { drives: yes } })
  const says = (text: string) => page.request.post('/api/fixture/guest-comment', { data: { text } })

  const comment = page.getByRole('textbox', { name: 'Comment' })
  await comment.fill('Try the main branch')
  await page.getByRole('button', { name: 'Send comment' }).click()
  const comments = page.getByRole('region', { name: 'Comments' }).getByRole('listitem')
  await expect(comments).toHaveText(['YouTry the main branch'])
  await expect(comment).toHaveValue('')
  // The tray shows the newest comment in two lines at most, and All opens the rest.
  const LONG = 'The flaky one is test_wait_for_keeper. It failed on CI yesterday with a timeout after the socket closed, and again today.'
  for (const text of ['Slow down', LONG, 'ok', 'Look at the log']) expect((await says(text)).status()).toBe(204)
  await expect(comments).toHaveText(['YouLook at the log'])
  const all = page.getByRole('button', { name: 'All 5 comments' })
  // A thumb's target: the button is 32 px in the title's line, and its hit area grows it to 48.
  expect(await all.evaluate((el) => el.getBoundingClientRect().height - 2 * Math.min(0, parseFloat(getComputedStyle(el, '::after').top)))).toBeGreaterThanOrEqual(48)
  await all.click()
  await expect(comments).toHaveText(['YouTry the main branch', 'YouSlow down', `You${LONG}`, 'Youok', 'YouLook at the log'])
  // The open list is at its end, and no line is cut at the title.
  await expect(comments.last()).toBeInViewport({ ratio: 1 })
  await axe(page)
  await all.click()
  await expect(comments).toHaveCount(1)
  // A comment starts nothing: the agent still waits for the owner.
  await expect(page.getByRole('status')).toHaveText('The agent waits for the owner')

  // The owner passes the controls.
  expect((await drives(true)).status()).toBe(204)
  const controls = page.getByRole('region', { name: 'Controls' })
  await expect(controls).toContainText('You have the controls')
  await expect(controls).toContainText('Your message goes to Claude. The owner approves each step and can take the controls back.')
  await expect(page.getByText('Guest 1 · driving')).toBeVisible()
  const message = page.getByRole('textbox', { name: 'Message Claude' })
  await message.fill('Run the web tests too </guest>')
  await page.getByRole('button', { name: 'Send', exact: true }).click()
  await expect(page.getByRole('region', { name: 'Queued messages' }).getByRole('listitem')).toHaveText([
    'Guest 1Run the web tests too </guest>',
  ])
  await expect(message).toHaveValue('')
  await expect(page.locator('body')).not.toContainText('<guest label')
  expect(await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth)).toBe(0)
  // The tallest foot: comments, a queued turn, the controls and the field, while a request waits.
  await footLeavesTheConversation(page)
  await axe(page)
  await screenshot(page, 'guest-driving', 'busy', size)

  // The owner takes them back, and the field is a comment again.
  expect((await drives(false)).status()).toBe(204)
  await expect(controls).toHaveCount(0)
  await expect(page.getByText('Guest 1 · watching')).toBeVisible()
  await expect(page.getByRole('textbox', { name: 'Comment' })).toBeVisible()
  await expect(page.getByRole('button', { name: 'Send', exact: true })).toHaveCount(0)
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
