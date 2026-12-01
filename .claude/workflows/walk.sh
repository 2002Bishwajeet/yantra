#!/usr/bin/env bash
# Y-660: a row that changes a screen or a machine path is proved on the real product, not only on the fixture.
#   walk.sh needs <worktree>            prints "web" and/or "machine" for what the branch's diff touches
#   walk.sh up <worktree>               builds the branch's yantrad and dashboard and serves them against the real fleet:
#                                       on WALK_PORT as the owner on the socket, and on WALK_PORT+1 as another device
#                                       of the owner's with no cookie, which draws the sign-in screen (Y-687); the daemon
#                                       sees its own /etc/yantra, seeded with the Stable channel, so a switch never writes the host
#                                       it returns when the daemon has checked the machines, so a card shows its checks (Y-740).
#                                       a branch that changes the dashboard gets one workspace file that does not load,
#                                       in the daemon's own copy of the workspaces, so `/` draws a Needs-you row (Y-754)
#                                       a branch that changes Fleet or the dashboard gets a workspace on the Mac that the
#                                       walk starts with an agent, and a tmux session that no workspace claims, so the
#                                       pages draw Stop and Kill (Y-755); `down` ends both
#                                       the daemon sees a copy of the owner's workspaces; when a branch changes the session
#                                       screen and the owner has none, the copy gets the workspace `walk`: the clone that
#                                       gate.sh keeps on the gate host (Y-757)
#                                       the workspace `walk` gets one real Chat turn, which reads one file and
#                                       changes none, so a thread is there to shoot (Y-856); `down` removes it
#                                       This daemon runs as you with your ssh config, and no agent reports to it. It cannot show
#                                       a check that only the hub's own account or an agent's report can fail (Y-740)
#   walk.sh shoot <worktree> <route>... screenshots and the visible text of each route, WebKit at 390 px, Chromium at
#                                       1440 px, and of the sign-in screen when WALK_PORT+1 answers
#                                       a route that ends in @dark is shot in the dark scheme (Y-770)
#                                       a branch that changes the session screen also gets the first live session,
#                                       light and dark (Y-770); the picture shows what that pane holds
#                                       `/` also opens the first Needs-you row and shoots the page it leads to (Y-754)
#                                       a walk that started the agent's workspace also shoots its page, light and dark,
#                                       for the Stop in the session header (Y-755)
#                                       a branch that changes the attach command starts that workspace too, and its
#                                       terminal is shot: the pane of a real Claude Code (Y-855)
#                                       and the first workspace's screen, its More menu open, and on the phone the
#                                       measured top of the conversation (Y-757)
#                                       and the thread of the turn that `up` ran in the workspace `walk` (Y-856)
#                                       /machines also shoots the page of each machine whose card lists a failing check (Y-740)
#                                       or what ssh said, and the page of each phone, tablet and Windows PC of the owner's,
#                                       which the list hides (Y-775)
#   walk.sh down <worktree>
#   walk.sh mac <worktree>              runs `just test-mac` against the real Mac; exit 2 when the Mac is unreachable
#   walk.sh publish <worktree> <pr>     pushes the screenshots to the `walks` branch and comments them on the PR
#   walk.sh guard <pr>                  exits non-zero when the PR needs a walk and has no walk comment
set -euo pipefail
here=$(dirname "$(realpath "$0")")
cmd=$1
shift
port=${WALK_PORT:-17717}
signin=$((port + 1))
mac=${WALK_MAC:-biswa@bishwajeets-macbook-pro}
marker='<!-- yantra-walk -->'
# I-49: an agent in a directory that Claude Code does not trust holds at a dialog and never reads as running.
# The Mac trusts /private/tmp/yantra-q12, which `just test-mac` uses, and each directory under it (measured 2026-11-24).
walk_repo=/private/tmp/yantra-q12/walk

walk_tmux() { echo "PATH=/opt/homebrew/bin:/usr/local/bin:\$PATH tmux -L yantra -N"; }

