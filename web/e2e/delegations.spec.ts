import type { BrowserContext, Page } from '@playwright/test'
import { axe, expect, scenario, screenshot, test } from './lib/test'
import { WEB_PORT } from './lib/sizes'

/** Y-848, ADR-0049: Settings, Delegations on the `delegations` scenario, whose
 *  hub holds one delegation with two uses and one refused call. The `phone`
 *  and `phone-webkit` projects are the 390 px proof. The approval's passkey
 *  prompt runs in the `phone` project only, as `passkey.spec.ts` does. */
const PATH = '/settings/delegations'
const SHEET = 'Lend Chat threads to an account'

const group = (page: Page) => page.getByRole('region', { name: 'biswa' })

/** The settings chunk is lazy; the phone's app bar is the h1. */
async function opened(page: Page, size: string) {
  const heading =
    size === 'phone' ? page.getByRole('heading', { level: 1 }).first() : page.getByRole('heading', { level: 2, name: 'Delegations' })
  await expect(heading).toBeVisible({ timeout: 20_000 })
}

async function openSheet(page: Page) {
  await page.getByRole('button', { name: 'Lend' }).click()
  const sheet = page.getByRole('dialog', { name: SHEET })
  await expect(sheet.getByLabel('Account on the hub')).toBeVisible()
  return sheet
}

test.describe('delegations', () => {
  test.beforeEach(async ({ page, size }) => {
    await scenario(page, 'delegations')
    await page.goto(PATH)
    await opened(page, size)
    await expect(group(page)).toBeVisible()
  })

  test('lists the delegation, shows its refused call first and keeps its uses behind a disclosure', async ({ page, size }) => {
    const one = group(page)
    await expect(one.getByText('Chat threads in yantra-web')).toBeVisible()
    await expect(one.getByText(/Accept edits · ends .* · approved with iPhone/)).toBeVisible()
    await expect(one.getByText('yantra-web is 2002Bishwajeet/yantra on cachyos-g14')).toBeVisible()
    await expect(one.getByText('Refused GET /workspaces')).toBeVisible()
    await expect(one.getByText(/Answered 403 · outside the delegated routes/)).toBeVisible()

    const uses = one.getByRole('button', { name: /2 uses since the hub started/ })
    await expect(uses).toHaveAttribute('aria-expanded', 'false')
    await expect(one.getByText('Started a turn in yantra-web')).toBeHidden()
    await axe(page)
    await screenshot(page, 'settings-delegations', 'delegations', size)

    await uses.click()
    await expect(one.getByText('Started a turn in yantra-web')).toBeVisible()
    await expect(one.getByText('Steered a turn in yantra-web')).toBeVisible()
    // The log holds a prompt's length and never its text or its hash.
    await expect(one.getByText(/prompt of 412 bytes/)).toBeVisible()
    await expect(one).not.toContainText('2c26b46b68ffc68f')
    const fits = await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)
    expect(fits).toBe(true)
  })

  test('revokes after a confirm, and the row goes', async ({ page }) => {
    await group(page).getByRole('button', { name: 'Revoke' }).click()
    const confirm = page.getByRole('dialog', { name: 'Revoke the delegation of biswa?' })
    await expect(confirm).toContainText('Its threads and worktrees stay.')
    await axe(page)
    await confirm.getByRole('button', { name: 'Keep it' }).click()
    await expect(confirm).toBeHidden()
    await expect(group(page)).toBeVisible()

    await group(page).getByRole('button', { name: 'Revoke' }).click()
    await confirm.getByRole('button', { name: 'Revoke' }).click()
    await expect(group(page)).toBeHidden()
    await expect(page.getByText('No account holds a delegation')).toBeVisible()
  })

  test('the sheet asks for an account, workspaces, a lifetime and a mode, and fits the screen', async ({ page, size }) => {
    const sheet = await openSheet(page)
    await expect(sheet.getByRole('radio', { name: '7 days' })).toBeChecked()
    await expect(sheet.getByRole('radio', { name: 'Accept edits' })).toBeChecked()
    const approve = sheet.getByRole('button', { name: 'Approve' })
    await expect(approve).toBeDisabled()

    await sheet.getByLabel('Account on the hub').fill('biswa')
    await sheet.getByRole('button', { name: 'yantra-web' }).click()
    await expect(sheet.getByRole('button', { name: 'yantra-web' })).toHaveAttribute('aria-pressed', 'true')
    await expect(approve).toBeEnabled()
    await sheet.getByRole('radio', { name: 'Full access' }).click()
    await expect(sheet.getByText('Nothing asks you. biswa gets a shell on each named machine.')).toBeVisible()

    // No iOS zoom on the one input, and nothing wider than the screen.
    const input = await sheet.getByLabel('Account on the hub').evaluate((el) => parseFloat(getComputedStyle(el).fontSize))
    expect(input).toBeGreaterThanOrEqual(16)
    const fits = await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)
    expect(fits).toBe(true)
    await axe(page)
    await screenshot(page, 'settings-delegations-sheet', 'delegations', size, { overlay: true })
  })

  test('an account the hub does not have, and one that takes none, say so in the sheet', async ({ page }) => {
    const sheet = await openSheet(page)
    await sheet.getByRole('button', { name: 'yantra-web' }).click()
    for (const [account, title] of [
      ['ghost', 'This hub has no account by that name'],
      ['root', 'That account cannot take a delegation'],
    ] as const) {
      await sheet.getByLabel('Account on the hub').fill(account)
      await sheet.getByRole('button', { name: 'Approve' }).click()
      await expect(sheet.getByRole('alert')).toContainText(title)
    }
    await expect(sheet).toBeVisible()
  })
})

