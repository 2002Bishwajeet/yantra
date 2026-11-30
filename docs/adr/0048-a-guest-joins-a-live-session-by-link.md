# ADR-0048 — A guest joins a live session by link

- **Date:** 2026-11-30
- **Status:** Accepted 2026-11-30 by the owner ([Y-838](../../tracker.md), PR #912).
- **Amends:** [ADR-0038](0038-rooms-and-guest-devices.md) decisions 6 and 8 (a lease replaces the
  knock and the grant file for a guest). [ADR-0039](0039-a-room-is-a-shared-project.md) decision 5
  (a guest page shows a session, not only a room). [ADR-0044](0044-a-write-needs-the-owners-passkey.md)
  (a guest cookie that is not a passkey session). Each gets a dated note when this is accepted.
- **Unchanged:** rooms, their budgets and the identity labels of ADR-0038. Code handoff as git
  bundles and the `gitleaks` gate of ADR-0039. The three credentials in `/etc/yantra/daemon.env`.
- **Evidence:** [R27](../research/27-tailscale-guest-invite-links.md).

## Context

The owner asked on 2026-11-30 for multiplayer sessions, after reading YC's Fall 2026 request #4:
*agent sessions with a shared URL, so five people can watch a long-running task, correct it, and
hand it between them.* Two cases drive it:

1. The owner is away from the desk, and a friend watches or steers the owner's session.
2. The owner and a friend work on one task together.

The owner's terms: the owner gives the friend a **guest link**. The friend joins **through
Tailscale**. Access lasts **only while the friend is present**. The work stays **isolated enough to
become a separate project later**.

ADR-0038 and ADR-0039 planned guests for rooms only. A guest knocked, and the owner wrote a grant
file that lasted until revoked. That design was never built: the R24 audit parked it. It also fails
the owner's terms: no link, a grant that outlives the visit, and no view of a live session.

R27 found three facts that shape this ADR:

- Tailscale's API can make a share invite for one device. It needs an OAuth client with a scope
  whose coverage of the create call is not confirmed. That is a fourth credential (§B4).
- No Tailscale invite or share expires sooner than 30 days. Tailscale cannot end access "when the
  friend leaves". Only the daemon can.
- The friend must own or administer a tailnet. A new free account does. A member of an employer's
  tailnet cannot accept.

## Decision

1. **Two steps for the friend: a Tailscale share once, a Yantra link each visit.** The owner shares
   the appliance with the friend once, from the Tailscale admin console. Yantra shows the exact
   step. The policy limits `autogroup:shared` to port 443. Each visit then needs a **guest link**
   that Yantra makes: `https://<appliance>/join/<code>`. Yantra calls no Tailscale API in v1, so no
   fourth credential exists.

2. **A link is single-use and short-lived.** The code is 128 random bits. It must be opened within
   30 minutes. The first open binds it to the caller's `whois` identity, the node's `StableID` and
   the user. Any later open of the same code is refused.

3. **A guest holds a lease, not a grant.** Opening the link makes a lease in the daemon's memory.
   The daemon persists nothing about a guest. A lease ends at the first of these:
   - the guest's page sends no heartbeat for 5 minutes;
   - the owner presses *End*;
   - the hard cap the owner chose at invite time, 1, 4 or 8 hours;
   - the daemon restarts.

   Every guest request checks for a live lease whose identity matches `whois`. A request without
   one gets 403, even though the Tailscale share stays in place.

4. **A lease covers one session or one room.** A session is a Chat thread. The guest sees that
   thread's live timeline and nothing else: no fleet, no other thread, no machine name, no
   settings. Up to 5 guests can hold a lease on one session at once.

5. **The lease cookie is a guest session.** Opening the link sets an `HttpOnly`, `Secure`,
   `SameSite=Strict` cookie that names the lease. It is not a passkey session. It passes only the
   guest routes. It dies with its lease.

6. **One person drives at a time.** The owner starts as the driver. Only the driver's messages
   start or queue a turn. The others watch, and they can post comments that the driver sees. The
   driver can pass the controls to a guest, and the owner can take them back at any time. Each
   message carries a label that the daemon writes from identity, as in ADR-0038 decision 5.

7. **A turn that a guest starts asks the owner before each tool.** It runs in `default` mode. Each
   permission request goes to the owner's devices by Web Push (ADR-0047) and waits for *Allow* or
   *Deny*. The owner can turn on *Trust this guest* for one lease. Then the turn runs in
   `acceptEdits` and Bash still asks. A guest never answers a permission request.

8. **Multiplayer is its own crate and its own web module.** A new crate, `yantra-multiplayer`,
   holds the link, the lease, presence, the driver and the room model now in `yantra-core`. It
   depends on no other Yantra crate. `yantrad` gives it identity and the Chat stream through one
   narrow trait, and serves its routes. The guest page lives in `web/src/multiplayer/` and loads
   as its own route chunk. This is the one abstraction §A2 allows here, because the owner asked for
   a later split.

## Consequences

- A friend needs a Tailscale account that owns its tailnet, and the owner shares the appliance once
  per friend by hand.
- The owner can leave the desk and let a friend watch a long task. A guest who closes the tab is out
  within 5 minutes. A restart ends every guest visit.
- The daemon writes no new file and holds no new credential. CLAUDE.md §B1 and §B4 do not change.
- Each tool call in a guest turn costs the owner a tap, unless the owner trusts the guest.
- Room code moves from `yantra-core` to `yantra-multiplayer`, so one PR touches the room code
  without a change in behaviour.
- ADR-0038's grant file, knock and scope list are not built. The rows that would build them close.

### Not decided here

- **Tailscale API invites.** A button that makes the share itself needs the OAuth client of R27 §2,
  a fourth credential and a reread of ADR-0023. It waits for a live test of the create scope.
- **A guest without Tailscale.** Funnel gives no identity (R27 §5). This ADR does not use it.
- **Code handoff to a guest.** ADR-0039 decision 3 stands. Its rows stay in the backlog until this
  milestone ships.
- **A guest on a TUI session.** The terminal gives full control of a shell. A guest sees Chat
  threads only.
