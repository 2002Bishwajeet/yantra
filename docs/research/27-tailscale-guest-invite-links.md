# 27 — Tailscale guest invite links

Date: 2026-11-30. Question: can `yantrad` make a share invite for the appliance on a button press,
so a friend joins through Tailscale, reaches only the guest page, and loses access when they leave?
[ADR-0038](../adr/0038-rooms-and-guest-devices.md) and [ADR-0039](../adr/0039-a-room-is-a-shared-project.md)
already say the owner shares the appliance by hand in the admin console. This note covers only what they do not.

## Summary

- **The API can create, read and delete a device invite.** Paths are known. The JSON bodies are not
  in any page I could fetch. See §1.
- **A narrow credential exists.** An OAuth client with scope `device_invites` is the right size. The
  scope table lists `DELETE` and the two `GET` calls. It does not list the `POST` that creates an
  invite. That gap is unresolved. See §2.
- **Nothing in the docs says an invite expires sooner than 30 days, or that a share expires.** The
  daemon has to end access itself. See §1 and §5.
- **`whois` on the appliance should name the friend's node and user.** I read the source and found a
  sharee flag. I did not run it against a live share. See §3.
- **A new fact: the friend must be an Owner, Admin or IT admin of some tailnet.** A fresh free
  account is its own tailnet's Owner, so a new account works. A friend who is only a member of a
  company tailnet cannot accept. See §6.

## 1. The device-invites API

Source: API Evangelist's listing of the Tailscale Invites API, cross-checked with the community
copy of `api.md`. The official reference at `tailscale.com/api` is a script-driven page. I could not
read it, and `api.md` in the Tailscale repository now only says the docs moved.

| Method | Path | Operation | Success |
|---|---|---|---|
| GET | `/api/v2/device/{deviceId}/device-invites` | list invites for a device | 200 |
| POST | `/api/v2/device/{deviceId}/device-invites` | create | 201 |
| GET | `/api/v2/device-invites/{deviceInviteId}` | get | 200 |
| DELETE | `/api/v2/device-invites/{deviceInviteId}` | delete | 204 |
| POST | `/api/v2/device-invites/{deviceInviteId}/resend` | resend (only if created with an email) | 200 |
| POST | `/api/v2/device-invites/-/accept` | accept (the recipient calls it) | 200 |

**Fields I could confirm by name** (from secondary summaries, not from the schema): `multiUse`
(boolean, many people may accept one link), `allowExitNode` (boolean), `email` (empty means Tailscale
sent nothing, and the owner passes `inviteUrl` on), and `inviteUrl` in the response. A get also
returns who accepted and when. **I did not find the exact request or response JSON, the expiry
field name, or whether `email` is optional on create.** The first implementation task must read the
real OpenAPI file, or make one call with a throwaway key and print the answer.

**Expiry.** The help page says unused invite links expire after 30 days, for single-use and reusable
links alike. A reusable link is accepted up to 1,000 times. No page offers a shorter expiry or an
expiry on the share after acceptance.

**Revoke an invite.** `DELETE /api/v2/device-invites/{id}` exists. **Not verified:** whether it
also removes a share that the friend already accepted. The admin console menu says "Revoke invite"
and the help page says that after it "the recipient user can no longer access the shared machine".
That suggests the invite object stays as the share record and delete ends access. It is an
inference. Test it with a real second account before the design depends on it.

## 2. Credential

- **A fully-permitted API access token** expires after 1 to 90 days, chosen at creation. It carries
  every permission. Reject it for a daemon.
- **An OAuth client** (a "trust credential") uses the client-credentials flow. Its access tokens
  expire after one hour. The client ID and secret do not expire until the owner revokes them.
  The daemon asks for a new token when it needs one.
- **Scopes.** The current table has `device_invites:read` (the two `GET` calls) and `device_invites`
  (read plus `DELETE /api/v2/device-invites/{deviceInviteId}`). The scope can be narrowed to invites only.
  `devices:core` is not needed and forces the owner to pick tags.
- **Gap.** The same table lists no scope for `POST .../device-invites`. Either the docs omit it
  from the scope list, or creation needs a wider scope such as `all`. Test with a client holding
  only `device_invites`. If it fails with 403, the narrowest working scope may be `all`, and that
  changes the cost below.
- **The token request** may carry `scope` and `tags` parameters, so the daemon can ask for the one
  scope it needs.

**Cost to the project.** [ADR-0038](../adr/0038-rooms-and-guest-devices.md) decision 11 and
[ADR-0023](../adr/0023-the-github-grant-lives-beside-the-relay.md) keep a Tailscale API key out of
`daemon.env`. An OAuth client secret is a fourth credential in that file. CLAUDE.md §B4 says a
fourth credential is a reason to reread ADR-0023, so it needs an ADR.

## 3. `whois` for a sharee

- Tailscale's own source marks the node. `Hostinfo.ShareeNode` is documented as "this node exists
  in netmap because it's owned by a shared-to user". `tailcfg.Node.Sharer` is the user who shared a
  node, and it is set on the *recipient's* side of a share.
- The friend's node is a peer in the appliance's netmap, so `whois` on the friend's address should
  return that node, its `StableID`, and a `UserProfile` with the friend's login name and a numeric
  user ID from the other tailnet.
