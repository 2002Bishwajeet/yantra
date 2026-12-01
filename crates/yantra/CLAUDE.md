# yantra (CLI) — working notes

Scoped to this crate. The root [`CLAUDE.md`](../../CLAUDE.md) still binds.

## What belongs here, and what does not

This crate is where Yantra is allowed to **print** and to **choose an exit code**. That is the whole
reason it is separate from [`yantra-core`](../yantra-core/CLAUDE.md), which may do neither
([ADR-0005](../../docs/adr/0005-core-logic-in-a-library-crate.md)).

So: layout, wording, tables, exit codes and clap wiring live here. Anything that decides *what is
true* — how to reach a machine, what a verdict means, whether a session exists — lives in the
library, even when it would be three lines shorter inline. The test is whether the web UI would need
the same logic: if yes, it is not CLI code.

**This crate is no longer cheap, and `yantra notify` is why**: reaching
[`yantra_core::notify`](../yantra-core/CLAUDE.md) reaches `ureq` and its bundled root store, and the
aarch64-musl binary went 1,256,496 → 2,451,504 bytes for it (Y-147). `yantra mcp` (Y-435) is the second
verb that sends, and `yantra why` (Y-452) the third. Both call `yantrad` in plain HTTP over the `ureq` this binary already carried, so their
cost should be small; nobody has measured it yet. `yantra dash` (Y-592) adds `ratatui` and its
`crossterm`, which are not free, and nobody has measured that either. Weigh the next verb that sends on
`just appliance-size` the same way.

## Exit codes are a contract

Someone will put these in a shell script, so they are behaviour, not cosmetics.

