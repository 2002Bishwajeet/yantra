<div align="center">

<img src="design/brand/readme-banner.png" alt="Yantra यन्त्र — One workspace. One interface. Every machine." width="1280">

</div>

**Yantra is a personal developer control plane.** It runs the coding loop across your own machines.

You ask for a workspace. Yantra picks the machine, opens the tmux session over SSH and resumes the
agent. A dashboard, a Chat with coding agents and live terminals show the same work in a browser or on
your phone. Everything runs over Tailscale. Nothing is public and no cloud holds it.

Yantra orchestrates `ssh`, `tmux` and `tailscale`. It does not replace them.

## Install

On an always-on Linux box:

```bash
curl -fsSL https://raw.githubusercontent.com/2002Bishwajeet/yantra/v0.15.0/install.sh | bash
```

The script verifies the release against a signed `SHA256SUMS`, starts the units and prints the
dashboard's address. Add `bash -s -- --channel nightly` to follow the build of the latest merge.
On a Mac, the same script installs `yantra-agent` alone. There is no Windows build.

The machines you reach need SSH and `tmux`. See [docs/install.md](docs/install.md) for building from
source and [docs/appliance.md](docs/appliance.md) for updates, channels and uninstalling.

## Quick start

```bash
yantra new site --machine mac --repo /Users/me/code/site   # define a workspace
yantra up site --agent claude                              # open the session and start Claude Code
yantra attach site                                         # take over the terminal
yantra status site                                         # running, finished, stopped or crashed
yantra down site                                           # stop it
```

Running `yantra up` twice attaches. It does not start a second session.

## Docs

- [docs/usage.md](docs/usage.md): the workspace file and every command
- [docs/install.md](docs/install.md) and [docs/appliance.md](docs/appliance.md): install, update, the box
- [docs/architecture.md](docs/architecture.md): how it fits together
- [docs/project.md](docs/project.md): status, principles, repository layout and stack
- [docs/api.md](docs/api.md): the Rust API docs
- [docs/development.md](docs/development.md): local setup and daily commands
- [tracker.md](tracker.md): what is decided, in progress and open
- [docs/adr/](docs/adr/): decision records

## License and name

Yantra is BSD-3-Clause licensed ([LICENSE](LICENSE)). *Yantra* (यन्त्र) is Sanskrit for machine or
instrument ([ADR-0002](docs/adr/0002-project-name.md)).
