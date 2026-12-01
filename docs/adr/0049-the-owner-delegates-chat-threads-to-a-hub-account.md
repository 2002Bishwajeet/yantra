# ADR-0049 — The owner delegates Chat threads to a hub account

- **Date:** 2026-12-01
- **Status:** Proposed 2026-12-01 ([Y-848](../../tracker.md), #927). The owner chose a delegation
  grant on 2026-12-01. The owner has not accepted this text.
- **Amends:** [ADR-0042](0042-the-proxy-hop-is-proved-by-the-kernel.md) decision 3 (another account
  on the socket may do more than join). [ADR-0044](0044-a-write-needs-the-owners-passkey.md)
  decisions 7 and 9 (the passkey file gains a row, and the owner lists and revokes it) and its first
  *Not decided here* item (one route asks for a fresh passkey tap).
  [ADR-0045](0045-the-hub-keeps-a-thread-store.md) (a thread row names the account that opened it).
  Each gets a dated note when the owner accepts this ADR.
- **Unchanged:** ADR-0042 decisions 4 and 5, so a request from the hub's own address is still
  refused. ADR-0044's gate for every other caller.
  [ADR-0040](0040-an-agent-caller-is-scoped-and-the-owner-approves-each-task.md), whole. The three
  credentials in `/etc/yantra/daemon.env`.

## Context

On 2026-12-01 a Claude Code session ran on `yantra-box` in the hub's login account, `biswa`. It
tried to give a coding task to `cachyos-g14` through Yantra. Each way failed (#927):

- `yantra mcp --daemon http://100.95.169.83:7717`, then `start_task`, got 403. ADR-0042 decision 5
  refuses the hub's own address, because any account on the hub could have sent the request.
- A request on `/run/yantra/yantrad.sock` got 403. ADR-0042 decision 3 lets an account that is not
  the owner join itself and nothing else.
- `yantra chat new` made the thread, the branch and the worktree. No CLI verb sends a prompt to a
  thread. A turn starts only as a `turn` frame on the dashboard's WebSocket, which needs a passkey
  session.

The agent then ran `claude` in a tmux session on the G14 by hand. The dashboard did not show that
run. The owner could not watch it, steer it or stop it from the phone.

Each refusal is right. The owner does not want them removed. The owner wants a way to lend one
account a small part of the owner's rights, without the passkey.

### What exists already

- **The kernel names the account on the socket.** `SO_PEERCRED` gives the peer's uid (ADR-0042).
  `write.rs` already resolves it to `Hop::Other(<account>)`. No stored value is needed to know who
  called.
- **ADR-0040 has a grant for an agent.** It is for an agent that the owner does not trust, such as
  Bilbo. The owner approves each brief, the task runs in an account with no GitHub credential, and
  the agent cannot steer. It is accepted and not built (Y-693). It does not fit this case: the
  owner wants no tap for each task, and wants steer.
- **`passkeys.toml` holds passkeys and sessions** (ADR-0044 decision 7). It holds public keys and
  hashes, and no value that grants access.
- **A Chat turn has a permission mode.** The browser sends it with each `turn` frame. The owner
  answers each permission request on the dashboard.

### What a delegated turn can do

ADR-0040's audit found that a check in the daemon limits the caller and not the work. That holds
here. A Chat turn on the G14 runs as the account that the G14 joined with. It has that account's
files, its git and `gh` logins and its network. The delegation decides who may start a turn and
where. The permission mode, and the owner's answers, decide what the turn does.

## Decision

1. **A delegation lends one hub account three actions on Chat threads.** The actions are *start*,
   *steer* and *stop*. The delegation names the workspaces they apply to. An account holds at most
   one delegation. The account is a *delegate* while the delegation lives.

2. **The delegate is known by its uid on the hub's socket. It presents nothing.** A request on
   `/run/yantra/yantrad.sock` from another account passes as a delegate when a live delegation
   names the peer's uid, and that uid still resolves to the account name in the row. So the
   delegate holds no token, the daemon stores no hash for it, and nothing can be copied out of the
   account. §B4's three credentials stay three.
   - The delegate uses the shared socket, not a socket of its own. ADR-0040 gives an agent its own
     socket because the agent's container must not mount the owner's door. A login account reaches
     the shared socket today.
   - **It works on the hub only.** A TCP connection has no uid. A request on `:7717` or through
     `serve` from the hub's own address is refused as before, and the refusal names the socket.
   - The daemon refuses a delegation for root, for its own account, for the proxy account, for a
     member of the `yantra` group, and for an account that an ADR-0040 grant names.

3. **The owner makes a delegation in the dashboard, with a fresh passkey tap.** Settings gets a
   *Delegations* section. The owner types the account, picks the workspaces, the lifetime and the
   permission mode, and taps *Approve*. The tap runs a passkey ceremony with user verification. The
   ceremony state holds the delegation's fields, so the tap approves exactly what the screen showed.
   A live session cookie alone does not make a delegation. No CLI verb makes one, on the socket or
   elsewhere. The reason: a delegation is a standing right, so a stolen cookie must not be able to
   make one. A change to any field is a new delegation and a new tap.

4. **A delegation is a row in `passkeys.toml`.** The daemon writes no new file. A row holds the
   account name, its uid, the passkey that approved it, when it was made, when it ends, the
   permission mode, and each workspace with the machine and the repository it had at approval. It
   holds no secret value.

   ```toml
   [[delegation]]
   account = "biswa"
   uid = 1000
   passkey = "iphone"
   made = 1796083200
   ends = 1796688000
   mode = "acceptEdits"

   [[delegation.workspace]]
   name = "mcp-gateway"
   machine = "cachyos-g14"
   repo = "2002Bishwajeet/mcp-gateway"
   ```

5. **A delegation lives 1, 7 or 30 days, and 7 by default.** The owner picks at approval. Use does
   not extend it. 30 days is the life of the owner's own session, and a lent right does not outlive
   that. A daemon restart does not end it.

6. **The scope is a list of workspaces, by name.** There is no wildcard and no *all workspaces*. A
   workspace whose machine or repository no longer matches the row is refused until the owner
   approves again. A home thread has no workspace, so no delegation covers it.

7. **The three actions, and what the delegate sends.**
   - **Start.** The delegate opens a thread in a named workspace, from an issue or from a bare
     prompt, and sends the first prompt. It can also send a prompt to an idle thread that it
     opened. The thread row records the account.
   - **Steer.** The delegate sends a prompt to its own thread while a turn runs. The daemon queues
     it as the dashboard's composer does.
   - **Stop.** The delegate stops the turn of its own thread.

   The delegate sends a workspace or a thread, and a prompt of at most 16 KiB. The daemon supplies
   the machine, the repository, the harness, the model and the permission mode. A field that names
   one of them is refused. The delegate acts only on threads that its account opened. A thread that
   the owner opened is out of its reach, because a prompt there would run with what the owner
   allowed for that thread.

8. **The owner chooses the permission mode at approval, and the delegate never answers a request.**
   The default is `acceptEdits`: the turn edits files in its worktree, and Bash asks. A permission
   request goes to the owner as it does today, on the dashboard and by the notifier (ADR-0047). The
   delegate cannot answer one, cannot change the mode and cannot revert a checkpoint. The owner can
   pick full access for a delegation. The screen then says that the delegate gets a shell on each
   named machine.

9. **The delegate reads only its own threads.** It reads the state, the branch, the pull request's
   URL and the last message of each thread it opened. It can wait for a turn to end. It can read
   its own delegation: the workspaces, the mode and the end date. It reads no other thread and
   nothing about the fleet.

10. **A delegation has a budget.** At most 3 of its turns run at one time. It starts at most 30
    turns in any 24 hours. A request past a count gets 429 with the name of the limit, and a prompt
    past the size gets 413. The counts are in memory.

11. **`yantra chat` and `yantra mcp` use the socket on the hub.**
    - `yantra chat new <workspace> --issue <owner/repo#n> --prompt …` opens a thread and starts it.
    - `yantra chat send <thread> --prompt …` starts a turn on an idle thread, or steers a turn that
      runs.
    - `yantra chat stop <thread>` stops the turn.
    - `yantra mcp` with no `--daemon` posts on the socket. For a delegate, `start_task` takes a
      workspace and a prompt, and it opens a Chat thread. `steer_task`, `cancel_task`,
      `task_status`, `wait_task` and `list_tasks` act on that thread. A delegate gets no delegated
      task of [ADR-0033](0033-other-harnesses-speak-acp-and-claude-delegates.md), because that
      task answers its own permission requests.

    Each verb is a new route that enters the same code as the dashboard's frame. The turn is then
    an ordinary Chat turn, so it shows live in the Chat tab. The thread carries a label that the
    daemon writes from the uid: *started by biswa on yantra-box*.

12. **The daemon logs each use, and the dashboard shows it.** One journal line holds the account,
    the action, the workspace, the thread id, and the length and SHA-256 of the prompt. It never
    holds the prompt's text (Q5). The prompt itself is in the thread, where the owner reads it. The
    *Delegations* section lists each delegation, its last 50 uses and its last 10 refused calls,
    from memory. The daemon sends one push when a delegation is made, is revoked, or ends. It sends
    none for each use.

13. **The owner revokes at once.** *Revoke* in the *Delegations* section is an owner route with a
    session cookie and no fresh tap, because it takes a right away. `yantra delegation list` and
    `yantra delegation revoke <account>` do the same on the hub for the socket's owner class.
    Removing a passkey revokes each delegation that it approved. A revoke refuses the delegate's
    next request, ends its open waits and stops the turns that it started. The threads and the
    worktrees stay. A delegation that ends by date refuses new requests, and a turn that runs then
    is left to finish.

14. **Everything else stays refused.** A delegate gets 403 on every route that is not in decisions
    7, 9 and 11. That includes the fleet reads, the repository list, rooms, terminals, a workspace's
    `up` and `down`, the thread's commit, push, pull request and merge routes, the GitHub grant, the
    relay, the passkey and session routes, and the delegation routes. An account with no
    delegation, an ended one or a revoked one gets the refusal it gets today, and the text names
    the *Delegations* section. A read-only session and a guest lease cannot approve a delegation.

**The done test** is these cases, each a test in a podman container with two accounts and a virtual
authenticator (§B3):

- An account with a delegation starts a turn in a named workspace on the socket. The Chat stream
  shows the turn with the account's label.
- The same call with no delegation, with an ended one and with a revoked one gets 403.
- The same call for a workspace that the delegation does not name gets 403. So does a workspace
  whose repository changed after approval.
- One table lists every route. A test walks it as a delegate, and every route outside decisions 7,
  9 and 11 answers 403.
- A delegate's request that names a mode, a model, a harness or a machine is refused. A delegate
  cannot answer a permission request.
- A delegate cannot send a prompt to a thread that the owner opened.
- *Approve* with a live cookie and no fresh passkey assertion is refused. An assertion for other
  fields than the ones sent is refused.
- A delegation for root, the daemon's account, the proxy account or a `yantra` group member is
  refused.
- A revoke stops a running turn and ends an open wait. Removing the passkey does the same.
- A request from the hub's own address on TCP is refused with a delegation and without one.
- A fourth turn at one time and a thirty-first start in 24 hours each get 429.

One check is by hand, and it is #927's case: on `yantra-box`, the owner approves a delegation for
`biswa` from the phone, `yantra chat send` starts a Claude turn on `cachyos-g14`, and the phone
shows it live.

## Consequences

**Gained.** An agent in the hub's login account can hand work to another machine through Yantra.
The owner sees that work in the Chat tab, and can steer it and stop it from the phone. The owner
taps once for each delegation and not for each task.

**No new credential and no new file.** The uid is the proof. `passkeys.toml` gains rows that hold
no secret. On acceptance, CLAUDE.md §B1's sentence about that file gains the words *and delegation
rows*. §B4 does not change.

**Cost: the grant goes to an account, not to a program.** Every process of that account holds it:
each Claude Code session, each script, and each agent that follows a prompt injection. The daemon
cannot tell them apart. For the life of the delegation, such a process can start 30 turns a day in
the named workspaces.

**Cost: a delegated turn has the joined account's rights on the machine.** It can read that
account's files and use its git and `gh` logins. In `acceptEdits` a Bash command still waits for
the owner. With full access nothing waits. The daemon's own commit, push and merge routes stay
closed to the delegate, but a turn can run `git push` itself when the mode allows it. ADR-0040
closes this with an account that holds no credential. This ADR does not, because the owner wants
the delegate's work to reach a pull request.

**Cost: the last message is a way out.** A delegate reads the last message of its own turn. A turn
that follows an injection can put a secret there. ADR-0040 decision 10 returns no text for that
reason. A delegate needs the text to continue its work, so this ADR accepts the risk for an account
that the owner chose.

**Cost: one more class on the shared socket.** The route list is the only wall between a delegate
and an owner route. The route table and its test are what hold it.

**Cost: `yantra chat new` has two paths.** With no `--prompt` it stays a library call that uses the
account's own ssh, as today. With `--prompt` it goes through the daemon. A thread that the library
made has no account in its row, so a delegate cannot start it.

**Cost: a request for a delegation is typed by the owner.** The delegate cannot ask for one. The
owner types an account name on the phone, and the daemon checks that the account exists.

**Not verified.**

- That a `webauthn-rs` authentication ceremony can carry the delegation's fields in its
  server-side state. If it cannot, the daemon keeps the fields beside the ceremony under the same
  5-minute limit.
- Which Claude tools `acceptEdits` allows with no request outside the worktree. The build row reads
  this before it writes the mode's text on the screen.

## Not decided here

- **A per-request approval for an action outside the delegation.** The request would reach the
  owner by Web Push with *Allow* and *Deny*, which is the mechanism that
  [ADR-0048](0048-a-guest-joins-a-live-session-by-link.md) decision 7 and Y-844 build for a guest's
  turn. It waits for Y-844 to ship and for a use.
- **A way for the delegate to ask.** A verb could send the owner a push with the account and the
  workspaces it wants. It opens a route to every local account, so it needs its own limits.
- **A delegate on another machine.** A TCP connection has no uid. It needs the device login that
  ADR-0044's Alternatives name, or the answer to Y-824.
- **Steering a thread that the owner opened.**
- **Commit, push and pull request routes for a delegate.** They use the daemon's GitHub grant.
- **A choice of actions for each delegation.** The three go together in this ADR.

## Alternatives

**A bearer token in the account's home.** The daemon would keep its hash, as it does for a session.
It works from another machine. It adds a value that any process of the account can copy and use
from elsewhere on the hub, and the uid already proves the same thing with nothing to copy.

**Add the account to the `yantra` group.** ADR-0042 decision 3 then makes it the owner of the
machine, with every route. That is the whole of the owner's rights and not a part of them.

**An ADR-0040 grant for the account.** It needs one tap for each brief, it has no steer, and its
task runs in an account with no GitHub credential. It is the right tool for an agent that the owner
does not trust. The owner chose a standing right for an account that the owner does trust.

**A per-request approval only.** Each start would be a push and a passkey tap. The owner chose
against a tap for each task. It stays as the follow-up above.

**A separate file for each delegation**, as ADR-0040 has for a grant. It adds a file to §B1's list.
A delegation ends with the passkey that approved it, so it belongs beside that passkey.

## Sources

Read on 2026-12-01.

- Issue #927 and the row Y-848 in [`tracker.md`](../../tracker.md).
- Yantra code on `main` at `b75e07a0`: `crates/yantrad/src/write.rs` (`Hop`, `hop`, `presented`,
  `gate`, `agent_may`, `Refused`), `crates/yantrad/src/passkey.rs` (`Session`, `Saved`),
  `crates/yantrad/src/chat.rs` (`Frame`), `crates/yantrad/src/tasks.rs` (the task routes),
  `crates/yantrad/src/store.rs` (the `threads` table), `crates/yantra/src/main.rs` (`ChatAction`)
  and `crates/yantra/src/mcp.rs` (the tool list).
