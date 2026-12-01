import { describe, expect, it } from 'vitest'
import { ApiError } from './errors'
import { APPROVAL_SAYS, approvalFailure, modeSays, startedBy } from './delegation'

const refused = (status: number, said: string) => new ApiError('refused', said, { status })

describe('approvalFailure', () => {
  it('names each way an approval fails by the daemon’s status and words', () => {
    expect(approvalFailure(new ApiError('missing', 'this hub has no account bisw', { status: 404 }))).toBe('unknown-account')
    expect(approvalFailure(refused(400, 'the account root takes no delegation: root holds every right on this hub'))).toBe(
      'excluded-account',
    )
    expect(approvalFailure(refused(403, 'this passkey is not enrolled on this hub, so it approves nothing.'))).toBe('no-passkey')
    expect(approvalFailure(refused(400, 'the approval is for other fields than the ones sent.'))).toBe('mismatch')
    expect(approvalFailure(refused(403, 'this session is read-only: it reads the dashboard and changes nothing'))).toBe('read-only')
    expect(approvalFailure(refused(429, 'this device started 16 passkey prompts and finished none.'))).toBe('limit')
  })

  it('reads the browser’s own refusal, which has no status, as a tap that was cancelled', () => {
    expect(approvalFailure(new ApiError('refused', 'NotAllowedError: The operation was aborted.'))).toBe('cancelled')
  })

  it('keeps every other refusal as the daemon said it', () => {
    expect(approvalFailure(refused(409, 'workspace web has no GitHub repository, so it cannot be delegated'))).toBe('other')
    expect(approvalFailure(refused(400, 'a delegation lives 1, 7 or 30 days'))).toBe('other')
    expect(approvalFailure(new ApiError('network', 'Failed to fetch'))).toBe('other')
    expect(approvalFailure(new ApiError('missing', 'workspace web does not load', { status: 404 }))).toBe('other')
  })

  it('has a headline and a next step for each failure', () => {
    for (const says of Object.values(APPROVAL_SAYS)) {
      expect(says.title).not.toBe('')
      expect(says.next).not.toBe('')
    }
  })
})

describe('modeSays', () => {
  it('says that full access gives the account a shell on each named machine', () => {
    expect(modeSays('full-access', 'biswa')).toBe('Nothing asks you. biswa gets a shell on each named machine.')
    expect(modeSays('full-access', '')).toContain('The account gets a shell')
  })

  it('says what accept edits passes with no request, and that a write outside the worktree asks', () => {
    const says = modeSays('auto-accept-edits', 'biswa')
    expect(says).toContain('in its own worktree with no request')
    expect(says).toContain('a write outside the worktree')
  })
})

describe('startedBy', () => {
  it('names the account and the hub from About’s HTTPS origin', () => {
    expect(startedBy('biswa', { https: 'https://yantra-box.tail3a1b.ts.net:8443' })).toBe('started by biswa on yantra-box')
  })

  it('says "the hub" until About names one', () => {
    expect(startedBy('biswa', { https: null })).toBe('started by biswa on the hub')
    expect(startedBy('biswa')).toBe('started by biswa on the hub')
    expect(startedBy('biswa', { https: 'not a url' })).toBe('started by biswa on the hub')
  })
})