kinds() {
  grep -qE '^web/(src/|index\.html$)' <<<"$1" && echo web
  grep -qE '^crates/yantra-core/src/(keep|claude|chat|tmux|remote|probe|attach|pty)|^crates/yantrad/src/chat\.rs$' <<<"$1" && echo machine
  true
}

# Y-770, Y-757: a branch that changes the session screen is walked on a live session and on a workspace.
session_changed() {
  git -C "$1" diff --name-only origin/main...HEAD | grep -qE '^web/src/screens/session(-terminal)?/'
}

# Y-855: a branch that changes the attach command is walked on the terminal of a real Claude Code session.
terminal_changed() {
  git -C "$1" diff --name-only origin/main...HEAD | grep -qE '^crates/yantra-core/src/(attach|pty)\.rs$'
}

case $cmd in
needs)
  kinds "$(git -C "$1" diff --name-only origin/main...HEAD)"
  ;;

up)
  wt=$(realpath "$1") dir="$(realpath "$1")/.walk"
  mkdir -p "$dir"
  [ -f "$dir/daemon.pid" ] && "$0" down "$wt"
  # Y-697: a daemon left by another row answers the health check below, and the walk then shoots that row's build.
  if [ -n "$(ss -ltnH "( sport = :$port or sport = :$signin )")" ]; then
    echo "walk: port $port or $signin is already in use; stop that daemon with 'walk.sh down <its worktree>' or set WALK_PORT" >&2
    ss -ltnpH "( sport = :$port or sport = :$signin )" >&2
    exit 1
  fi
  # Y-799: the builds share the laptop's machine-wide lock for heavy commands with other projects' agents.
  # Y-804: the builds are capped, so a walk cannot push other sessions on the laptop into oomd.
  # Y-807: heavy opens its own capped scope; a second systemd-run inside it collides on the scope name.
  heavy=(systemd-run --user --scope -q -p MemoryMax="${WALK_MEMORY_MAX:-4G}" -p MemorySwapMax=1G nice -n 10)
  [ -x ~/.claude/bin/heavy ] && heavy=(env HEAVY_MEM="${WALK_MEMORY_MAX:-4G}" ~/.claude/bin/heavy nice -n 10)
  (cd "$wt" && CARGO_TARGET_DIR="$wt/target" "${heavy[@]}" cargo build --bin yantrad)
  (cd "$wt/web" && { [ -d node_modules ] || "${heavy[@]}" npm ci --prefer-offline; } && "${heavy[@]}" npx vite build)
  # The developer's own yantrad holds 7717 on the tailnet addresses, so this one runs in its own network
  # namespace, as `just appliance-runtime` does, with pasta for the outbound ssh and the inbound port.
  rm -rf "$dir/etc-ssh" && mkdir -p "$dir/etc-ssh"
  # ssh refuses a config owned by an unmapped root, and the namespace maps only this user.
  cp -rL /etc/ssh/ssh_config /etc/ssh/ssh_config.d "$dir/etc-ssh/"
  v4=$(tailscale ip -4)
  # A request on TCP from this machine's own address is refused (ADR-0042), so the owner's view goes in on the
  # socket. The sign-in view comes from the address of the owner's phone, which no walk reaches over ssh.
  as=${WALK_AS:-$(tailscale status --json | python3 -c '
import json, sys
s = json.load(sys.stdin)
print(next((p["TailscaleIPs"][0] for p in (s.get("Peer") or {}).values()
            if p.get("UserID") == s["Self"]["UserID"] and p.get("OS") in ("iOS", "android") and not p.get("Tags")), ""))')}
  [ -n "$as" ] || echo "walk: the owner has no phone on the tailnet, so no sign-in screen is shot; set WALK_AS" >&2
  # Y-743: the walk presses the channel switch, and the host's /etc/yantra is root's and has no channel file.
  # The namespace gets a copy of its own: the switch writes there, and the host files show through unchanged.
  rm -rf "$dir/etc-yantra" && mkdir -p "$dir/etc-yantra"
  echo stable >"$dir/etc-yantra/channel"
  rm -rf "$dir/run" && mkdir -p "$dir/run"
  # Y-757: the session screen needs a workspace, and the owner's fleet may hold none. The namespace gets a copy
  # of the owner's workspaces, so the one the walk adds is the walk's own and never reaches the host.
  ws=${XDG_CONFIG_HOME:-$HOME/.config}/yantra/workspaces
  rm -rf "$dir/workspaces" && mkdir -p "$dir/workspaces"
  cp "$ws"/*.toml "$dir/workspaces/" 2>/dev/null || true
  own=
  if session_changed "$wt" && [ -d "$ws" ] && [ -z "$(ls "$dir/workspaces")" ]; then
    # gate.sh keeps a clone of this repository on the gate host, so the workspace names a real machine and a real repository.
    gate=${GATE_HOSTS:-yantra-box}
    gate=${gate%% *}
    if repo=$(ssh -o BatchMode=yes -o ConnectTimeout=10 "$gate" 'git -C ~/yantra-gate/yantra rev-parse --show-toplevel' 2>/dev/null); then
      printf 'machine = "%s"\nrepo = "%s"\n' "$gate" "$repo" >"$dir/workspaces/walk.toml"
      own=1
    else
      echo "walk: $gate has no clone at ~/yantra-gate/yantra, so the walk has no workspace of its own" >&2
    fi
  fi
  # Y-754: the laptop holds no workspace, so `/` drew the checklist and no walk showed a Needs-you row.
  # A file that does not load is such a row and reaches no machine. The host's directory shows through unchanged.
  changed=$(git -C "$wt" diff --name-only origin/main...HEAD)
  if grep -q '^web/src/screens/dashboard/' <<<"$changed"; then
    if [ -d "$ws" ]; then
      cp -rL "$ws"/. "$dir/workspaces"/
      printf 'machine = ""\nrepo = "/walk"\n' >"$dir/workspaces/walk-shows-a-long-needs-you-title.toml"
    else
      echo "walk: $ws does not exist, so the walk adds no Needs-you row" >&2
    fi
  fi
  # Y-755: Fleet draws Stop only beside a running agent, and the dashboard draws Kill only on a session that no
  # workspace claims. This is the workspace file; the walk starts its agent below, when the daemon answers.
  if grep -qE '^web/src/screens/(fleet|dashboard)/' <<<"$changed" || terminal_changed "$wt"; then
    # A session that an interrupted walk left makes Start attach, and then no agent runs in it.
    if ssh -o BatchMode=yes -o ConnectTimeout=10 "$mac" "$(walk_tmux) kill-session -t walk-running 2>/dev/null; mkdir -p $walk_repo" 2>/dev/null; then
      mkdir -p "$dir/workspaces"
      printf 'machine = "%s"\nrepo = "%s"\n' "${mac#*@}" "$walk_repo" >"$dir/workspaces/walk-running.toml"
    else
      echo "walk: the Mac is unreachable, so Fleet shows no running workspace and no unclaimed session" >&2
    fi
  fi
  # shellcheck disable=SC2016
  setsid pasta --config-net -T none -U none -t "127.0.0.1/$port:7718" -t "127.0.0.1/$signin:7719" -- unshare --mount bash -c '
    set -eu
    for a in $(tailscale ip) $6; do
      case $a in *:*) ip -6 addr add "$a/128" dev lo ;; *) ip addr add "$a/32" dev lo ;; esac
    done
    mount --bind "$1/etc-ssh" /etc/ssh
    for f in /etc/yantra/*; do
      [ -f "$f" ] || continue
      touch "$1/etc-yantra/${f##*/}"
      mount --bind "$f" "$1/etc-yantra/${f##*/}"
    done
    mount --rbind "$1/etc-yantra" /etc/yantra
    [ ! -d "$8" ] || mount --bind "$1/workspaces" "$8"
    exec unshare --user --map-user="$2" --map-group="$3" bash -c "
      python3 $7/walk-proxy.py 7718 $1/run/yantrad.sock &
      [ -z \"$6\" ] || python3 $7/walk-proxy.py 7719 $4:7717 $6 &
      RUNTIME_DIRECTORY=$1/run YANTRA_WEB=$5/web/dist exec $5/target/debug/yantrad"' _ "$dir" "$(id -u)" "$(id -g)" "$v4" "$wt" "$as" "$here" "$ws" \
    >"$dir/daemon.log" 2>&1 </dev/null &
  echo $! >"$dir/daemon.pid"
  for _ in $(seq 60); do
    curl -sf "http://127.0.0.1:$port/healthz" >/dev/null || { sleep 1; continue; }
    # Y-755: the walk presses Start as the dashboard does, so the running agent is one that Yantra launched.
    # Start also has launchd start the Mac's tmux server when none runs, so the unclaimed session comes after it.
    if [ -f "$dir/workspaces/walk-running.toml" ]; then
      said=$(curl -s --max-time 120 -X POST -H 'content-type: application/json' -d '{"agent":"claude"}' \
        "http://127.0.0.1:$port/api/workspaces/walk-running/up") || said="no answer: curl exit $?"
      grep -q '"launched":true' <<<"$said" || echo "walk: Start launched no agent in walk-running, so no page shows Stop: $said" >&2
      ssh -o BatchMode=yes -o ConnectTimeout=10 "$mac" "$(walk_tmux) has-session -t walk-unclaimed 2>/dev/null || $(walk_tmux) new-session -d -s walk-unclaimed -c /tmp" 2>/dev/null ||
        echo "walk: the Mac opened no unclaimed session, so the dashboard shows no Kill" >&2
    fi
    # Y-740: the first readiness sweep runs before the tailnet is read and asks no machine, so a walk shot then
    # drew every card as "not checked". The next sweep landed 96 s after the start on 2026-11-12.
    for _ in $(seq 180); do
      grep -q '"checks":\[{' <<<"$(curl -sf "http://127.0.0.1:$port/api/readiness")" && break
      sleep 1
    done
    # Y-755: the agent reads as running one look after Claude Code lists it, and a look comes each 30 s.
    # The sidebar and Fleet read "Sessions have not been read yet" until a session sweep returns.
    if [ -f "$dir/workspaces/walk-running.toml" ]; then
      for _ in $(seq 120); do
        grep -q '"state":"running"' <<<"$(curl -sf "http://127.0.0.1:$port/api/workspaces/walk-running/status")" &&
          grep -q 'walk-unclaimed' <<<"$(curl -sf "http://127.0.0.1:$port/api/sessions")" && break
        sleep 1
      done
      grep -q '"state":"running"' <<<"$(curl -sf "http://127.0.0.1:$port/api/workspaces/walk-running/status")" ||
        echo "walk: walk-running does not read as running, so no page shows Stop; see /api/workspaces/walk-running/status" >&2
    fi
    # Y-856: an empty Chat shows no bubble, no prose and no tool line. Only the walk's own workspace gets the turn.
    if [ -n "$own" ]; then
      node "$here/walk-turn.mjs" "http://127.0.0.1:$port" walk \
        'Read Cargo.toml with the Read tool. Then say in two sentences which crates this workspace builds. Change no file.' \
        >"$dir/thread" || echo "walk: the Chat turn did not complete, so the thread's screen may hold no answer" >&2
    fi
    echo "http://127.0.0.1:$port"
    exit 0
  done
  echo "walk: yantrad did not answer on $port; see $dir/daemon.log" >&2
  tail -20 "$dir/daemon.log" >&2
  "$0" down "$wt"
  exit 1
  ;;

shoot)
  wt=$(realpath "$1") dir="$(realpath "$1")/.walk"
  shift
  [ $# -gt 0 ] || { echo "walk: name at least one route" >&2; exit 1; }
  # Y-770: the walker knows no session name, so a branch that changes the terminal was walked without one.
  if session_changed "$wt"; then
    live=$(curl -sf "http://127.0.0.1:$port/api/sessions" | python3 -c '
import json, sys
from urllib.parse import quote
live = [(m["machine"], s["name"]) for m in json.load(sys.stdin).get("data") or [] for s in m.get("sessions") or []]
if live: print("/m/%s/s/%s" % tuple(quote(part, safe="") for part in live[0]))' 2>/dev/null) || live=
    if [ -n "$live" ]; then
      for route in "$live" "$live@dark"; do
        case " $* " in *" $route "*) ;; *) set -- "$@" "$route" ;; esac
      done
    else
      echo "walk: the fleet has no live session, so no terminal is shot" >&2
    fi
    # Y-757: the header, the thread picker and the git action are on the workspace's own screen.
    work=$(curl -sf "http://127.0.0.1:$port/api/workspaces" | python3 -c '
import json, sys
from urllib.parse import quote
names = [w["name"] for w in json.load(sys.stdin).get("data") or [] if w.get("loaded") == "yes"]
if names: print("/w/" + quote(names[0], safe=""))' 2>/dev/null) || work=
    if [ -n "$work" ]; then
      case " $* " in *" $work "*) ;; *) set -- "$@" "$work" ;; esac
    else
      echo "walk: the fleet has no workspace, so no session screen is shot" >&2
    fi
  fi
  # Y-856: the turn that `up` ran is shot on its thread's own screen.
  [ ! -s "$dir/thread" ] || set -- "$@" "/w/walk?thread=$(head -1 "$dir/thread")"
  # Y-755: the session header holds the third Stop, so its page is shot beside Fleet and the dashboard.
  if [ -f "$dir/workspaces/walk-running.toml" ]; then
    also=(/w/walk-running /w/walk-running@dark)
    terminal_changed "$wt" && also+=("/m/${mac#*@}/s/walk-running")
    for route in "${also[@]}"; do
      case " $* " in *" $route "*) ;; *) set -- "$@" "$route" ;; esac
    done
  fi
  rm -rf "$dir/shots" && mkdir -p "$dir/shots"
  image=$(grep -m1 -oE 'mcr.microsoft.com/playwright:v[0-9.]+-noble' "$wt/.github/workflows/web.yml")
  nm=$(readlink -f "$wt/web/node_modules")
  shown=
  curl -sf "http://127.0.0.1:$signin/healthz" >/dev/null && shown="http://127.0.0.1:$signin"
  podman run --rm --network=host -v "$wt:/work" -v "$nm:$nm" -v "$here/walk.mjs:/walk.mjs:ro" -e "WALK_SIGNIN=$shown" \
    -w /work/web "$image" node /walk.mjs "http://127.0.0.1:$port" /work/.walk/shots "$@"
  ls "$dir"/shots/*.png "$dir"/shots/*.txt
  ;;

down)
  dir="$(realpath "$1")/.walk"
  [ -f "$dir/daemon.pid" ] || exit 0
  # Y-856: the thread of the walk's turn goes, with its worktree and its branch on the gate host.
  if [ -s "$dir/thread" ]; then
    thread=$(head -1 "$dir/thread")
    curl -sf --max-time 60 -X DELETE "http://127.0.0.1:$port/api/workspaces/walk/threads/$thread" >/dev/null ||
      echo "walk: the daemon did not remove the Chat thread $thread of the workspace walk; it stays on the gate host" >&2
  fi
  rm -f "$dir/thread"
  kill -TERM -- "-$(cat "$dir/daemon.pid")" 2>/dev/null || true
  for s in walk-running walk-unclaimed; do
    ssh -o BatchMode=yes -o ConnectTimeout=10 "$mac" "$(walk_tmux) kill-session -t $s" 2>/dev/null || true
  done
  rm -f "$dir/daemon.pid"
  ;;

mac)
  wt=$(realpath "$1") dir="$(realpath "$1")/.walk"
  mkdir -p "$dir"
  host=${mac#*@}
  ssh -o BatchMode=yes -o ConnectTimeout=10 "$mac" true || { echo "walk: $mac is unreachable" >&2; exit 2; }
  # These two end every tmux session on the Mac, and the owner may be working there.
  set +e
  (cd "$wt" && just test-mac "$mac" \
    --skip a_session_starts_on_the_mac_after_tmux_kill_server \
    --skip the_agents_hooks_find_their_commands_on_the_mac) >"$dir/test-mac.log" 2>&1
  code=$?
  set -e
  { [ $code -eq 0 ] && echo "pass" || echo "fail"; grep -E '^test result|^test .* (ok|FAILED|ignored)' "$dir/test-mac.log"; } >"$dir/test-mac.txt"
  sed -i "1s/^/$host: /" "$dir/test-mac.txt"
  cat "$dir/test-mac.txt"
  exit $code
  ;;

publish)
  wt=$(realpath "$1") dir="$(realpath "$1")/.walk" pr=$2
  repo=$(gh repo view --json nameWithOwner -q .nameWithOwner)
  head=$(git -C "$wt" rev-parse HEAD)
  branch=$(git -C "$wt" rev-parse --abbrev-ref HEAD)
  shots=("$dir"/shots/*.png)
  [ -e "${shots[0]}" ] || { echo "walk: no screenshots in $dir/shots" >&2; exit 1; }
  # A branch of its own, so the images never enter main's history.
  parent=$(git -C "$wt" ls-remote origin refs/heads/walks | cut -f1)
  [ -z "$parent" ] || git -C "$wt" fetch -q origin walks
  index=$(mktemp)
  trap 'rm -f "$index"' EXIT
  export GIT_INDEX_FILE=$index
  if [ -n "$parent" ]; then git -C "$wt" read-tree "$parent"; else git -C "$wt" read-tree --empty; fi
  for f in "${shots[@]}"; do
    git -C "$wt" update-index --add --cacheinfo "100644,$(git -C "$wt" hash-object -w "$f"),$branch/${head:0:12}/$(basename "$f")"
  done
  commit=$(git -C "$wt" commit-tree "$(git -C "$wt" write-tree)" ${parent:+-p "$parent"} -m "Walk for #$pr at ${head:0:12}")
  unset GIT_INDEX_FILE
  git -C "$wt" push -q origin "$commit:refs/heads/walks"
  raw="https://raw.githubusercontent.com/$repo/$commit/$branch/${head:0:12}"
  {
    echo "$marker"
    echo "## Walk at ${head:0:12}"
    echo
    echo "The branch's \`yantrad\` and dashboard against the real fleet: WebKit at 390 px, Chromium at 1440 px. \`sign-in\` is the owner's phone with no cookie."
    if [ -f "$dir/test-mac.txt" ]; then
      echo
      echo "\`just test-mac\`: $(head -1 "$dir/test-mac.txt")"
      head -1 "$dir/test-mac.txt" | grep -q ': pass$' && echo '<!-- yantra-test-mac: pass -->'
    fi
    echo
    echo "| Screen | Phone, WebKit | Desktop, Chromium |"
    echo "| --- | --- | --- |"
    for f in "$dir"/shots/*-desktop-chromium.png; do
      screen=$(basename "$f" -desktop-chromium.png)
      phone=
      for p in "$dir/shots/$screen"-phone-webkit-*.png; do phone+="<img src=\"$raw/$(basename "$p")\" width=\"160\"> "; done
      echo "| \`$screen\` | $phone| <img src=\"$raw/$screen-desktop-chromium.png\" width=\"480\"> |"
    done
  } >"$dir/comment.md"
  gh pr comment "$pr" --body-file "$dir/comment.md"
  ;;

guard)
  pr=$1
  need=$(kinds "$(gh pr diff "$pr" --name-only)")
  [ -n "$need" ] || exit 0
  bodies=$(gh pr view "$pr" --json comments -q '.comments[].body')
  grep -qF "$marker" <<<"$bodies" || { echo "walk-guard: PR $pr changes a ${need//$'\n'/ and } path and has no walk screenshots" >&2; exit 1; }
  if grep -qx machine <<<"$need"; then
    grep -qF '<!-- yantra-test-mac: pass -->' <<<"$bodies" || { echo "walk-guard: PR $pr changes a machine path and has no passing test-mac run" >&2; exit 1; }
  fi
  ;;

*)
  echo "walk: unknown command $cmd" >&2
  exit 1
  ;;
esac