| Case | Code | Why |
| --- | --- | --- |
| bare `yantra` | **0** | it prints help; this predates clap and is preserved deliberately, because clap's default is 2 |
| unknown command / bad args | 2 | clap's own |
| `status`, and nothing is running | 1 | so `yantra status x && …` reads the way it looks |
| `ls sessions` with a machine unreachable | 1 | the table still prints — a caller must be able to tell the answer is **partial** |
| `repair`, when the bytes still will not load | 1 | so `yantra repair x < fixed.toml && yantra up x` reads the way it looks. Exit 0 means the file loads now, which is the only thing this verb promises (ADR-0020) |
| `ls workspaces` with a file that did not load | 1 | the same rule, one class down: the workspaces that loaded still print, and the file that did not is named under the table with its reason (Y-141) |
| `down` on something not running | **0** | absence is the state asked for (I-30, root §B4) |
| `probe`, when the directory is not there | 1 | so `probe && new` reads the way it looks — `status`'s rule. A machine that could not be asked is 1 too, and the difference is on stderr: the shell gets one bit, the operator gets the reason (R-23) |
| `ls dirs` on an empty directory | **0** | the machine answered, and *nothing here* is what it said. A path that is not there exits 1, `probe`'s rule — the two are different answers and only one is a reason to stop |
| `kill` on a session that is not there | **0** | absence again, and it prints which of the two happened rather than one sentence true either way |
| `rm` on a workspace already gone | **0** | the same rule. `DELETE /api/workspaces/{name}` answers `200 {"removed": false}` for it rather than a `404`, so two tabs deleting one workspace do not show a failure for something that worked |
| `rm` while the session is open, or while the machine cannot be asked | 1 | deleting the file strands the session where nothing looks for it, and a check that cannot know must refuse (R-23). `--force` is how a caller means it anyway |
| `doctor`, unless every check is `present` | 1 | *ready* is the only 0, so an installer can loop on it — and an `unknown` is not a yes (R-23). An empty fleet is 1 too: nothing was asked, so nothing is known |
| `install`, unless every basic — and the microphone, with `--mic` — is there afterwards | 1 | `doctor`'s rule. A step left for a person, an installer that failed and a machine that could not be asked are each 1, and the output names the command to run there (ADR-0028) |
| `update --check` when GitHub could not be asked | 1 | a failed read is not *current* (ADR-0027 §4). A newer release is **0**: the read worked, and the verdict is on stdout |
| `update`, once `yantra-update.service` finished | **0** | the release is installed and what ran has restarted (ADR-0027 §3) |
| `update` when the unit failed | 1 | nothing was installed and nothing restarted. It prints the unit's last stderr lines from `/run/yantra-update` (Y-612), then names `journalctl -u yantra-update` |
| `update` with no privilege | 1 | the unit runs as root. It prints `sudo systemctl start yantra-update.service` |
| `update` on a box with no `/usr/local/bin/yantra-update` | 1 | `just appliance-install` leaves none, and the error names `install.sh` |
| `tokens` on a session that has spent nothing | **0** | it reports a measurement rather than a state, and zero is one — the transcript was read |
| `edit --machine` when that machine cannot be reached | 1 | it cannot be *known* that no session is being stranded, and a check that cannot know must refuse rather than allow (R-23) |
| `new` or `edit` with a `~/…` repo, when that machine cannot be asked | 1 | only that machine knows its home, and `status` and `logs` match the absolute path. The reason is on stderr. An absolute repo asks no machine |
| `github status`, unless GitHub accepts the grant | 1 | `doctor`'s rule on the `github` check about this host, so an installer can loop on it. No grant in this shell is 1 and names `YANTRA_GITHUB_TOKEN` |
| `github logout` when no grant line is there | **0** | absence is the state asked for — `down`'s rule |
| `github client-id --clear` when no client id line is there | **0** | absence is the state asked for — `down`'s rule |
| `ssh-identity --machine m --user u` when ssh logs in to `m` as someone else | 1 | a block already in the config, or an owner's `Host *` above the new one, wins, so the verb did not do what it says. It names the account that wins, and it rewrites nothing (ADR-0009, ADR-0029) |
| `join-script` on an account with no key | **0** | the read worked, which is `update --check`'s rule. The script prints with no key and stops when it runs, and stderr names `yantra ssh-identity`. It writes nothing (Y-852) |
| `ls repos` with nothing matching `--search` | **0** | a reading: the count under the table says `0 of N`, which is a filter that kept nothing and not an empty account |
| `room rm` on a room already gone | **0** | absence is the state asked for — `rm`'s rule. `DELETE /api/rooms/{room}` answers `{"removed": false}` for it |
| `room new`, `ls`, `show`, `edit` or `rm` when yantrad refuses or cannot be reached | 1 | the daemon's words go to stderr. A bad room name is 1 before the daemon is asked, as `room resume` has it |
| `mcp`, when stdin ends | **0** | an MCP client closes the server by closing its stdin. A daemon that refuses or cannot be reached is a tool result with `isError`, not an exit, because the client is still talking. Only a stdout that cannot be written is 1 |
| `chat new --prompt`, `chat send` or `chat stop`, when yantrad refuses or cannot be reached | 1 | the daemon's words go to stderr: no delegation, a workspace or a thread outside it, or a limit that is reached. With no socket, the error says to run it on the hub ([ADR-0049](../../docs/adr/0049-the-owner-delegates-chat-threads-to-a-hub-account.md)) |
| `chat stop` on a thread with no turn | **0** | absence is the state asked for. It prints the thread's state |
| `delegation revoke` on an account that holds no delegation | 1 | the daemon answers 404, as it does to `session revoke` for an id it does not have |
| `why`, when no machine has a fresh beat | 1 | R5 fails fast: nothing can be placed. The rejections still print. A daemon that cannot be reached or answers badly, and a missing workspace, are 1 too |
| `history stage`, unless every transcript has a current redacted copy | 1 | `doctor`'s rule, so a timer's failure shows. A file it could not stage is named on stderr, and no `gitleaks` on PATH stages nothing ([ADR-0032](../../docs/adr/0032-the-appliance-keeps-the-conversation-history-encrypted.md)) |
| `history extract`, unless the rows are written and every transcript was read | 1 | `history stage`'s rule, so a partial answer shows. No `gitleaks` on PATH, a failed scan, a folder it cannot read and an output it cannot write each write nothing. A row gitleaks still finds a secret in, or every row of a transcript with a finding in no row, is dropped and named on stderr as a bug against Y-430 |
| `jobs`, when any job's last run failed or `systemctl --user` cannot be read | 1 | `doctor`'s rule, so a timer's failure shows. The table or the JSON still prints first. No timers is **0**: an empty list is an answer |
| `mic`, after Ctrl-C | **0** | Ctrl-C is how the verb ends ([ADR-0031](../../docs/adr/0031-the-microphone-reaches-a-machine-as-a-virtual-source.md) §7). It closes the writer's stdin and waits for `pw-cat` to drain first |
| `mic` with no `pw-record` here, a machine it cannot reach, a writer that exits, a recorder that ends on its own, or a second Ctrl-C during the close | 1 | each stops the stream before it was asked to stop. A writer that exits names `yantra install <machine> --mic`, unless `ssh` itself failed with 255 |
| `dash`, on `q` or Esc | **0** | the owner asked to leave. A daemon it cannot reach is drawn on the screen and polled again, not an exit |
| `dash` when stdin or stdout is not a terminal | 1 | checked before it draws, because there is no screen to draw on |
| `attach`, once it has something to attach to | **none** | see below |

Changing one of these is a breaking change even though nothing declares it.

**`attach` is the one verb outside this table**, because it does not return: it `exec`s `ssh`, so the
process becomes `ssh` and the exit code is `ssh`'s and then tmux's. Everything it can decide it
decides *before* handing over — the workspace exists, a session exists, `TERM` resolves, stdin is a
terminal — and each of those is a normal exit 1. `exec` rather than spawn-and-wait is deliberate:
a supervising parent would have to forward `SIGWINCH`, relay signals and reap a child to add nothing.
**`dash` spawns `ssh` and waits for it instead**, because the dashboard must come back after the detach; the child shares the tty, so `SIGWINCH` reaches it with no forwarding.

