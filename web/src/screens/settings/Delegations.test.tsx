import { afterEach, describe, expect, it, vi } from 'vitest'
import { cleanup, fireEvent, screen, waitFor, within } from '@testing-library/react'
import { startAuthentication } from '@simplewebauthn/browser'
import * as contract from '@/contract.gen'
import type { Delegations } from '@/api'
import { mountSettings, sent, unmountSettings, type Answer, type Answers } from './harness'

vi.mock('@simplewebauthn/browser', () => ({
  startAuthentication: vi.fn(),
  startRegistration: vi.fn(),
}))

afterEach(() => {
  cleanup()
  unmountSettings()
  vi.mocked(startAuthentication).mockReset()
})

const LISTED: Delegations = contract.delegations
const NONE: Delegations = { hub: 'yantra-box', delegations: [] }
const OPTIONS = { publicKey: { challenge: 'Y2hhbGxlbmdl', rpId: 'localhost' } }
const TERMS = { account: 'biswa', workspaces: ['api'], days: 7, mode: 'auto-accept-edits' }
const START = 'POST /api/delegations/approve/start'
const FINISH = 'POST /api/delegations/approve/finish'

const mount = (answers: Answers = {}, size: 'desktop' | 'phone' = 'desktop') =>
  mountSettings(size, '/settings/delegations', { 'GET /api/delegations': [200, NONE], ...answers })

/** Opens the sheet, types the account and picks the workspace `api`. */
async function fill(account = 'biswa') {
  fireEvent.click(await screen.findByRole('button', { name: 'Lend' }))
  const sheet = await screen.findByRole('dialog', { name: 'Lend Chat threads to an account' })
  fireEvent.change(within(sheet).getByLabelText('Account on the hub'), { target: { value: account } })
  fireEvent.click(await within(sheet).findByRole('button', { name: 'api' }))
  return sheet
}

const approve = (sheet: HTMLElement) => fireEvent.click(within(sheet).getByRole('button', { name: 'Approve' }))

