# Usage

A **workspace** is a file at `~/.config/yantra/workspaces/<name>.toml`. You can write it yourself, or
Yantra can write it:

```bash
yantra new site --machine bishwajeets-macbook-pro --repo /Users/me/code/site
```

`yantra new` refuses to overwrite an existing workspace. It does not check `machine` or `repo`.
The `repo` field is a path on the *far* side. `up` finds out that the path is not there, on that
machine, before it creates a session. `yantra new` does refuse an empty `--startup`. If you leave the
flag off, you get *a shell and nothing else*. A blank value would be a command that cannot run.

`yantra edit` changes a workspace afterwards. It takes the same flags and rewrites only the ones you
name. **It refuses to change `machine` while a session is open on the machine that the field names
now.** That session lives in tmux *on a machine*. `down`, `resume`, `status` and `logs` all find the
session by reading the field. If you moved the field, the session would stay behind where nothing
looks for it. Each of those verbs would then report the missing session as success. Stop the session
first. `yantra edit` also refuses a machine that it cannot reach. *Unreachable* and *empty* are not
the same answer.

The filename is the name, so the two can never disagree:

```toml
machine = "bishwajeets-macbook-pro"   # an ssh destination — ~/.ssh/config decides what it means
repo    = "/Users/me/code/yantra"     # the path on `machine`, not on this box
startup = "nvim"                      # optional; omit for just a shell
```

That is the whole schema. An unknown key is an error. Yantra does not ignore it silently
([ADR-0007](adr/0007-workspace-schema-v1.md)). A blank key is also an error: Yantra refuses
`machine = ""`, `repo = ""` or `startup = ""` when it *reads* the file. The error names the file, the
field and the workspace. Such a file costs only itself. `yantra ls workspaces` and the dashboard's
workspace table still show every workspace that loaded. They name the one that did not, with the
reason underneath. Fix the line or move the file aside.

**`yantra edit` cannot fix such a file.** It loads the file before it writes one. Use
`yantra repair site < fixed.toml` instead. The dashboard offers the same repair on a page at
`/w/site/repair`. Both refuse bytes that still do not load. Both also refuse a file that already
loads ([ADR-0020](adr/0020-a-raw-write-only-from-broken-to-valid.md)).

**The box you are sitting at is the awkward case.** Suppose Tailscale SSH serves it and it has no
`sshd` of its own. Then it cannot ssh to *itself*. Tailscale SSH is peer-to-peer, and no listener sits
behind it. A workspace that names the box directly fails with `Connection refused`. Route back in
through another machine, and name that machine. `~/.ssh/config` is where you answer this, not Yantra
([docs/machines.md](machines.md#a-machine-cannot-reach-itself)).

Then:

```bash
yantra new site --machine mac --repo /Users/me/code/site   # write a workspace
yantra edit site --repo /Users/me/code/website             # change one that exists
yantra repair site < fixed.toml  # replace a file that will not load, if the bytes do
yantra up yantra                 # open the session (run again to attach)
yantra up yantra --agent claude  # ...and start Claude Code in it
yantra attach yantra             # hand this terminal to the session
yantra resume yantra             # start the agent again on the conversation it left off
yantra status yantra             # running, finished, stopped, crashed or killed
yantra logs yantra -n 40         # what the agent has been saying
yantra tokens yantra             # what that session has spent, in tokens and dollars
yantra down yantra               # stop it, giving the agent a chance to shut down
yantra rm yantra [--force]       # delete the workspace file, refusing while a session is open
yantra kill mac scratch          # stop a session by machine and name, workspace or not
yantra probe mac /code/site      # is that directory there, and what git origin does it hold?
yantra mic mac                   # stream this laptop's microphone into a session there until Ctrl-C
yantra chat new site --issue o/r#7   # open a thread from a GitHub issue, and print its draft prompt
yantra chat new --home box --daemon http://hub:7717 --prompt "hi"   # Claude in box's home folder, no worktree
yantra chat ls site              # the workspace's threads, each with its issue and PR
yantra chat rm site 0a1b         # remove a thread's worktree and branch after you confirm
yantra chat rm site 0a1b --daemon http://hub:7717   # the same through yantrad, which also forgets its row; clears a gone thread
yantra chat terminal site 0a1b   # a shell in the thread's worktree, kept by tmux
yantra commit site 0a1b [-m MSG] [--draft]   # commit a thread's work; claude writes the message
yantra push site 0a1b            # push a thread's branch and set its upstream
yantra pr open site 0a1b         # open a PR for the pushed branch; Closes #n for an issue thread
yantra pr merge site 0a1b        # squash-merge the thread's PR after you confirm, and delete its branch
yantra ls machines               # what Tailscale can see
yantra ls workspaces             # what you have defined
yantra ls sessions               # what tmux is holding, across every machine it can reach
yantra ls attention              # what GitHub is waiting on you for
yantra ls repos [--search q]     # every repository the GitHub grant can see
yantra github login              # sign in with the device flow, for yantrad and the dashboard
yantra notify 'needs you'        # publish a message to the relay you configured
yantra relay <url> [--token T]   # configure that relay, and send one test message
yantra doctor [machine] [--json] # what each machine can and cannot do — a read, it changes nothing
yantra fix-terminfo <machine>    # teach a machine about your terminal
yantra ssh-identity              # prepare this account's ~/.ssh, and print the key to place
yantra join-script               # the script a new machine pipes into sh (GET /join)
```

`yantra --help` is the current and complete reference. The code generates it, so unlike this README it
cannot drift.

**Exit codes are a contract.** [`crates/yantra/CLAUDE.md`](../crates/yantra/CLAUDE.md) documents them.
Three matter most:

- `status` exits 1 when nothing runs, so `yantra status x && …` reads the way it looks.
- `ls sessions` exits 1 if a machine was unreachable, so a caller can tell that the table is partial.
- `doctor` exits 0 only when every check on every machine is *present*. An installer can re-run it
  until it is clean.