## The verbs on the hub's socket

`passkey`, `session` and `delegation` speak HTTP on `/run/yantra/yantrad.sock`, where the kernel
names the account ([`passkey.rs`](src/passkey.rs)). Three more verbs use it since
[ADR-0049](../../docs/adr/0049-the-owner-delegates-chat-threads-to-a-hub-account.md) decision 11:

- **`chat new <workspace> --prompt …`, `chat send <thread> --prompt …` and `chat stop <thread>`** are
  for an account that holds a delegation. `--issue` is optional with `--prompt`. With no `--prompt`,
  `chat new` is still the library call that uses the account's own ssh.
- **`mcp` with no `--daemon`** uses the socket. It asks `GET /api/delegated` once. For a delegate,
  `start_task` takes `workspace` and `prompt`, and the other five task tools act on that Chat thread.
  A delegate has no room tool and no `remove_task`.
- **`delegation list` and `delegation revoke <account>`** are the owner's. No verb makes a
  delegation: the owner approves one in the dashboard with a passkey tap (decision 3).

A prompt is never printed back, and no verb reads it from a file or from stdin yet.

## Saying things

- **Name the fix, not just the fault.** `downgrade_notice` ends with the exact command that ends the
  problem; `KEYCHAIN_NOTE` explains why a Mac that works in a terminal can still say *not logged
  in* (I-44). It stopped suggesting `ssh <machine> claude auth status` in Y-151: since
  [ADR-0018](../../docs/adr/0018-the-tmux-server-carries-the-macos-login-session.md) §5 that is
  the one process whose answer is known to be wrong, and sending someone to reproduce a false
  negative is worse than saying nothing. An error a user cannot act on is half an error.
- **Print the reason with the verdict.** `describe(Verdict::Unclear { because })` carries its own
  explanation, because "unclear" alone tells no one anything.
- **`notify` names the variable and never the value** (Y-147). It is the one command run from a box
  with no screen, so each refusal says which piece of configuration would change it —
  `YANTRA_NTFY_URL` when nothing is configured, `YANTRA_NTFY_TOKEN` when a topic answered 401 or 403
  and none was set. Neither the token nor the URL is ever printed, here or by the library's errors:
  on the public relay the topic *is* the password.
- **`relay` writes a secret to disk, which is one file's worth of exception** (Y-199,
  [ADR-0021](../../docs/adr/0021-the-relay-is-written-to-an-environment-file.md)). It writes
  `/etc/yantra/daemon.env` and then sends a test message to what it wrote, so both are reported and a
  send that failed does not un-write the file. It prints the path, never the topic and never the
  token, and it says the daemon takes the change at its next start — a file the unit reads is read
  when systemd starts the unit.
- **`github login` writes the second secret and prints neither** (Y-342,
  [ADR-0023](../../docs/adr/0023-the-github-grant-lives-beside-the-relay.md)). It prints the code
  and the URL, then the login and the path, and never the token — `Token`'s `Debug` is `<token>` so
  a `{:?}` cannot leak it either. `ls attention`, `ls repos` and `github status` read the grant from
  `YANTRA_GITHUB_TOKEN` and nowhere else, because a terminal cannot read the daemon's `0600` file
  back, and each refusal names that variable and the verb that writes the file. `chat new --issue`
  alone asks `gh auth token` when the variable is unset, and says so on stderr. When neither gives a
  token, it names both fixes: set the variable, or run `gh auth login` (Y-850).
- **`github client-id` writes a third line to that file, and it is safe to print** (Y-393): a
  client id is not a secret (ADR-0023), unlike the two `relay` and `github login` write. It says
  the change takes effect at yantrad's next restart, the same note `relay` prints, because
  `client_id()` rereads the environment rather than a value this process holds.
- `report_error` walks the `source()` chain — the useful detail is usually a level or two down, so
  never flatten an error to its top line.
- Multi-line string constants: Rust's `\` line-continuation eats leading whitespace, so an indented
  first line needs `\x20`. Print it and look at it; this was shipped wrong once.

## clap

- Value enums are spelled out, not bools — `--agent claude` rather than `--agent`, so a second agent
  is a new variant rather than a new flag.
- `Cli::command().debug_assert()` is a test. It catches conflicting flags and duplicate names, which
  is the class of mistake the old hand-rolled parser could not make.
- Anything a user types is part of the contract: add a parse test for it. `debug_assert` does not
  check spellings.

## Tests

Rendering functions take data and return a `String` for exactly this reason — they are testable
without a machine, a terminal, or a subprocess. Keep them that way: no `println!` inside a
`render_*`, only in the `async fn` that calls it.
