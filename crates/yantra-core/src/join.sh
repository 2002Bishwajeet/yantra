#!/bin/sh
#
# Join this machine to a Yantra fleet (Y-387, docs/adr/0029-a-machine-joins-itself.md).
#
#     curl -fsSL 'https://<appliance>.<tailnet>.ts.net:8443/join?code=<code>' | sh
#
# The dashboard's Add a machine shows this command with a fresh code, which the
# join needs from another machine (ADR-0044 decision 13).
# On the appliance itself, fetch it on the daemon's socket (ADR-0042):
#
#     curl -fsSL --unix-socket /run/yantra/yantrad.sock http://yantra/join | sh
#
# Run it in a terminal on this machine, as the account Yantra is to log in as.
# It asks before each step that needs root, and your own sudo answers. An
# account without sudo skips those steps, and still joins.
#
# YANTRA_JOIN_ANSWER=y (or n) answers every question at once, for a test or a
# run with no terminal. With neither, it takes no step that needs root.
set -eu
# Each case pattern opens with `(`: bash 3.2 ends a `$(…)` at an unpaired `)` (Y-635).

# yantrad writes these when it serves this script. SOCKET is set only when
# the script was fetched on the daemon's socket, and CODE only when it was not.
DAEMON='__YANTRA_DAEMON__'
KEY='__YANTRA_KEY__'
VERSION='__YANTRA_VERSION__'
SOCKET='__YANTRA_SOCKET__'
CODE='__YANTRA_CODE__'
REPO=2002Bishwajeet/yantra

say() { printf 'join: %s\n' "$*"; }

fail() {
    printf 'join: %s\n' "$*" >&2
    exit 1
}

# `curl | sh` makes stdin this script, so an answer comes from the terminal.
ask() {
    if [ -n "${YANTRA_JOIN_ANSWER:-}" ]; then
        answer=$YANTRA_JOIN_ANSWER
    elif (: </dev/tty) 2>/dev/null; then
        printf 'join: %s [Y/n] ' "$1" >/dev/tty
        read -r answer </dev/tty || answer=n
        [ -n "$answer" ] || answer=y
    else
        answer=n
    fi
    case "$answer" in
    (y | Y | yes | Yes | YES) return 0 ;;
    (*) return 1 ;;
    esac
}

# The groups doctor's no-sudo check reads, or a NOPASSWD rule.
can_sudo() {
    command -v sudo >/dev/null 2>&1 || return 1
    case " $(id -Gn) " in
    (*' sudo '* | *' wheel '* | *' admin '*) return 0 ;;
    esac
    sudo -n true >/dev/null 2>&1
}

# karigar cannot start sshd, so the admin account does (docs/appliance.md).
ADMIN_SSHD="From an admin account, install and start sshd: sudo systemctl enable --now sshd (the unit is ssh on Debian and Ubuntu). Then run this again."

as_root() {
    if ! can_sudo; then
        say "this step needs root, and $user cannot use sudo, so it was skipped: $*"
        return 1
    fi
    sudo "$@"
}

fetch() { curl -fsSL --proto '=https' --tlsv1.2 -o "$1" "$2"; }

# On the daemon's own machine yantrad refuses this machine's address over TCP.
daemon_curl() {
    if [ -n "$SOCKET" ]; then
        curl --unix-socket "$SOCKET" "$@"
    else
        curl "$@"
    fi
}

# Y-852: `yantra join-script` prints this script with no key when its account has none.
[ -n "$KEY" ] ||
    fail 'this script holds no key, because the account that printed it has none. Run "yantra ssh-identity" there, then print the script again.'
[ "$(id -u)" -ne 0 ] ||
    fail "run this as the account Yantra is to log in as, not as root. It asks for sudo itself."
command -v curl >/dev/null 2>&1 || fail "curl is not installed"

user=$(id -un)
case "$user" in
('' | -* | .* | *[!A-Za-z0-9._-]*)
    fail "the account name '$user' cannot go into an ssh config, so Yantra cannot log in as it"
    ;;
esac
[ "${#user}" -le 32 ] || fail "the account name '$user' is longer than 32 characters"

os=$(uname -s)
case "$os" in
(Linux | Darwin) ;;
(*) fail "$os is not a machine Yantra runs sessions on yet" ;;
esac

