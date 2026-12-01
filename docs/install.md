# Install

The short path is in the [README](../README.md). This page holds the rest.

**[v0.15.0](https://github.com/2002Bishwajeet/yantra/releases/tag/v0.15.0)** is the current release. It
has static musl archives for `aarch64` and `x86_64`, and a `yantra-agent` for macOS on both. We
verified all of them against `SHA256SUMS`. **There is no Windows build**, because the probes refuse to
compile there while Q4 is open. **The released `yantrad` carries the dashboard inside it.** The
appliance is therefore one file, and not a binary, a directory and a variable. The dashboard is the
Material one that M14 built. v0.1.0 carried the dashboard that M14 replaced, and its archive had no
systemd units, so `install.sh` refuses it by name.

[`install.sh`](../install.sh) puts the current release on an always-on Linux box with one command. It
reads which release is current, and it verifies what it fetched against `SHA256SUMS`. CI signs
`SHA256SUMS` of each stable release and of each nightly, in a job that builds nothing. Each channel
has its own key, and the script installs nothing when the signature is missing or wrong
([docs/appliance.md](appliance.md#sign-a-release)). At a terminal,
it asks before it installs Tailscale and turns on HTTPS. Then it starts the units and prints the
dashboard's address ([docs/appliance.md](appliance.md)). `install.sh --uninstall` reverses it.
On a Mac, the same script installs `yantra-agent` alone, as a LaunchAgent that needs no root
([docs/appliance.md](appliance.md#on-a-mac)). On a joined Linux machine, `install.sh --agent`
updates `yantra-agent` alone ([docs/appliance.md](appliance.md#update-an-agent)).
A browser that opens the plain address on `:7717` moves to the HTTPS address on `:8443`, where the
microphone works.

**From v0.4.0, the box updates itself.** Settings → About shows *Update to vX* when a newer release is
published. `yantra update` on the box does the same
([docs/appliance.md](appliance.md#update-from-the-dashboard)). A box on v0.3.3 or older has no
updater. To reach v0.15.0, run `install.sh` on that box once more.

**Every merge to `main` also publishes a `nightly` pre-release** for the two Linux targets (Y-662).
CI signs it with the nightly key. A person names it once: `install.sh --channel nightly`, or
`sudo yantra-update --channel nightly` on a box. The box keeps the channel, and its own updater
then follows the nightly. Stable stays the default
([docs/appliance.md](appliance.md#stable-and-nightly)).

To build from source, you need [rustup](https://rustup.rs). The file `rust-toolchain.toml` pins the
toolchain version.

```bash
git clone https://github.com/2002Bishwajeet/yantra
cd yantra
cargo install --path crates/yantra
```

That command installs the `yantra` CLI to `~/.cargo/bin`. It does not install the daemon or the
per-machine agent. You build and copy those. `just appliance` builds all three for the appliance
target. `just appliance-install <host>` copies them, and both systemd units, over ssh onto the
always-on box that Yantra itself runs on. The same recipe updates the box afterwards
([docs/appliance.md](appliance.md)).

**On the machines you want to reach**, you need the tools that Yantra orchestrates. You need nothing
of Yantra's own.

| On the target | Why |
| --- | --- |
| SSH access | The transport. Tailscale SSH counts; so does a normal `sshd`. |
| `tmux` | Sessions live in it, and they outlive your connection. |
| Tailscale | Only for `yantra ls machines`. Reaching a machine needs no Tailscale — see [ADR-0009](adr/0009-machine-names-are-ssh-destinations.md). |
| A coding agent | Optional. Claude Code today, and only Claude Code. |

