import { axe, expect, keyboardWalk, scenario, screenshot, test } from './lib/test'
import { route } from './lib/routes'
import type { Locator, Page } from '@playwright/test'

/** `/w/{name}` (Y-348) on the `busy` scenario. The Chat tab streams over the
 *  chat socket (Y-356, ADR-0026), and the fixture replays what `yantrad`
 *  serialises: a turn streams as far as Claude's permission request and ends
 *  once it is answered. The Terminal tab is still the tmux pane. */
const NAME = 'yantra-web'
const PATH = `/w/${NAME}`
const THREAD = '1a2b3c4d'

/** The menu opens the way a phone opens it: WebKit has touch, so a tap, and Chromium clicks. */
async function openMore(page: Page, within: Locator = page.locator('.m3-top-app-bar')) {
  const more = within.getByRole('button', { name: 'More actions' })
  if (test.info().project.name === 'phone-webkit') await more.tap()
  else await more.click()
  const menu = page.getByRole('menu')
  await expect(menu).toBeVisible()
  await expect(menu).toBeInViewport()
  return menu
}

const views = (page: Page) => page.getByRole('navigation', { name: 'Views' })

const open = (page: Page, name: string) => views(page).getByRole('link', { name }).click()

/** Claude's request arrives a socket and a turn after the page does. */
const asking = (page: Page) => page.getByText('Claude asks to run')

/** The composer's label names the agent and the workspace at every width. */
const composer = (page: Page) => page.getByLabel(`Message Claude in ${NAME}`, { exact: true })

async function turn(page: Page) {
  await composer(page).fill('run the core tests')
  await page.getByRole('button', { name: 'Send' }).click()
  await expect(asking(page)).toBeVisible()
}

/** xterm fits its rows to the pane, and the pane settles only once the mono
 *  face has loaded — so the row count, and with it where the buffer scrolled,
 *  moves once after the first paint. A picture waits for it to stop. */
async function paneSettled(page: Page) {
  await page.evaluate(() => document.fonts.ready)
  const rows = page.locator('.xterm-rows')
  await expect
    .poll(
      async () => {
        const before = await rows.textContent()
        await page.waitForTimeout(200)
        return (await rows.textContent()) === before
      },
      { timeout: 5_000 },
    )
    .toBe(true)
}

/** True when the picker's title is cut by its ellipsis. */
const clipped = (page: Page) =>
  page.locator('.chat__title-text').evaluate((el) => {
    const bar = el.closest('.chat__header')!
    const widths = [...bar.children].map((one) => `${one.className || one.tagName}:${Math.round(one.getBoundingClientRect().width)}`)
    return el.scrollWidth > el.clientWidth ? `${el.textContent} ${el.scrollWidth}>${el.clientWidth} in ${widths.join(' ')}` : false
  })