pm=
for candidate in apt-get dnf pacman zypper apk brew; do
    if command -v "$candidate" >/dev/null 2>&1; then
        pm=$candidate
        break
    fi
done

install_packages() {
    case "$pm" in
    (apt-get) as_root apt-get update -q && as_root apt-get install -y "$@" ;;
    (dnf) as_root dnf install -y "$@" ;;
    (pacman) as_root pacman -S --needed --noconfirm "$@" ;;
    (zypper) as_root zypper --non-interactive install "$@" ;;
    (apk) as_root apk add "$@" ;;
    (brew) brew install "$@" ;;
    (*) return 1 ;;
    esac
}

# Port 22 is 0016 in hex, and 0A is LISTEN. macOS has no /proc.
sshd_listening() {
    if [ -r /proc/net/tcp ]; then
        cat /proc/net/tcp /proc/net/tcp6 2>/dev/null |
            awk '$2 ~ /:0016$/ && $4 == "0A" { found = 1 } END { exit !found }'
    else
        nc -z -G 2 127.0.0.1 22 >/dev/null 2>&1
    fi
}

# Tailscale SSH answers port 22 on the tailnet from inside tailscaled, so
# nothing listens there. `debug prefs` is readable without root.
tailscale_ssh() {
    command -v tailscale >/dev/null 2>&1 || return 1
    prefs=$(tailscale debug prefs 2>/dev/null) || return 1
    printf '%s\n' "$prefs" | grep -q '"RunSSH": *true' &&
        printf '%s\n' "$prefs" | grep -q '"WantRunning": *true'
}

wait_for_sshd() {
    for _ in 1 2 3 4 5; do
        sshd_listening && return 0
        sleep 1
    done
    return 1
}

linux_sshd() {
    if ! [ -x /usr/sbin/sshd ] && ! command -v sshd >/dev/null 2>&1; then
        if [ -z "$pm" ]; then
            say "sshd is not installed, and there is no package manager here that this script knows."
            return 1
        fi
        package=openssh-server
        [ "$pm" != pacman ] || package=openssh
        ask "sshd is not installed. Install $package with $pm?" || return 1
        install_packages "$package" || return 1
        wait_for_sshd && return 0
    fi
    if ! command -v systemctl >/dev/null 2>&1; then
        say "start sshd with this machine's own init system."
        return 1
    fi
    ask "sshd is not running. Turn it on now and at every boot?" || return 1
    # Debian names the unit ssh, and Fedora and Arch name it sshd.
    for unit in ssh.service sshd.service; do
        if systemctl cat "$unit" >/dev/null 2>&1; then
            as_root systemctl enable --now "$unit" || return 1
            wait_for_sshd
            return
        fi
    done
    say "found no ssh or sshd unit to start."
    return 1
}

# Only System Settings turns Remote Login on: `systemsetup -setremotelogin`
# needs Full Disk Access (man systemsetup; Apple HT210595).
mac_remote_login() {
    say "Remote Login is off, and a script cannot turn it on."
    say "Open System Settings > General > Sharing, turn on Remote Login, and allow access for $user."
    tries=0
    while [ "$tries" -lt 3 ] && ask "Is Remote Login on now?"; do
        tries=$((tries + 1))
        wait_for_sshd && return 0
        say "port 22 still does not answer."
    done
    fail "Remote Login is off, so nothing was changed. Run this again once it is on."
}

place_key() {
    umask 077
    mkdir -p "$HOME/.ssh"
    chmod 700 "$HOME/.ssh"
    keys=$HOME/.ssh/authorized_keys
    if [ -f "$keys" ] && grep -qxF "$KEY" "$keys"; then
        say "the appliance's key was already in $keys."
        return 0
    fi
    # A file that ends mid-line would join the key onto its last entry.
    if [ -s "$keys" ] && [ -n "$(tail -c 1 "$keys")" ]; then
        printf '\n' >>"$keys"
    fi
    printf '%s\n' "$KEY" >>"$keys"
    chmod 600 "$keys"
    if command -v restorecon >/dev/null 2>&1; then
        restorecon -R "$HOME/.ssh" 2>/dev/null || true
    fi
    say "the appliance's key is in $keys."
}