- Serve fills `Tailscale-User-Login` and `Tailscale-User-Name` from that same `WhoIs` call. It skips
  them only when the node is tagged or the request came through Funnel (source: `ipn/ipnlocal/serve.go`).
  The Serve page says the headers are not populated for tagged devices. Sharing strips tags, so a
  friend's node arrives untagged.
- **Not verified:** the live answer. The docs say nothing on user ID collisions across tailnets.
  Treat the pair (`StableID`, user ID) as the key, as ADR-0038 decision 8 already does.

## 4. Access rule for the guest port

The sharing page gives this shape. The `dst` is `*` because a sharee already sees only the shared machine.

```json
"grants": [
  { "src": ["autogroup:shared"], "dst": ["*"], "ip": ["443"] }
]
```

The page warns that a rule with `"src": ["*"]` also covers invited users. Check that no existing
rule gives them more. Tailscale does not accept a rule that says "port 443 on the appliance only";
the invite itself limits the device, and the rule limits the port.

A friend must not share the appliance onward or reach the owner's other machines. The docs say a
sharee reaches only the machine shared with them. The page does not say how to keep the friend off
the appliance's other ports, so the daemon's own check stays (ADR-0038 decision 6).

## 5. Alternatives

- **Funnel.** The friend needs no Tailscale. It listens on ports 443, 8443 and 10000 and needs the
  `funnel` node attribute. The Serve page says: "Funnel traffic, which is publicly available, does
  not include identity headers." The source agrees: for Funnel it sets `Tailscale-Funnel-Request: ?1`
  and returns. **Confirmed: Funnel gives no identity.** The daemon would need its own secret link,
  which breaks the "no secret for a guest" gain in ADR-0038. The same port cannot be Serve and Funnel
  at once, so the guest page needs its own port or path split.
- **Share expiry.** None found. The only time limit is the 30 days on an unused invite. Ending
  access "when the friend leaves" is the daemon's job: delete the invite, or remove the grant.
- **Single-use invite.** `multiUse: false` stops a leaked link reaching a second person. It does
  not end access after use.

## 6. The friend's side

1. The friend needs a Tailscale account that is Owner, Admin or IT admin of a tailnet. A new
   account is that. A member of an employer's tailnet cannot accept with that login.
2. The friend opens the invite link and accepts. The help page says an email-bound invite can be
   accepted from any Tailscale account.
3. The friend installs the Tailscale client and signs in. The sharing page names macOS and Linux
   clients. It does **not** mention phones. I found no page that says the iOS or Android app lists a shared machine, or
   that a phone browser reaches it. I expect it works, because sharing is a control-plane feature.
   Verify with a real phone before promising it.
4. The friend opens `https://<appliance>.<tailnet>.ts.net/` in a browser. The shared machine is
   reachable only by its full MagicDNS name, and it must resolve in the friend's tailnet.
5. The shared machine is quarantined: it cannot open a connection to the friend.

## What contradicts or extends ADR-0038 and ADR-0039

- **Decision 11 premise.** It says the share is removed in the console because the API needs a key
  ADR-0023 keeps out. A scoped OAuth client changes that premise. It needs a new ADR and a fourth
  credential in `daemon.env`.
- **Decision 7** says the owner shares from the console. Creating the invite from a button is
  possible, subject to the §2 gap.
- **"Access ends when the friend leaves"** has no Tailscale feature behind it. The daemon must
  call delete, and §1 says whether delete ends an accepted share is unproven.
- **Friend prerequisite.** The ADRs do not say the friend must be an admin of a tailnet.
- Nothing found contradicts decision 8, the (`StableID`, user) grant key.

## Not verified

- Request and response JSON of create and get.
- Whether `device_invites` alone may create.
- Whether `DELETE` ends an accepted share.
- The live `whois` answer for a sharee.
- A phone with the Tailscale app.

## Sources

All accessed 2026-11-30.

- Tailscale, *Share your machines with other users* (Markdown form): https://tailscale.com/docs/features/sharing.md
- Tailscale, *Trust credentials* (scopes): https://tailscale.com/docs/reference/trust-credentials.md
- Tailscale, *OAuth clients* (one-hour tokens): https://tailscale.com/docs/features/oauth-clients.md
- Tailscale, *Tailscale API* (token expiry 1 to 90 days): https://tailscale.com/docs/reference/tailscale-api.md
- Tailscale, *Tailscale Funnel*: https://tailscale.com/docs/features/tailscale-funnel.md
- Tailscale, *Tailscale Serve* (identity headers): https://tailscale.com/docs/features/tailscale-serve.md
- Tailscale, *Invite any user to your tailnet*: https://tailscale.com/docs/features/sharing/how-to/invite-any-user.md
- API Evangelist, *Tailscale Invites API* (paths): https://apis.apievangelist.com/store/tailscale-invites-api/
- Community copy of `api.md` listing the device-invite paths: https://github.com/reviforks/tailscale-tailscale/blob/main/api.md
- Tailscale source, `ipn/ipnlocal/serve.go` (identity headers): https://github.com/tailscale/tailscale/blob/main/ipn/ipnlocal/serve.go
- Tailscale source, `tailcfg/tailcfg.go` (`Sharer`, `ShareeNode`): https://github.com/tailscale/tailscale/blob/main/tailcfg/tailcfg.go
- Interactive API reference, unreadable by the fetch tool: https://tailscale.com/api
