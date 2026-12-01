import type { Locator, Page } from '@playwright/test'
import { axe, expect, scenario, screenshot, test } from './lib/test'

/** Y-845: the owner's side of a guest visit, on the `guests` scenario. Its
 *  thread holds one visit and one link that nobody opened, because the fixture
 *  cannot open a link. The `phone` and `phone-webkit` projects are the 390 px proof. */
const PATH = '/w/yantra-web?thread=1a2b3c4d'
const LINK = 'https://hub.example.ts.net:8443/join/fedcba9876543210fedcba9876543210'

const header = (page: Page) => page.getByRole('button', { name: /^Guests/ })

/** The smaller side of each control's hit area, with the `::after` that grows it, as hit-area.spec.ts reads it. */
function targets(within: Locator) {
  return within.locator('a[href], button, [role=radio]').evaluateAll((all) =>
    all
      .filter((el) => !el.closest('[inert]') && el.getBoundingClientRect().height > 0)
      .map((el) => {
        const rect = el.getBoundingClientRect()
        const after = getComputedStyle(el, '::after')
        const grown = after.content !== 'none' && after.position === 'absolute'
        const out = (side: string) => (grown ? -Math.min(0, parseFloat(side) || 0) : 0)
        const width = rect.width + out(after.left) + out(after.right)
        const height = rect.height + out(after.top) + out(after.bottom)
        return { name: (el.getAttribute('aria-label') ?? el.textContent ?? '').trim(), side: Math.round(Math.min(width, height)) }
      }),
  )
}

async function everyTargetIs48(within: Locator, count: number) {
  // The dialog scales in, and a box measured mid-transition reads small.
  await within.evaluate((el) =>
    Promise.all(
      el
        .getAnimations({ subtree: true })
        .filter((one) => one.effect?.getComputedTiming().iterations !== Infinity)
        .map((one) => one.finished.catch(() => undefined)),
    ),
  )
  const all = await targets(within)
  expect(all.length, JSON.stringify(all)).toBeGreaterThanOrEqual(count)
  expect(all.filter((one) => one.side < 48)).toEqual([])
}

async function openInvite(page: Page) {
  await page.getByRole('button', { name: /^Threads, / }).click()
  await page.getByRole('menuitem', { name: 'Invite a guest' }).click()
  const sheet = page.getByRole('dialog', { name: 'Invite a guest' })
  await expect(sheet.getByRole('button', { name: 'Make link' })).toBeVisible()
  return sheet
}

async function openPanel(page: Page) {
  await header(page).click()
  const panel = page.getByRole('dialog', { name: 'Guests' })
  await expect(panel.getByText('Driving')).toBeVisible()
  return panel
}