/* The approval itself. A passkey needs a secure context and a domain for its
   relying party, so the page is served as `https://hub.test:8443`, as in
   `passkey.spec.ts`, and Chromium's virtual authenticator answers the prompts. */
const HUB = 'https://hub.test:8443'
const PREVIEW = `http://127.0.0.1:${WEB_PORT}`

async function serve(context: BrowserContext, selected: string) {
  await context.route(/^https:\/\/hub\.test:8443\//, async (route) => {
    const url = new URL(route.request().url())
    const response = await route.fetch({
      url: `${PREVIEW}${url.pathname}${url.search}`,
      headers: { ...route.request().headers(), 'x-fixture-scenario': selected, 'x-forwarded-host': 'hub.test' },
    })
    return route.fulfill({ response })
  })
}

async function authenticator(page: Page) {
  const cdp = await page.context().newCDPSession(page)
  await cdp.send('WebAuthn.enable')
  await cdp.send('WebAuthn.addVirtualAuthenticator', {
    options: {
      protocol: 'ctap2',
      transport: 'internal',
      hasResidentKey: true,
      hasUserVerification: true,
      isUserVerified: true,
      automaticPresenceSimulation: true,
    },
  })
}

test.describe('approving a delegation', () => {
  // oxlint-disable-next-line no-empty-pattern -- Playwright's fixture signature
  test.beforeEach(({}, info) => {
    test.skip(info.project.name !== 'phone', 'the virtual authenticator is Chromium’s, and one width proves the flow')
  })

  test.afterEach(async ({ page }) => {
    await page.context().unrouteAll({ behavior: 'ignoreErrors' })
  })

  test('a passkey tap approves what the sheet shows, and the delegation is listed', async ({ page }) => {
    await serve(page.context(), await scenario(page, 'signedout'))
    await authenticator(page)
    await page.goto(`${HUB}${PATH}`)
    // The device enrols first, so the authenticator holds a passkey for this hub.
    await page.getByRole('button', { name: 'Set up this device with a code' }).tap()
    await page.getByLabel("This device's name").fill('Test phone')
    await page.getByLabel('Code').fill('ABCD2345')
    await page.getByRole('button', { name: 'Set up this device', exact: true }).tap()
    await expect(page.getByText('No account holds a delegation')).toBeVisible()

    await page.getByRole('button', { name: 'Lend' }).tap()
    const sheet = page.getByRole('dialog', { name: SHEET })
    await sheet.getByLabel('Account on the hub').fill('biswa')
    await sheet.getByRole('button', { name: 'yantra-web' }).tap()
    await sheet.getByRole('radio', { name: '30 days' }).tap()
    await sheet.getByRole('button', { name: 'Approve' }).tap()

    await expect(sheet).toBeHidden()
    const made = group(page)
    await expect(made.getByText('Chat threads in yantra-web')).toBeVisible()
    await expect(made.getByText(/Accept edits · ends .* · approved with Test phone/)).toBeVisible()
  })
})