describe('Delegations', () => {
  it('lists a delegation with its scope, its mode, its end and the passkey that approved it', async () => {
    mount({ 'GET /api/delegations': [200, LISTED] })
    const group = await screen.findByRole('region', { name: 'biswa' })
    expect(within(group).getByText('Chat threads in mcp-gateway')).toBeTruthy()
    expect(within(group).getByText(/^Accept edits · ends/).textContent).toContain('approved with iPhone')
    expect(within(group).getByText('mcp-gateway is 2002Bishwajeet/mcp-gateway on cachyos-g14')).toBeTruthy()
  })

  it('shows each refused call first, and keeps the uses behind a disclosure', async () => {
    mount({ 'GET /api/delegations': [200, LISTED] })
    const group = await screen.findByRole('region', { name: 'biswa' })
    expect(within(group).getByText('Refused GET /workspaces')).toBeTruthy()
    expect(within(group).getByText(/^Answered/).textContent).toContain('403 · outside the delegated routes')
    const uses = within(group).getByRole('button', { name: /1 use since the hub started/ })
    expect(uses.getAttribute('aria-expanded')).toBe('false')
    expect(within(group).queryByText('Started a turn in mcp-gateway')).toBeNull()
    fireEvent.click(uses)
    expect(await within(group).findByText('Started a turn in mcp-gateway')).toBeTruthy()
    // The prompt is never on the wire: its length is, and its hash stays out of the row.
    expect(within(group).getByText(/prompt of/).textContent).toContain('412')
    expect(group.textContent).not.toContain(LISTED.delegations[0]!.uses[0]!.promptSha256)
  })

  it('says no account holds one, and still offers to lend', async () => {
    mount()
    expect(await screen.findByText('No account holds a delegation')).toBeTruthy()
    expect(screen.getByRole('button', { name: 'Lend' })).toBeTruthy()
  })

  it('draws the read’s failure with the daemon’s words', async () => {
    mount({ 'GET /api/delegations': [403, 'node nX is on this tailnet but is not yours'] })
    expect(await screen.findByRole('heading', { name: 'The delegations could not be read' })).toBeTruthy()
  })

  it('revokes only after the owner confirms', async () => {
    const asked = mount({ 'GET /api/delegations': [200, LISTED], 'DELETE /api/delegations/biswa': [204] })
    const group = await screen.findByRole('region', { name: 'biswa' })
    fireEvent.click(within(group).getByRole('button', { name: 'Revoke' }))
    const confirm = await screen.findByRole('dialog', { name: 'Revoke the delegation of biswa?' })
    expect(confirm.textContent).toContain('Its threads and worktrees stay.')
    expect(asked).not.toContain('DELETE /api/delegations/biswa')
    fireEvent.click(within(confirm).getByRole('button', { name: 'Revoke' }))
    await waitFor(() => expect(asked).toContain('DELETE /api/delegations/biswa'))
    await waitFor(() => expect(asked.filter((one) => one === 'GET /api/delegations')).toHaveLength(2))
  })

  it('keeps the delegation when the owner backs out of the confirm', async () => {
    const asked = mount({ 'GET /api/delegations': [200, LISTED] })
    const group = await screen.findByRole('region', { name: 'biswa' })
    fireEvent.click(within(group).getByRole('button', { name: 'Revoke' }))
    fireEvent.click(within(await screen.findByRole('dialog')).getByRole('button', { name: 'Keep it' }))
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull())
    expect(asked.some((one) => one.startsWith('DELETE'))).toBe(false)
  })

  it('says a revoke that failed under the row', async () => {
    mount({ 'GET /api/delegations': [200, LISTED], 'DELETE /api/delegations/biswa': [500, 'could not write passkeys.toml'] })
    const group = await screen.findByRole('region', { name: 'biswa' })
    fireEvent.click(within(group).getByRole('button', { name: 'Revoke' }))
    fireEvent.click(within(await screen.findByRole('dialog')).getByRole('button', { name: 'Revoke' }))
    expect(await within(group).findByText('The delegation of biswa was not revoked')).toBeTruthy()
  })
})