basics() {
    missing=
    for tool in tmux git; do
        command -v "$tool" >/dev/null 2>&1 || missing="$missing $tool"
    done
    missing=${missing# }
    if [ -z "$missing" ]; then
        say "tmux and git are here."
    elif [ -z "$pm" ]; then
        say "$missing is missing, and there is no package manager here that this script knows."
    elif ask "Install $missing with $pm?"; then
        # One word per package, so the list is split on purpose.
        # shellcheck disable=SC2086
        install_packages $missing || say "$missing did not install. The dashboard's Install can try again."
    else
        say "left $missing out. The dashboard's Install can add it later."
    fi
}

# The archive is checked against SHA256SUMS the way install.sh checks it, and a
# mismatch stops everything: that is a corrupt or a substituted download.
fetch_agent() {
    target=$1
    archive="yantra-$VERSION-$target.tar.gz"
    work=$(mktemp -d)
    download="https://github.com/$REPO/releases/download/v$VERSION"
    if ! fetch "$work/$archive" "$download/$archive" || ! fetch "$work/SHA256SUMS" "$download/SHA256SUMS"; then
        rm -rf "$work"
        say "could not download yantra-agent v$VERSION, so it was not installed."
        return 1
    fi
    if [ "$os" = Linux ]; then
        verified=$(cd "$work" && sha256sum -c --ignore-missing SHA256SUMS >/dev/null 2>&1 && echo yes || true)
    else
        verified=$(cd "$work" && grep " $archive\$" SHA256SUMS >one && shasum -a 256 -c one >/dev/null 2>&1 && echo yes || true)
    fi
    if [ "$verified" != yes ]; then
        rm -rf "$work"
        fail "$archive does not match SHA256SUMS, so yantra-agent was not installed and nothing was reported"
    fi
    # Checked by hand: this runs inside `fetch_agent || …`, where `set -e` is off.
    if ! tar -C "$work" -xzf "$work/$archive"; then
        rm -rf "$work"
        say "could not unpack $archive, so yantra-agent was not installed."
        return 1
    fi
    staged="$work/yantra-$VERSION-$target"
}

linux_agent() {
    if [ -e /usr/local/bin/yantra-agent ]; then
        say "yantra-agent is already installed, and was left alone."
        return 0
    fi
    if ! command -v systemctl >/dev/null 2>&1; then
        say "there is no systemd here, so yantra-agent was not installed."
        return 0
    fi
    case "$(uname -m)" in
    (aarch64 | arm64) target=aarch64-unknown-linux-musl ;;
    (x86_64 | amd64) target=x86_64-unknown-linux-musl ;;
    (*)
        say "no yantra-agent is built for $(uname -m)."
        return 0
        ;;
    esac
    if ! can_sudo; then
        say "yantra-agent needs root, and $user cannot use sudo, so it was not installed. Sessions work without it; only the heartbeat stays off."
        return 0
    fi
    writes="/usr/local/bin/yantra-agent and /etc/systemd/system/yantra-agent.service"
    [ -e /etc/yantra/agent.env ] || writes="$writes, and /etc/yantra/agent.env naming $DAEMON"
    say "yantra-agent is the heartbeat that tells the dashboard this machine is awake."
    say "Installing it writes $writes, then enables and starts yantra-agent.service."
    say "systemd runs it as a DynamicUser, so it adds no account to this machine."
    ask "Install yantra-agent?" || return 0
    fetch_agent "$target" || return 0

    as_root install -d /usr/local/bin
    as_root install -m 755 "$staged/yantra-agent" /usr/local/bin/yantra-agent.new
    as_root mv -f /usr/local/bin/yantra-agent.new /usr/local/bin/yantra-agent
    as_root install -m 644 "$staged/yantra-agent.service" /etc/systemd/system/
    # ADR-0013 §4: the address is written once and never rewritten.
    if [ -e /etc/yantra/agent.env ]; then
        say "/etc/yantra/agent.env was already here, and was left alone."
    else
        as_root install -d /etc/yantra
        printf '# The address of the machine running yantrad (ADR-0013 §4).\nYANTRA_DAEMON=%s\n' "$DAEMON" |
            as_root tee /etc/yantra/agent.env >/dev/null
        as_root chmod 644 /etc/yantra/agent.env
    fi
    as_root systemctl daemon-reload
    as_root systemctl enable --now yantra-agent.service
    rm -rf "$work"
    say "yantra-agent is running, and reports to $DAEMON."
}

# yantrad puts tmux.rs's login_server.sh here when it serves this script.
__YANTRA_LOGIN_SERVER__

# ADR-0018 §7: the tmux server Yantra's sessions run in, started by the login
# session so that their panes can read the keychain.
mac_tmux() {
    if ! tmux=$(command -v tmux); then
        say "tmux is not here, so its LaunchAgent waits until a session starts."
        return 0
    fi
    # A server that ran before the job may not be in the login session.
    before=no
    "$tmux" -L yantra -N ls >/dev/null 2>&1 && before=yes
    status=0
    login_server "$tmux" || status=$?
    case "$status:$before" in
    (0:no) say "Yantra's tmux server (tmux -L yantra) runs in your login session, from $plist." ;;
    (0:yes) say "tmux's LaunchAgent is $plist. Yantra's tmux server (tmux -L yantra) was already running, so the LaunchAgent starts the next one when it stops." ;;
    (3:*) say "no one is logged in at this Mac's screen, so tmux's LaunchAgent waits until a session starts." ;;
    (*) say "tmux's LaunchAgent did not start a server. Yantra tries again when a session starts." ;;
    esac
}

# A LaunchAgent in this person's own login session (ADR-0018 §7's domain), so
# it needs no root. Not measured on a Mac yet.
mac_agent() {
    label=io.github.2002bishwajeet.yantra-agent
    plist=$HOME/Library/LaunchAgents/$label.plist
    if [ -e "$plist" ]; then
        say "$plist was already here, and was left alone."
        return 0
    fi
    case "$(uname -m)" in
    (arm64) target=aarch64-apple-darwin ;;
    (*) target=x86_64-apple-darwin ;;
    esac
    bin=$HOME/.local/bin/yantra-agent
    say "yantra-agent is the heartbeat that tells the dashboard this Mac is awake."
    say "Installing it writes $bin and $plist, and loads it into your login session. It needs no root."
    ask "Install yantra-agent?" || return 0
    fetch_agent "$target" || return 0

    mkdir -p "$HOME/.local/bin" "$HOME/Library/LaunchAgents" "$HOME/Library/Logs"
    install -m 755 "$staged/yantra-agent" "$bin"
    cat >"$plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key><string>$label</string>
    <key>ProgramArguments</key><array><string>$bin</string></array>
    <key>EnvironmentVariables</key><dict><key>YANTRA_DAEMON</key><string>$DAEMON</string></dict>
    <key>RunAtLoad</key><true/>
    <key>KeepAlive</key><true/>
    <key>StandardErrorPath</key><string>$HOME/Library/Logs/yantra-agent.log</string>
</dict>
</plist>
PLIST
    launchctl bootstrap "gui/$(id -u)" "$plist"
    rm -rf "$work"
    say "yantra-agent is running, and reports to $DAEMON."
}

# The daemon names this machine from the address the request comes from, so
# the body carries the account and the code and nothing else (ADR-0016,
# ADR-0029, ADR-0044).
report() {
    reply=$(daemon_curl -sS --max-time 30 -w '\n%{http_code}' -H 'Content-Type: application/json' \
        -d "{\"user\":\"$user\",\"code\":\"$CODE\"}" "http://$DAEMON/api/join") ||
        fail "could not reach yantrad at $DAEMON, so it does not know this machine joined. Run this again."
    status=$(printf '%s\n' "$reply" | tail -n 1)
    body=$(printf '%s\n' "$reply" | sed '$d')
    [ "$status" = 200 ] || fail "yantrad answered $status: $body"
    machine=$(printf '%s\n' "$body" | sed -n 's/.*"machine":"\([^"]*\)".*/\1/p')
    logs_in_as=$(printf '%s\n' "$body" | sed -n 's/.*"logs_in_as":"\([^"]*\)".*/\1/p')
    if [ -z "$logs_in_as" ]; then
        say "yantrad could not read which account its ssh config logs in as here. The dashboard says more."
    elif [ "$logs_in_as" != "$user" ]; then
        # The owner's ruling, 2026-09-12: say it. The block is the owner's, so
        # nothing here or on the appliance rewrites it (ADR-0009).
        printf 'join: WARNING: yantrad logs in to this machine as %s, not as %s.\n' "$logs_in_as" "$user" >&2
        printf 'join: The key is in the authorized_keys of %s, so Yantra cannot log in here yet.\n' "$user" >&2
        printf 'join: The owner changes the Host block in ~/.ssh/config of the yantra account on the appliance.\n' >&2
        exit 1
    else
        case "$body" in
        (*'"kept":true'*) say "yantrad's ssh config already named this machine as $user, and kept that block." ;;
        (*) say "yantrad now logs in here as $user." ;;
        esac
    fi
}

# Only a real login tells: the tailnet's SSH policy decides, and this machine
# cannot read it. A check policy waits for a browser the appliance does not have.
# 0: a browser is needed. 1: it is not. 2: yantrad did not test the login.
browser_needed() {
    say "testing a real login from the appliance, which can take a minute."
    reply=$(daemon_curl -sS --max-time 120 -w '\n%{http_code}' -X POST -H "X-Yantra-Join-Code: $CODE" \
        "http://$DAEMON/api/machines/$machine/readiness") || return 2
    code=$(printf '%s\n' "$reply" | tail -n 1)
    reply=$(printf '%s\n' "$reply" | sed '$d')
    if [ "$code" != 200 ]; then
        say "yantrad did not test the login. It answered $code: $reply"
        return 2
    fi
    case "$reply" in
    (*'Tailscale SSH requires an additional check'*) return 0 ;;
    (*) return 1 ;;
    esac
}

# On the hub, an account that is not the owner's gets a 403 here (ADR-0042 §3).
untested() {
    say "so this script cannot tell if the appliance can log in here. The dashboard's Check on $machine says."
}

# Tailscale SSH goes last: it serves this very session if one came in through it.
use_sshd_instead() {
    say "the appliance cannot log in. Tailscale SSH asks for a browser sign-in, and the appliance has no browser."
    say "Normal ssh with the appliance's key works unattended, and the connection stays inside Tailscale."
    say "sshd listens on every network of this machine, so keep its password login off."
    if ! ask "Turn on sshd and turn off Tailscale SSH here? A session that came in through Tailscale SSH ends."; then
        say "nothing changed, so Yantra cannot reach this machine. Allow it in the tailnet's SSH policy, or run this again."
        return 0
    fi
    if [ "$os" = Darwin ]; then
        sshd_listening || mac_remote_login
    elif ! sshd_listening && ! linux_sshd; then
        say "sshd did not start, so Tailscale SSH stays on and Yantra cannot reach this machine yet."
        can_sudo || say "$ADMIN_SSHD"
        return 0
    fi
    if ! as_root tailscale set --ssh=false; then
        say "Tailscale SSH stays on, so Yantra cannot reach this machine yet."
        say "From an admin account, run: sudo tailscale set --ssh=false. Then run this again, and on the appliance run sudo -u yantra -H yantra forget-host-key $machine."
        return 0
    fi
    say "Tailscale SSH is off, and the appliance logs in with its key."
    # sshd answers with another host key, which yantrad would refuse as changed.
    if ! daemon_curl -fsS --max-time 30 -o /dev/null -X POST -H 'Content-Type: application/json' \
        -d "{\"code\":\"$CODE\"}" "http://$DAEMON/api/join/forget-host-key"; then
        say "yantrad kept Tailscale SSH's old host key, so its next check fails on a changed key. Run sudo -u yantra -H yantra forget-host-key $machine on the appliance."
    fi
    needed=0
    browser_needed || needed=$?
    case "$needed" in
    (0) fail "the appliance still cannot log in. The dashboard's Check says why." ;;
    (2) untested ;;
    esac
}

say "this lets the Yantra appliance at $DAEMON log in here as $user."

via_tailscale=
if tailscale_ssh; then
    via_tailscale=yes
    say "Tailscale SSH is on, so the appliance tries it first and sshd stays as it is."
elif sshd_listening; then
    say "sshd is running."
elif [ "$os" = Darwin ]; then
    mac_remote_login
elif ! linux_sshd; then
    say "sshd is not running, so Yantra cannot reach this machine yet. The rest goes on anyway."
    can_sudo || say "$ADMIN_SSHD"
fi

place_key
basics
if [ "$os" = Darwin ]; then
    mac_tmux
    mac_agent
else
    linux_agent
fi
report
if [ -n "$via_tailscale" ] && [ -n "$machine" ]; then
    needed=0
    browser_needed || needed=$?
    case "$needed" in
    (0) use_sshd_instead ;;
    (2) untested ;;
    esac
fi
say "done. Open the dashboard: this machine's Check turns green once Yantra reaches it."
