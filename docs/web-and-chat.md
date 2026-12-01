# Web and chat rules

Read this file before you change `web/`, the Chat tab or the coding loop's web files. These rules
moved here from the root [`CLAUDE.md`](../CLAUDE.md) §B1 on 2026-12-01 (Y-861). They bind as before.

**In the browser, reach for the battle-tested package first; write it yourself only where the package
is not worth its cost.** Owner's instruction, 2026-08-09, and it inverts CLAUDE.md §A2's default *for `web/`
only*: routing, caching, and UI primitives are solved problems with maintained implementations, and a
hand-rolled version is a maintenance liability rather than a saving. The dashboard is meant to be
**fast and genuinely useful**, and that is what the packages buy — TanStack Router's code splitting
took the first load from 170 kB gzip to 111 kB in the change that introduced it (Y-162). This does
**not** relax CLAUDE.md §B1's first paragraph or CLAUDE.md §B2: the daemon, the CLI and the agent are unaffected, and
`ssh`/`tmux`/`tailscale` are still orchestrated rather than reimplemented.

**For the chat, copy T3 Code before you write anything.** Owner's instruction, 2026-10-06: the Chat
tab is to be on par with [T3 Code](https://github.com/pingdotgg/t3code), and its components are to be
copied rather than rewritten. Both use React, Base UI, Tailwind 4 and TanStack Router. T3 Code is MIT:
attribute each copied file as [ADR-0026](adr/0026-the-chat-is-a-stream-json-bridge-in-the-daemon.md)
decision 5 says.
**The Chat looks and reads like Claude Code on the web** (owner, 2026-12-01, Y-856): plain prose for
Claude, a compact bubble for the owner, tool calls as quiet lines in one timeline, no labels and no
empty space. T3 Code stays the source of the components; claude.ai/code is the reference for the look.

**The coding loop adapts T3 Code too, for the owner's own use.** Owner's instruction, 2026-10-19:
Yantra is where the owner works from an issue to a merged PR ([M16](plans/m16-the-coding-loop.md)).
It does not compete with T3 Code and does not chase parity. Copy a T3 feature only when the owner
will use it, and improve it where Yantra can: tmux, the machine choice, the phone, the appliance.
Copy the web files; re-express the server logic in Rust.
