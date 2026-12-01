import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { startAuthentication, type PublicKeyCredentialRequestOptionsJSON } from '@simplewebauthn/browser'
import type { About, DelegationMode, Delegations, DelegationTerms } from '@/api'
import { fetchJson, fields } from '@/api/client'
import { type ApiError, isReadOnly } from '@/api/errors'
import { keys } from '@/api/keys'
import { ceremony } from '@/api/passkey'

/** The three modes the sheet offers, by the Chat's wire names. `auto` is left
 *  out: ADR-0049 gives no words for it. */
export const MODES = ['supervised', 'auto-accept-edits', 'full-access'] as const satisfies readonly DelegationMode[]
export type OfferedMode = (typeof MODES)[number]

export const MODE_LABEL: Record<DelegationMode, string> = {
  supervised: 'Supervised',
  'auto-accept-edits': 'Accept edits',
  auto: 'Auto',
  'full-access': 'Full access',
}

/** What each mode lets a delegated turn do with no request. The accept-edits
 *  line is Claude Code's own rule, read on 2026-12-01: edits and the commands
 *  mkdir, touch, rm, rmdir, mv, cp and sed pass inside the working directory,
 *  and everything else asks. */
export function modeSays(mode: OfferedMode, account: string): string {
  if (mode === 'supervised') return 'Each edit and each command asks you first.'
  if (mode === 'auto-accept-edits') {
    return 'The turn changes, moves and deletes files in its own worktree with no request. Every other command asks you, and so does a write outside the worktree.'
  }
  return `Nothing asks you. ${account || 'The account'} gets a shell on each named machine.`
}

/** Why an approval did not make a delegation, as the sheet words it. */
export type ApprovalFailure =
  | 'unknown-account'
  | 'excluded-account'
  | 'no-passkey'
  | 'cancelled'
  | 'mismatch'
  | 'read-only'
  | 'limit'
  | 'other'

const NO_ACCOUNT = 'this hub has no account'
const EXCLUDED = 'takes no delegation'
const NO_PASSKEY = 'this passkey is not enrolled on this hub'
const OTHER_FIELDS = 'the approval is for other fields'

/** Reads the daemon's status and the start of its sentence (`delegation.rs`,
 *  `passkey.rs`), and the browser's own refusal, which has no status. */
export function approvalFailure(error: Pick<ApiError, 'kind' | 'status' | 'said'>): ApprovalFailure {
  const { kind, status, said } = error
  if (isReadOnly(status, said)) return 'read-only'
  if (status === 404 && said.startsWith(NO_ACCOUNT)) return 'unknown-account'
  if (status === 400 && said.includes(EXCLUDED)) return 'excluded-account'
  if (status === 403 && said.startsWith(NO_PASSKEY)) return 'no-passkey'
  if (status === 400 && said.startsWith(OTHER_FIELDS)) return 'mismatch'
  if (status === 429) return 'limit'
  if (kind === 'refused' && status === undefined) return 'cancelled'
  return 'other'
}

/** The headline and the next step for each failure. `other` keeps the
 *  daemon's own sentence, which the sheet draws under it. */
export const APPROVAL_SAYS: Record<ApprovalFailure, { title: string; next: string }> = {
  'unknown-account': {
    title: 'This hub has no account by that name',
    next: 'Type the login name of an account on the hub, as whoami prints it there.',
  },
  'excluded-account': {
    title: 'That account cannot take a delegation',
    next: 'Root, the Yantra account, the proxy account and a member of the yantra group already hold more than a delegation lends.',
  },
  'no-passkey': {
    title: 'This passkey is not enrolled on this hub',
    next: 'Approve from a device that Settings, Devices lists.',
  },
  cancelled: {
    title: 'The passkey was not used',
    next: 'Nothing was approved. Tap Approve again and finish the passkey prompt.',
  },
  mismatch: {
    title: 'The approval was for other fields',
    next: 'Nothing was approved. Check the sheet and tap Approve again.',
  },
  'read-only': {
    title: 'This session only reads',
    next: 'Sign in with a passkey on this device, then approve.',
  },
  limit: {
    title: 'Too many passkey prompts are open',
    next: 'Finish one, or wait 5 minutes and approve again.',
  },
  other: {
    title: 'The delegation was not approved',
    next: 'The hub said why:',
  },
}

/** *started by biswa on yantra-box*, the label ADR-0049 decision 11 puts on a
 *  delegate's thread. The hub's name is the first label of About's HTTPS host. */
export function startedBy(account: string, about?: Pick<About, 'https'> | null): string {
  let hub = 'the hub'
  if (about?.https) {
    try {
      hub = new URL(about.https).hostname.split('.')[0] || hub
    } catch {
      // An origin that does not parse names no hub, so the label says "the hub".
    }
  }
  return `started by ${account} on ${hub}`
}

export function useDelegations() {
  return useQuery<Delegations, ApiError>({
    queryKey: keys.delegations(),
    queryFn: ({ signal }) => fetchJson<Delegations>('/api/delegations', { signal }, fields('delegations')),
  })
}

/** The approval: the daemon checks the terms, the browser asks for the
 *  passkey, and the finish sends the terms again, so the tap approves what
 *  the sheet showed. */
export function useApproveDelegation() {
  const client = useQueryClient()
  return useMutation<void, ApiError, DelegationTerms>({
    mutationFn: (terms) =>
      ceremony<PublicKeyCredentialRequestOptionsJSON, unknown>(
        '/api/delegations/approve/start',
        '/api/delegations/approve/finish',
        terms,
        (optionsJSON) => startAuthentication({ optionsJSON }),
        { terms },
      ),
    onSuccess: () => client.invalidateQueries({ queryKey: keys.delegations() }),
  })
}

/** A revoke takes a right away, so it needs no passkey tap (decision 13). */
export function useRevokeDelegation() {
  const client = useQueryClient()
  return useMutation<void, ApiError, string>({
    mutationFn: (account) =>
      fetchJson<void>(`/api/delegations/${encodeURIComponent(account)}`, { method: 'DELETE' }),
    onSuccess: () => client.invalidateQueries({ queryKey: keys.delegations() }),
  })
}