test.describe('guests', () => {
  test.beforeEach(async ({ page, size }) => {
    test.skip(size === 'tablet', 'a tablet draws the desktop dialog')
    await scenario(page, 'guests')
    await page.goto(PATH)
    await expect(page.getByText('Is the core crate green?')).toBeVisible()
    await expect(header(page)).toHaveAccessibleName(/1 watching, 1 link not opened/)
  })

  test('the owner makes a 4 h link from the thread menu, and the header counts it', async ({ page, size }) => {
    const sheet = await openInvite(page)
    await expect(sheet.getByRole('radio', { name: '1 h' })).toBeChecked()
    await sheet.getByRole('radio', { name: '4 h' }).click()
    await expect(sheet.getByRole('radio', { name: '4 h' })).toBeChecked()
    await sheet.getByRole('button', { name: 'Make link' }).click()

    await expect(sheet.getByText(LINK)).toBeVisible()
    await expect(sheet.getByRole('button', { name: 'Copy the guest link' })).toBeVisible()
    await expect(sheet.getByText(/The link opens once, within 30 minutes\..*after 4 h\./)).toBeVisible()

    await sheet.getByRole('button', { name: /First visit for this friend\?/ }).click()
    await expect(sheet.getByRole('link', { name: 'Open the admin console' })).toHaveAttribute(
      'href',
      'https://login.tailscale.com/admin/machines',
    )
    await expect(sheet.getByText('Find hub in the list of machines.')).toBeVisible()
    await expect(sheet.getByText(/a Tailscale account that owns its tailnet.*port 8443 of hub\.example\.ts\.net/)).toBeVisible()
    await screenshot(page, 'guest-invite', 'guests', size, { overlay: true })

    await sheet.getByRole('button', { name: 'Done' }).click()
    await expect(sheet).toBeHidden()
    await expect(header(page)).toHaveAccessibleName(/1 watching, 2 links not opened/)
  })

  test('the link is in no address and no storage', async ({ page }) => {
    const sheet = await openInvite(page)
    await sheet.getByRole('button', { name: 'Make link' }).click()
    await expect(sheet.getByText(LINK)).toBeVisible()
    expect(page.url()).not.toContain('fedcba')
    const kept = await page.evaluate(() => JSON.stringify([{ ...localStorage }, { ...sessionStorage }]))
    expect(kept).not.toContain('fedcba')
  })

  test('the panel lists who drives and who watches, and End removes a row', async ({ page, size }) => {
    const panel = await openPanel(page)
    const rows = panel.getByRole('list', { name: 'On this thread' }).getByRole('listitem')
    await expect(rows).toHaveCount(3)
    await expect(rows.nth(0)).toContainText('You')
    await expect(rows.nth(0)).toContainText('Driving')
    await expect(rows.nth(1)).toContainText('Guest 1')
    await expect(rows.nth(1)).toContainText('Watching')
    await expect(rows.nth(1)).toContainText('Joined 12m ago · ends in 3h 48m')
    await expect(rows.nth(1).getByRole('button', { name: 'Pass the controls to Guest 1' })).toBeVisible()
    await expect(rows.nth(2).getByRole('button', { name: /controls/ })).toHaveCount(0)
    await expect(rows.nth(2)).toContainText('Not opened')
    await expect(rows.nth(2)).toContainText('Opens for 29m more')
    await expect(panel).not.toContainText(/[0-9a-f]{32}/)
    await screenshot(page, 'guest-panel', 'guests', size, { overlay: true })

    await panel.getByRole('button', { name: /^End the visit/ }).click()
    await expect(rows).toHaveCount(2)
    await expect(panel.getByText('Watching')).toHaveCount(0)
    await expect(panel.getByRole('alert')).toHaveCount(0)

    await panel.getByRole('button', { name: 'Done' }).click()
    await expect(panel).toBeHidden()
    await expect(header(page)).toHaveAccessibleName(/^Guests\s*1 link not opened$/)
  })

  test('the owner passes the controls, comments, and takes the controls back', async ({ page, size }) => {
    const field = page.getByRole('combobox', { name: /^Message Claude/ })
    await expect(field).toBeVisible()
    const panel = await openPanel(page)
    const rows = panel.getByRole('list', { name: 'On this thread' }).getByRole('listitem')
    await panel.getByRole('button', { name: 'Pass the controls to Guest 1' }).click()
    await expect(rows.nth(0)).toContainText('Watching')
    await expect(rows.nth(1)).toContainText('Driving')
    await expect(rows.nth(1).getByRole('button', { name: 'Take the controls back from Guest 1' })).toBeVisible()
    await expect(panel.getByText(/^Guest 1 has the controls/)).toBeVisible()
    await axe(page)
    // Take back and End for the visit, End for the link, Invite a guest and Done.
    await everyTargetIs48(panel, 5)
    await panel.getByRole('button', { name: 'Done' }).click()
    await expect(panel).toBeHidden()

    // The chat says who has the controls, and its field sends a comment.
    const controls = page.getByRole('region', { name: 'Controls' })
    await expect(controls).toContainText('Guest 1 has the controls')
    const comment = page.getByRole('combobox', { name: 'Comment to Guest 1' })
    await comment.fill('Slow down')
    await page.getByRole('button', { name: 'Send comment' }).click()
    const tray = page.getByRole('region', { name: 'Comments' }).getByRole('listitem')
    await expect(tray).toHaveText(['YouSlow down'])
    expect((await page.request.post('/api/fixture/guest-comment', { data: { text: 'Try the main branch' } })).status()).toBe(204)
    // The tray shows the newest comment, and All opens the rest.
    await expect(tray).toHaveText(['Guest 1Try the main branch'])
    expect(await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth)).toBe(0)
    await axe(page)
    await screenshot(page, 'guest-handover', 'guests', size)
    await page.getByRole('button', { name: 'All 2 comments' }).click()
    await expect(tray).toHaveText(['YouSlow down', 'Guest 1Try the main branch'])
    await axe(page)

    const back = controls.getByRole('button', { name: 'Take back' })
    expect((await back.boundingBox())!.height).toBeGreaterThanOrEqual(40)
    await back.click()
    await expect(controls).toHaveCount(0)
    await expect(field).toBeVisible()
    // The comments stay for the owner to read.
    await expect(tray).toHaveCount(2)
    await header(page).click()
    await expect(page.getByRole('dialog', { name: 'Guests' }).getByRole('button', { name: 'Pass the controls to Guest 1' })).toBeVisible()
  })

  test('ending the visit of the guest who drives gives the controls back', async ({ page }) => {
    const panel = await openPanel(page)
    await panel.getByRole('button', { name: 'Pass the controls to Guest 1' }).click()
    await expect(panel.getByRole('button', { name: 'Take the controls back from Guest 1' })).toBeVisible()
    await panel.getByRole('button', { name: /^End the visit/ }).click()
    const rows = panel.getByRole('list', { name: 'On this thread' }).getByRole('listitem')
    await expect(rows).toHaveCount(2)
    await expect(rows.nth(0)).toContainText('Driving')
    await panel.getByRole('button', { name: 'Done' }).click()
    await expect(page.getByRole('region', { name: 'Controls' })).toHaveCount(0)
  })

  test('ending the last link takes the button from the header', async ({ page }) => {
    const panel = await openPanel(page)
    await panel.getByRole('button', { name: /^End the visit/ }).click()
    await panel.getByRole('button', { name: /^End the link/ }).click()
    await expect(panel.getByText('No guest holds a link or a visit to this thread.')).toBeVisible()
    await panel.getByRole('button', { name: 'Done' }).click()
    await expect(panel).toBeHidden()
    await expect(header(page)).toHaveCount(0)
  })

  test('the panel opens the invite sheet', async ({ page }) => {
    const panel = await openPanel(page)
    await panel.getByRole('button', { name: 'Invite a guest' }).click()
    await expect(page.getByRole('dialog', { name: 'Invite a guest' }).getByRole('button', { name: 'Make link' })).toBeVisible()
    await expect(panel).toBeHidden()
  })

  test('the invite sheet passes axe, before and after the link', async ({ page }) => {
    const sheet = await openInvite(page)
    await axe(page)
    await sheet.getByRole('button', { name: 'Make link' }).click()
    await sheet.getByRole('button', { name: /First visit for this friend\?/ }).click()
    await expect(sheet.getByRole('link', { name: 'Open the admin console' })).toBeVisible()
    await axe(page)
  })

  test('the panel passes axe', async ({ page }) => {
    await openPanel(page)
    await axe(page)
  })

  test('every control in the sheet and in the panel is a 48 px target', async ({ page }) => {
    const sheet = await openInvite(page)
    // Three caps, Make link and Cancel.
    await everyTargetIs48(sheet, 5)
    await sheet.getByRole('button', { name: 'Make link' }).click()
    await sheet.getByRole('button', { name: /First visit for this friend\?/ }).click()
    await expect(sheet.getByRole('link', { name: 'Open the admin console' })).toBeVisible()
    // Copy, Show steps, the admin console and Done; Share where the browser has it.
    await everyTargetIs48(sheet, 4)
    await sheet.getByRole('button', { name: 'Done' }).click()
    await expect(sheet).toBeHidden()

    const panel = await openPanel(page)
    // Pass the controls and End for the visit, End for each of the two links, Invite a guest and Done.
    await everyTargetIs48(panel, 6)
  })
})

test('a thread with no guest has the menu item and no header button', async ({ page }) => {
  await scenario(page, 'busy')
  await page.goto(PATH)
  await expect(page.getByText('Is the core crate green?')).toBeVisible()
  await page.getByRole('button', { name: /^Threads, / }).click()
  await expect(page.getByRole('menuitem', { name: 'Invite a guest' })).toBeVisible()
  await expect(header(page)).toHaveCount(0)
})

test('a chat with no thread yet has no Invite a guest', async ({ page }) => {
  await scenario(page, 'guests')
  await page.goto('/w/yantra-web')
  await page.getByRole('button', { name: /^Threads, / }).click()
  await expect(page.getByRole('menuitem', { name: 'Refresh threads' })).toBeVisible()
  await expect(page.getByRole('menuitem', { name: 'Invite a guest' })).toHaveCount(0)
})