test.describe('the session screen, chat first', () => {
  test.beforeEach(async ({ page }) => {
    await scenario(page, 'busy')
    await page.goto(PATH)
    await expect(page.getByRole('heading', { level: 1, name: NAME }).first()).toBeVisible()
  })

  test('opens on Chat, with the three views as links', async ({ page, size }) => {
    const links = views(page).getByRole('link')
    await expect(links).toHaveText(['Chat', 'Terminal', 'Spend'])
    await expect(views(page).getByRole('link', { name: 'Chat' })).toHaveAttribute(
      'aria-current',
      'page',
    )
    // The header, because the reason Resume gives for being off names the
    // state too, and that reason is not on screen.
    if (size === 'phone') {
      const menu = await openMore(page)
      await expect(menu.locator('.session__status').getByText('waiting for trust')).toBeVisible()
    } else {
      await expect(page.locator('.m3-page-header')).toContainText('Waiting for trust')
    }
  })

  test("streams a turn, and draws Claude's request with its answers at the composer", async ({ page }) => {
    await turn(page)
    await expect(page.getByText('Running the tests.')).toBeVisible()
    await expect(page.getByText('cargo test').first()).toBeVisible()
    for (const name of ['Approve', 'Decline', 'More answers']) {
      await expect(page.getByRole('button', { name, exact: true })).toBeVisible()
    }
    await expect(page.getByRole('status')).toHaveText('Claude is waiting for your answer.')
    // The new thread is in the URL, so a reload continues it.
    await expect(page).toHaveURL(new RegExp(`thread=${THREAD}`))
  })

  test('Approve answers the request, and the turn ends with its output and usage', async ({ page }) => {
    await turn(page)
    await page.getByRole('button', { name: 'Approve', exact: true }).click()

    await expect(asking(page)).toHaveCount(0)
    await expect(page.getByRole('status')).toHaveText('Claude finished.')
    await expect(page.getByRole('button', { name: 'Context window 15% used' })).toBeVisible()
    await page.getByRole('button', { name: /^Command/ }).click()
    await expect(page.getByText('test result: ok')).toBeVisible()
  })

  test('Stop cancels a turn that is waiting', async ({ page }) => {
    await turn(page)
    await page.getByRole('button', { name: 'Stop Claude' }).click()
    await expect(page.getByRole('status')).toHaveText('Claude stopped.')
    await expect(asking(page)).toHaveCount(0)
  })

  test('the picker sends the harness picked, and the thread keeps it', async ({ page }) => {
    await page.getByRole('button', { name: 'Harness: Claude' }).click()
    await page.getByRole('menuitemradio', { name: 'opencode' }).click()
    const label = `Message opencode in ${NAME}`
    await page.getByLabel(label, { exact: true }).fill('list the files')
    await page.getByRole('button', { name: 'Send' }).click()
    await expect(page.getByText('opencode asks to run')).toBeVisible()
    await expect(
      page.getByRole('button', { name: 'Harness: opencode, kept by this chat' }),
    ).toBeDisabled()
  })

  test('a harness with no login names the command to run on the machine', async ({ page }) => {
    await page.getByRole('button', { name: 'Harness: Claude' }).click()
    await page.getByRole('menuitemradio', { name: 'Gemini' }).click()
    const label = `Message Gemini in ${NAME}`
    await page.getByLabel(label, { exact: true }).fill('hello')
    await page.getByRole('button', { name: 'Send' }).click()
    const alert = page.getByRole('alert')
    await expect(alert.getByRole('heading')).toHaveText('Gemini is not logged in as work on cachyos-g14')
    await expect(alert.getByText('run gemini and sign in')).toBeVisible()
    await expect(alert.getByRole('button', { name: 'Retry' })).toBeVisible()
  })

  test('a thread in the URL replays its transcript', async ({ page }) => {
    await page.goto(`${PATH}?thread=${THREAD}`)
    await expect(page.getByText('Is the core crate green?')).toBeVisible()
    await expect(page.locator('.chat__markdown strong')).toHaveText('326')
    await expect(page.getByRole('button', { name: 'Harness: Claude, kept by this chat' })).toBeDisabled()
  })

  test('a short link in a chat turn is 44 px wide and owns every row of its own line', async ({ page, size }) => {
    test.skip(size !== 'phone', 'the 44 px rule is the phone rule')
    await page.goto(`${PATH}?thread=${THREAD}`)
    const link = page.getByRole('link', { name: '#663' })
    const measure = () => link.evaluate((el) => {
      const rect = el.getBoundingClientRect()
      const after = getComputedStyle(el, '::after')
      // The ::after offsets are negative when it reaches outside the link's own box.
      const width = rect.width - Math.min(0, parseFloat(after.left)) - Math.min(0, parseFloat(after.right))
      // Lines are about 22 px apart, so the overlay must stay inside the line: hit-test each row.
      const x = rect.left + rect.width / 2
      const stolen = []
      for (let y = Math.ceil(rect.top) + 1; y < rect.bottom - 1; y += 2) {
        const hit = document.elementFromPoint(x, y)
        if (hit !== el && !el.contains(hit)) stolen.push(y - rect.top)
      }
      return { width, stolen }
    })
    // The link is drawn again when the thread's worktree arrives; a detached node measures NaN.
    let reach = await measure()
    await expect.poll(async () => (reach = await measure()).width).toBeGreaterThanOrEqual(44)
    expect(reach.stolen).toEqual([])
  })

  test('a thread the workspace does not have is refused by name', async ({ page }) => {
    await page.goto(`${PATH}?thread=ffffffff`)
    const alert = page.getByRole('alert')
    await expect(alert).toContainText('This workspace has no chat with that id.')
    await expect(alert).toContainText(`${NAME} has no chat thread ffffffff`)
  })

  test('passes axe', async ({ page }) => {
    await turn(page)
    await axe(page)
  })

  /** Y-424: the image goes to the daemon, and the turn carries its path. */
  test('attaches an image, removes it, and sends the path of the one kept', async ({ page }) => {
    const shot = {
      name: 'shot.png',
      mimeType: 'image/png',
      buffer: Buffer.from('89504e470d0a1a0a0000000d49484452', 'hex'),
    }
    const picker = page.locator('input[type="file"]')
    await picker.setInputFiles(shot)
    await expect(page.getByRole('img', { name: 'Image 1' })).toBeVisible()
    await expect(page.getByText('Attached')).toBeVisible()
    await page.getByRole('button', { name: 'Remove image 1' }).click()
    await expect(page.getByRole('img', { name: 'Image 1' })).toHaveCount(0)

    await picker.setInputFiles(shot)
    await expect(page.getByText('Attached')).toBeVisible()
    await composer(page).fill('what is in it?')
    await page.getByRole('button', { name: 'Send' }).click()
    const you = page.locator('.turn[data-who="you"]')
    await expect(you).toContainText('what is in it?')
    await expect(you).toContainText('/home/u/.yantra/keep/web/1a2b3c4d/images/Y0123456789abcdef-2.png')
    await expect(page.getByRole('list', { name: 'Images' })).toHaveCount(0)
  })

  /** The composer names the agent and the workspace at every width, and its status line
   *  says nothing until the turn's state changes. */
  test('names the agent and the workspace on the phone too, with a silent status line', async ({ page }) => {
    await expect(composer(page)).toBeVisible()
    await expect(page.locator('.composer__status')).toHaveText('')
  })

  /** Y-717: one tonal verb and one menu; the other verb and Delete wait in the menu. */
  test('keeps one tonal or filled button and one menu in the page header', async ({ page, size }) => {
    test.skip(size === 'phone', 'the phone keeps them in the app bar (Y-757)')
    const header = page.locator('.m3-page-header')
    await expect(header.locator('[data-variant="tonal"], [data-variant="filled"]')).toHaveCount(1)
    await expect(header.locator('[aria-haspopup="menu"]')).toHaveCount(1)
  })

  /** Y-757: on the phone the verb and the menu sit in the app bar, the status is in the menu, and the
   *  picker and the git split share a row above a thread that starts in the top 40 %. */
  test('cuts the phone header to the app bar and one chat row', async ({ page, size }) => {
    test.skip(size !== 'phone', 'the app bar slot is the phone board')
    const bar = page.locator('.m3-top-app-bar')
    await expect(bar.getByRole('button', { name: /^(Stop|Resume)$/ })).toHaveCount(0)
    const menu = await openMore(page)
    await expect(menu.locator('.session__status').getByText('waiting for trust')).toBeVisible()
    await expect(menu.getByRole('menuitem', { name: /^Stop/ })).toBeVisible()
    await screenshot(page, 'session-more-menu', 'busy', size)
    await page.keyboard.press('Escape')
    await expect(page.getByRole('menu')).toBeHidden()

    await page.goto(`${PATH}?thread=${THREAD}`)
    const picker = await page.getByRole('button', { name: /^Threads,/ }).boundingBox()
    const split = await page.locator('.git__split').boundingBox()
    expect(Math.abs(picker!.y - split!.y)).toBeLessThan(8)
    expect(await clipped(page), 'the picker label is cut').toBe(false)
    // The turns sit at the foot of the region (justify-end), so the region's top is where the thread begins.
    const thread = await page.getByRole('region', { name: 'Conversation' }).boundingBox()
    expect(thread!.y).toBeLessThan(page.viewportSize()!.height * 0.4)
  })

  /** Y-757: a new thread and a titled one both keep the whole picker label beside the git action. */
  test('does not clip the thread picker at 390 px', async ({ page, size }) => {
    test.skip(size !== 'phone', 'the one-row header is the phone board')
    await page.goto(PATH)
    await expect(page.getByRole('button', { name: /^Threads, New thread/ })).toBeVisible()
    expect(await clipped(page), 'the picker label is cut').toBe(false)
    const picker = await page.getByRole('button', { name: /^Threads,/ }).boundingBox()
    const split = await page.locator('.git__split').boundingBox()
    expect(Math.abs(picker!.y - split!.y)).toBeLessThan(8)
  })

  /** **Finding 120.** `yantra-web` is waiting for trust, so Resume is off and
   *  Send is off until something is typed. Neither may go quiet about it. */
  test('says why Send and Resume are off', async ({ page }) => {
    await expect(page.getByRole('button', { name: 'Send' })).toHaveAccessibleDescription(
      'Type a message to send it.',
    )
    await page.getByRole('button', { name: 'More actions' }).click()
    await expect(page.getByRole('menuitem', { name: /^Resume/ })).toContainText(
      `Resume needs an agent that has ended, and ${NAME} is waiting for trust.`,
    )
    await page.keyboard.press('Escape')

    await composer(page).fill('run the whole crate')
    await expect(page.getByRole('button', { name: 'Send' })).toHaveAccessibleDescription('')
  })

  /** The walk runs on Spend rather than Chat: `keyboard.ts` reads the
   *  focused element, and m3's text field draws its ring on the box around the
   *  input, so the composer reads as a stop with no indicator. */
  test('walks by keyboard', async ({ page }) => {
    await open(page, 'Spend')
    await expect(page.getByText('This session')).toBeVisible()
    await keyboardWalk(page, 12)
  })

  test('the thread starts at the same edge as the header and the composer', async ({ page, size }) => {
    test.skip(size === 'phone', 'the phone title sits after the back button in the app bar')
    await turn(page)
    const left = async (selector: string) => (await page.locator(selector).first().boundingBox())!.x
    const thread = await left('.chat__turns')
    expect(Math.abs(thread - (await left('h1')))).toBeLessThan(2)
    expect(Math.abs(thread - (await left('.composer-dock')))).toBeLessThan(2)
  })

  test('looks like the board', async ({ page, size }) => {
    await turn(page)
    await screenshot(page, 'session-chat', 'busy', size)
  })
})

