import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import type { Guest, GuestDrive, GuestInvite, GuestInvited } from '@/api'
import { fetchJson, fields, json, type Shape } from '@/api/client'
import { isApiError, type ApiError } from '@/api/errors'
import { keys } from '@/api/keys'
import { elapsed } from '@/screens/fleet/clock'

/** The daemon answers from memory, so the list may poll (ADR-0019). */
export const GUESTS_POLL_MS = 10_000

const on = (workspace: string, thread: string, tail: string) =>
  `/api/workspaces/${encodeURIComponent(workspace)}/threads/${encodeURIComponent(thread)}/${tail}`

const list: Shape = (body) => (Array.isArray(body) ? null : 'guests')

/** Who holds a link or a visit to a thread. It polls only while somebody is
 *  listed or `watching` says the panel is open: an empty list is the usual
 *  answer, and a thread nobody was invited to asks once. */
export function useGuests(workspace: string, thread: string, watching: boolean) {
  return useQuery<Guest[], ApiError>({
    queryKey: keys.guests(workspace, thread),
    queryFn: ({ signal }) => fetchJson<Guest[]>(on(workspace, thread, 'guests'), { signal }, list),
    // Not the 30 s default: a focus must read again, since a guest may have left.
    staleTime: 0,
    refetchInterval: (query) => (watching || query.state.data?.length ? GUESTS_POLL_MS : false),
  })
}

/** `POST …/invite`: a link for one guest. 404 is a thread the store has not
 *  seen, and 503 a hub that does not know its address yet. The link holds the
 *  code, so the result leaves the cache with the sheet. */
export function useInvite(workspace: string, thread: string) {
  const client = useQueryClient()
  return useMutation<GuestInvited, ApiError, GuestInvite['hours']>({
    mutationFn: (hours) =>
      fetchJson<GuestInvited>(
        on(workspace, thread, 'invite'),
        { method: 'POST', ...json({ hours } satisfies GuestInvite) },
        fields('id', 'url'),
      ),
    gcTime: 0,
    onSuccess: () => client.invalidateQueries({ queryKey: keys.guests(workspace, thread) }),
  })
}

/** *End*: `DELETE /api/guests/{id}`. A 404 is a link or a visit that ended by
 *  itself, which is what the owner asked for, so it is no error. */
export function useEndGuest(workspace: string, thread: string) {
  const client = useQueryClient()
  return useMutation<void, ApiError, string>({
    mutationFn: async (id) => {
      try {
        await fetchJson<void>(`/api/guests/${encodeURIComponent(id)}`, { method: 'DELETE' })
      } catch (error) {
        if (!isApiError(error) || error.kind !== 'missing') throw error
      }
    },
    onSuccess: () => client.invalidateQueries({ queryKey: keys.guests(workspace, thread) }),
  })
}

/** *Pass the controls* and *Take back*: `PUT …/driver` with a visit's id, or
 *  `null` for the owner (ADR-0048 decision 6). A 404 is a visit that ended,
 *  so the list is read again whether it worked or not. */
export function useDriver(workspace: string, thread: string) {
  const client = useQueryClient()
  return useMutation<void, ApiError, string | null>({
    mutationFn: (guest) =>
      fetchJson<void>(on(workspace, thread, 'driver'), { method: 'PUT', ...json({ guest } satisfies GuestDrive) }),
    onSettled: () => client.invalidateQueries({ queryKey: keys.guests(workspace, thread) }),
  })
}

/** What one entry says under its name, in the boards' duration face. */
export function told(guest: Guest) {
  if (!guest.opened) return `Opens for ${elapsed(guest.left)} more`
  return `Joined ${elapsed(guest.since)} ago · ends in ${elapsed(guest.left)}`
}