describe('the approval sheet', () => {
  it('defaults to 7 days and accept edits, and waits for an account and a workspace', async () => {
    mount()
    fireEvent.click(await screen.findByRole('button', { name: 'Lend' }))
    const sheet = await screen.findByRole('dialog', { name: 'Lend Chat threads to an account' })
    expect(within(sheet).getByRole('radio', { name: '7 days' }).getAttribute('aria-checked')).toBe('true')
    expect(within(sheet).getByRole('radio', { name: 'Accept edits' }).getAttribute('aria-checked')).toBe('true')
    expect(within(sheet).queryByRole('radio', { name: 'Auto' })).toBeNull()
    expect(within(sheet).getByText(/A login account on yantra-box/)).toBeTruthy()
    const button = within(sheet).getByRole('button', { name: 'Approve' })
    expect(button.hasAttribute('disabled') || button.getAttribute('aria-disabled') === 'true').toBe(true)
    // Only a workspace that loads is offered.
    expect(await within(sheet).findByRole('button', { name: 'api' })).toBeTruthy()
    expect(within(sheet).queryByRole('button', { name: 'typo' })).toBeNull()
  })

  it('says that full access gives the account a shell on each named machine', async () => {
    mount()
    const sheet = await fill()
    fireEvent.click(within(sheet).getByRole('radio', { name: 'Full access' }))
    expect(await within(sheet).findByText('Nothing asks you. biswa gets a shell on each named machine.')).toBeTruthy()
  })

  it('asks for the passkey and sends the same fields at the start and at the finish', async () => {
    const bodies: Record<string, unknown> = {}
    const keep =
      (key: string, reply: Answer) =>
      (init?: RequestInit): Answer => {
        bodies[key] = sent(init)
        return reply
      }
    const asked = mount({
      [START]: keep(START, [200, { ceremony: 'c9', options: OPTIONS, workspaces: [] }]),
      [FINISH]: keep(FINISH, [201, LISTED.delegations[0]]),
    })
    vi.mocked(startAuthentication).mockResolvedValue({ id: 'k' } as never)
    const sheet = await fill(' biswa ')
    approve(sheet)

    await waitFor(() => expect(asked).toContain(FINISH))
    expect(startAuthentication).toHaveBeenCalledWith({ optionsJSON: OPTIONS.publicKey })
    expect(bodies[START]).toEqual(TERMS)
    expect(bodies[FINISH]).toEqual({ ceremony: 'c9', credential: { id: 'k' }, terms: TERMS })
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull())
    await waitFor(() => expect(asked.filter((one) => one === 'GET /api/delegations')).toHaveLength(2))
  })

  const begun: Answer = [200, { ceremony: 'c9', options: OPTIONS, workspaces: [] }]
  const failures: [name: string, answers: Answers, title: string][] = [
    ['an account the hub does not have', { [START]: [404, 'this hub has no account biswa'] }, 'This hub has no account by that name'],
    [
      'an account that takes no delegation',
      { [START]: [400, 'the account biswa takes no delegation: it is a member of the yantra group, which is this machine\'s owner'] },
      'That account cannot take a delegation',
    ],
    [
      'a passkey the hub does not hold',
      { [START]: begun, [FINISH]: [403, 'this passkey is not enrolled on this hub, so it approves nothing.'] },
      'This passkey is not enrolled on this hub',
    ],
    [
      'an assertion for other fields',
      { [START]: begun, [FINISH]: [400, 'the approval is for other fields than the ones sent.'] },
      'The approval was for other fields',
    ],
    [
      'a read-only session',
      { [START]: [403, 'this session is read-only: it reads the dashboard and changes nothing'] },
      'This session only reads',
    ],
    [
      'too many open prompts',
      { [START]: [429, 'this device started 16 passkey prompts and finished none. Finish one, or wait 5 minutes.'] },
      'Too many passkey prompts are open',
    ],
  ]
  for (const [name, answers, title] of failures) {
    it(`says ${name} in its own words and approves nothing`, async () => {
      const asked = mount(answers)
      vi.mocked(startAuthentication).mockResolvedValue({ id: 'k' } as never)
      const sheet = await fill()
      approve(sheet)
      const alert = await within(sheet).findByRole('alert')
      expect(alert.textContent).toContain(title)
      // The sheet stays open, and the list is not read again.
      expect(screen.getByRole('dialog', { name: 'Lend Chat threads to an account' })).toBeTruthy()
      expect(asked.filter((one) => one === 'GET /api/delegations')).toHaveLength(1)
    })
  }

  it('says a cancelled tap approved nothing, and sends no finish', async () => {
    const asked = mount({ [START]: begun })
    vi.mocked(startAuthentication).mockRejectedValue(Object.assign(new Error('The operation was aborted.'), { name: 'NotAllowedError' }))
    const sheet = await fill()
    approve(sheet)
    expect((await within(sheet).findByRole('alert')).textContent).toContain('The passkey was not used')
    expect(asked).not.toContain(FINISH)
  })

  it('draws the daemon’s own sentence for a refusal it has no words for', async () => {
    mount({ [START]: [409, 'workspace api has no GitHub repository, so it cannot be delegated'] })
    const sheet = await fill()
    approve(sheet)
    const alert = await within(sheet).findByRole('alert')
    expect(alert.textContent).toContain('The delegation was not approved')
    expect(alert.textContent).toContain('workspace api has no GitHub repository')
  })

  it('opens as a bottom sheet on a phone, with the same fields', async () => {
    mount({}, 'phone')
    const sheet = await fill()
    expect(within(sheet).getByRole('radio', { name: '30 days' })).toBeTruthy()
    expect(within(sheet).getByRole('button', { name: 'Approve' })).toBeTruthy()
  })
})