test.describe('the session screen, the other two views', () => {
  test.beforeEach(async ({ page }) => {
    await scenario(page, 'busy')
    await page.goto(PATH)
    await expect(page.getByRole('heading', { level: 1, name: NAME }).first()).toBeVisible()
  })

  test('the Terminal view attaches a pane and says so in the bar', async ({ page, size }) => {
    await open(page, 'Terminal')

    await expect(page.locator('.xterm-rows')).toContainText('Do you want to proceed?')
    await expect(page.getByRole('status')).toContainText('Attached · ')
    await expect(page.locator('.session__bar').getByRole('status')).toBeVisible()
    if (size === 'phone') {
      // PhoneSessionTerminal: the keys a soft keyboard has no row for.
      await expect(page.getByRole('toolbar', { name: 'Keys' })).toBeVisible()
      await expect(page.getByText('The terminal is the fallback;')).toHaveCount(0)
    }
    await axe(page)
    await paneSettled(page)
    await screenshot(page, 'session-terminal', 'busy', size)
  })

  /** **WCAG 2.1.2, and the worst thing the review found.** xterm hands Tab to
   *  the shell — `Keys.tsx` ships a Tab button because of it — so the pane needs
   *  an exit that is not Tab. Escape then Tab is it, and the line under the pane
   *  is where a keyboard reads that. */
  test('lets a keyboard leave the pane, and still sends Tab to the shell', async ({ page, size }) => {
    await open(page, 'Terminal')
    await expect(page.locator('.xterm-rows')).toContainText('Do you want to proceed?')
    const hint = page.locator('.terminal__escape')
    await expect(hint).toHaveText(/Esc then Tab leaves the pane/)
    if (size === 'phone') {
      // Clipped to a pixel for a screen reader, which is not "visible" to a person.
      expect((await hint.boundingBox())!.width).toBeLessThanOrEqual(1)
    } else {
      await expect(hint).toBeVisible()
    }

    const pane = page.locator('.xterm-helper-textarea')
    await pane.focus()
    await expect(pane).toBeFocused()

    // Tab on its own is the shell's, and moves no focus.
    await page.keyboard.press('Tab')
    await expect(pane).toBeFocused()

    await page.keyboard.press('Escape')
    await page.keyboard.press('Tab')
    await expect(pane).not.toBeFocused()
    await expect(page.locator('.terminal__escape')).toBeFocused()
  })

  /** **4.1.2, finding 108.** The key row calls itself a toolbar, so it owes a
   *  keyboard one tab stop and the arrow keys inside it. */
  test('walks the phone key row with the arrow keys, from one tab stop', async ({ page, size }) => {
    test.skip(size !== 'phone', 'the key row is the phone board')
    await open(page, 'Terminal')
    const row = page.getByRole('toolbar', { name: 'Keys' })
    await expect(row).toBeVisible()

    const keys = row.getByRole('button')
    await keys.first().focus()
    await page.keyboard.press('ArrowRight')
    await expect(keys.nth(1)).toBeFocused()
    await page.keyboard.press('ArrowLeft')
    await page.keyboard.press('ArrowLeft')
    await expect(keys.last()).toBeFocused()

    // One stop: Tab leaves the row rather than walking the other six keys.
    await page.keyboard.press('Tab')
    await expect(row.locator(':focus')).toHaveCount(0)
  })

  /** The transcript is the Terminal's History: opening it is the request that reads it. */
  test("the Terminal's History reads over ssh, on request", async ({ page }) => {
    await open(page, 'Terminal')
    await expect(page.locator('.xterm-rows')).toContainText('Do you want to proceed?')
    await expect(page.getByText('read from the transcript on')).toHaveCount(0)

    await page.getByRole('button', { name: 'Show History' }).click()
    await expect(
      page.getByText(
        'What the agent in this terminal said, read from its transcript on cachyos-g14. Chat turns are not here.',
      ),
    ).toBeVisible()
    await expect(page.getByText('read from the transcript on cachyos-g14 over ssh')).toBeVisible()
    await expect(page.getByText('the last 50 of 1,944 records')).toBeVisible()
    await expect(page.getByRole('button', { name: 'Refresh', exact: true })).toBeVisible()
    // The tab is the terminal, so the history has no link to itself.
    await expect(page.getByRole('link', { name: 'Take control' })).toHaveCount(0)
    await axe(page)
  })

  test('an old ?view=transcript link lands on the Terminal', async ({ page }) => {
    await page.goto(`${PATH}?view=transcript`)
    await expect(views(page).getByRole('link', { name: 'Terminal' })).toHaveAttribute('aria-current', 'page')
  })

  /** ADR-0019 and D6 §5.1: spend is an ssh transcript read, so it is asked for
   *  when the view opens and never on a timer, and there is no fleet total. */
  test('the Spend view reads spend on request, per workspace', async ({ page, size }) => {
    await open(page, 'Spend')

    await expect(page.getByRole('button', { name: 'Read spend' })).toBeVisible()
    await expect(page.getByText('This session')).toBeVisible()
    await expect(page.getByText('tokens, unpriced')).toBeVisible()
    await expect(page.getByText(/Read over ssh from the Terminal agent's transcript on .*, only when you ask; chat turns and other workspaces are not counted\./)).toBeVisible()
    await expect(page.getByText('.jsonl')).toHaveCount(0)
    // Finding 128: the board dates the price table `4 Sep`, not `2026-08-11`.
    await expect(page.getByText('prices as of 2 Nov')).toBeVisible()
    await axe(page)
    await screenshot(page, 'session-spend', 'busy', size)
  })
})

/** `docs-sweep` finished and its tmux session is gone. The chat runs in a
 *  worktree of its own, so it stays open; Resume is the header's. */
test.describe('a session that has ended', () => {
  test('keeps the chat open, and offers Resume in the header', async ({ page }) => {
    await scenario(page, 'busy')
    await page.goto('/w/docs-sweep')

    await expect(
      page.getByLabel('Message Claude in docs-sweep', { exact: true }),
    ).toBeVisible()
    await expect(page.getByRole('button', { name: 'Resume' })).toBeEnabled()
    await axe(page)
  })
})

/** ADR-0022. The same terminal, told a machine and a session instead of a
 *  workspace: `scratch` is the tmux session on `cachyos-g14` no workspace
 *  claims. */
test.describe('the terminal for a session no workspace claims', () => {
  test('attaches by machine and session, and offers Kill', async ({ page, size }) => {
    await scenario(page, 'busy')
    await page.goto(route('session-terminal').path)

    await expect(page.getByRole('heading', { level: 1, name: 'scratch' }).first()).toBeVisible()
    await expect(page.locator('.xterm-rows')).toContainText('Do you want to proceed?')
    await expect(page.getByRole('status')).toContainText('Attached · ')
    await expect(page.getByRole('button', { name: 'Kill' })).toBeVisible()
    await axe(page)
    await paneSettled(page)
    await screenshot(page, 'session-unclaimed', 'busy', size)
  })

  /** ADR-0022 §5: a session that went away between the list and the tap is the
   *  ordinary case, and it is refused by name rather than drawn as a pane that
   *  never fills. */
  test('draws a session that is not there as a refusal naming it', async ({ page, size }) => {
    test.skip(size !== 'desktop', 'one size is enough for the wire')
    await scenario(page, 'busy')
    await page.goto('/m/cachyos-g14/s/gone')

    const alert = page.getByRole('alert')
    await expect(alert).toContainText('tmux gone on cachyos-g14 has no terminal to attach to')
    await expect(alert).toContainText("can't find session: =gone")
    // 4.1.3: the line that speaks while the pane is live is the one that has to
    // carry the end, so it stays rather than going with what ended it.
    await expect(page.getByRole('status')).toContainText('Refused')
  })
})

/** Y-720: on a phone the pane runs edge to edge and the status rides above it, so
 *  the box the fixture draws at the pane's own width is not wrapped. */
test.describe('the terminal fits the phone', () => {
  const fits = async (page: Page, bar: string) => {
    const rows = page.locator('.xterm-rows')
    await expect(rows).toContainText('Do you want to proceed?')
    await paneSettled(page)

    const pane = (await page.locator('.terminal__pane').boundingBox())!
    const width = page.viewportSize()!.width
    expect(pane.x).toBeLessThanOrEqual(0.5)
    expect(pane.x + pane.width).toBeGreaterThanOrEqual(width - 0.5)

    const status = page.locator(`${bar} [role="status"]`)
    await expect(status).toBeVisible()
    const above = (await status.boundingBox())!
    expect(above.y + above.height).toBeLessThanOrEqual(pane.y)
    expect(await status.evaluate((el) => el.scrollWidth <= el.clientWidth)).toBe(true)

    // The question's row still ends on the box border, so nothing wrapped.
    const row = (await rows.locator('> div', { hasText: 'Do you want to proceed?' }).first().textContent())!
    expect(row.trimEnd().endsWith('│')).toBe(true)

    expect((await page.locator('.terminal__escape').boundingBox())!.width).toBeLessThanOrEqual(1)
  }

  test('on the workspace terminal', async ({ page, size }) => {
    test.skip(size !== 'phone', 'the edge-to-edge pane is the phone board')
    await scenario(page, 'busy')
    await page.goto(`${PATH}?view=terminal`)
    await fits(page, '.session__bar')
  })

  test('on the unclaimed session', async ({ page, size }) => {
    test.skip(size !== 'phone', 'the edge-to-edge pane is the phone board')
    await scenario(page, 'busy')
    await page.goto(route('session-terminal').path)
    await fits(page, '.session-terminal__row')
  })
})

/** Y-770: the frame and xterm's ground are one scheme role, not xterm's own black. The light picture is `session-terminal`. */
test.describe('the terminal sits on one scheme colour', () => {
  for (const [colorScheme, role, on] of [
    ['light', 'inverse-surface', 'inverse-on-surface'],
    ['dark', 'surface-container-low', 'on-surface'],
  ] as const) {
    test(`in ${colorScheme}`, async ({ page, size }) => {
      await page.emulateMedia({ colorScheme })
      await scenario(page, 'busy')
      await page.goto(`${PATH}?view=terminal`)
      await expect(page.locator('.xterm-rows')).toContainText('Do you want to proceed?')
      await paneSettled(page)

      const pane = page.locator('.terminal__pane')
      const drawn = await pane.evaluate(
        (el, roles) => {
          const probe = document.createElement('i')
          probe.style.cssText = `background: var(--md-sys-color-${roles.role}); color: var(--md-sys-color-${roles.on})`
          document.body.append(probe)
          const want = getComputedStyle(probe)
          const frame = getComputedStyle(el)
          const read = {
            role: want.backgroundColor,
            on: want.color,
            frame: frame.backgroundColor,
            text: frame.color,
            xterm: getComputedStyle(el.querySelector('.xterm-scrollable-element')!).backgroundColor,
            corner: parseFloat(frame.borderTopLeftRadius),
            clip: frame.overflow,
          }
          probe.remove()
          return read
        },
        { role, on },
      )
      expect(drawn.frame).toBe(drawn.role)
      expect(drawn.xterm).toBe(drawn.role)
      expect(drawn.text).toBe(drawn.on)
      expect(drawn.corner).toBeGreaterThan(0)
      expect(drawn.clip).toBe('hidden')
      if (colorScheme === 'dark') await screenshot(page, 'session-terminal-dark', 'busy', size)
    })
  }
})
