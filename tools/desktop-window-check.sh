#!/usr/bin/env bash
# The desktop window, tray, MPRIS and playback in a private Xvfb or headless sway session, and on Wayland
# touchpad flings.
#   tools/desktop-window-check.sh [x11|wayland]...    (both by default, inside nix develop)
#   NORI_DESKTOP=path/to/nori-desktop (default: the debug build, needs --features test-control)
# Needs Xvfb, xdotool, sway, swaymsg, swaybar, busctl, dbus-run-session and python3.
# wait_until calls its condition by name.
# shellcheck disable=SC2329
set -euo pipefail

wait_until() { poll_condition until "$@"; }
holds_for() { poll_condition while "$@"; }

poll_condition() { # poll_condition <until|while> <seconds> <command...>
  local mode=$1 end=$(( $(date +%s) + $2 )); shift 2
  while true; do
    if "$@"; then
      [[ $mode == until ]] && return 0
    elif [[ $mode == while ]]; then
      return 1
    fi
    if [ "$(date +%s)" -ge "$end" ]; then [[ $mode == while ]]; return; fi
    sleep 0.1
  done
}

check() { # check <name> <command...>
  local name="$1"; shift
  if "$@"; then echo "  PASS  $name"; else echo "  FAIL  $name" >&2; return 1; fi
}

cleanup() {
  local pid
  for pid in $(jobs -pr); do kill "$pid" 2>/dev/null || true; done
  wait
}

session() {
  trap cleanup EXIT
  trap 'exit 1' INT TERM HUP
  local nori=("${NORI_DESKTOP:-$here/../target/debug/nori-desktop}" --silent-output)
  dir=$(data true true)
  export dir
  "$1"
}

data() {
  local dir
  dir=$(mktemp -d "$work/data.XXXXXX")
  python3 - "$dir/nori.db" "$1" "$2" <<'EOF'
import sqlite3, sys
db = sqlite3.connect(sys.argv[1])
db.execute("create table settings(key text primary key, kind text not null, data any not null) without rowid, strict")
for key, on in (("closeKeepsPlaying", sys.argv[2]), ("trayIcon", sys.argv[3]),
                ("thirdPartyLookups", "false"), ("updateCheck", "false"), ("remoteControl", "false")):
    db.execute("insert into settings(key, kind, data) values(?, 'b', ?)", (key, on == "true"))
db.commit()
EOF
  echo "$dir"
}

launch() {
  "${nori[@]}" --data "$1" "${@:2}" >>"$1/out.log" 2>&1 &
  app=$!
  mpris=org.mpris.MediaPlayer2.fm.nori.nori.instance$app
}

gone() { ! kill -0 "$1" 2>/dev/null; }
quit_cleanly() { wait_until 20 gone "$app" && wait "$app"; }
relaunch() {
  "${nori[@]}" --data "$dir" >>"$dir/out.log" 2>&1 & local pid=$!
  wait_until 15 gone "$pid" && wait "$pid"
}

bus() { busctl --address="$DBUS_SESSION_BUS_ADDRESS" "$@"; }
mpris_call() { bus call "$mpris" /org/mpris/MediaPlayer2 org.mpris.MediaPlayer2 "$1" >/dev/null; }
player() { bus get-property "$mpris" /org/mpris/MediaPlayer2 org.mpris.MediaPlayer2.Player "$1"; }
status() { [[ $(player PlaybackStatus) == "s \"$1\"" ]]; }
position() { player Position | awk '$1 == "x" { print $2 }'; }
advanced() { local now; now=$(position) && (( now >= $1 + 500000 )); }

# The tray has its own connection, even without a watcher on X11.
find_tray() {
  local name
  for name in $(bus list --unique --no-legend | awk -v pid="$app" '$2 == pid { print $1 }'); do
    if bus get-property "$name" /StatusNotifierItem org.kde.StatusNotifierItem Id >/dev/null 2>&1; then
      tray=$name
      return 0
    fi
  done
  return 1
}
menu() { bus call "$tray" /MenuBar com.canonical.dbusmenu Event isvu "$1" clicked i 0 0; }

tray_label() {
  local label
  find_tray && label=$(bus call "$tray" /MenuBar com.canonical.dbusmenu GetProperty is 7 label) &&
    [[ $label == "v s \"$1\"" ]]
}

start_player() {
  python3 "$here/desktop-window-fixture.py" "$work" >"$work/fixture.log" 2>&1 &
  wait_until 10 test -s "$work/url"
  launch "$dir" --url "$(<"$work/url")" --user test --password test --control-socket "$work/control"
  check "the profile opens" wait_until 60 test -e "$work/ready"
  python3 "$here/desktop-app.py" --socket "$work/control" play_album window >/dev/null
  check "the fixture plays" wait_until 15 status Playing
  check "the tray is available" wait_until 10 find_tray
}

ctl() { python3 "$here/desktop-app.py" --socket "$work/control" "$@"; }
state() { ctl state | python3 -c 'import json, sys; s = json.load(sys.stdin); print(*(s[k] for k in sys.argv[1:]))' "$@"; }
view_is() { [[ $(state view) == "$1" ]]; }
albums_shown() { [[ $(state view albums) == "Albums $1" ]]; }
search_ready() { [[ $(state view search_query search_busy albums) == "Search window False 1" ]]; }
picked() { [[ $(state view section chosen) == "$1 $2 0" ]]; }

# The shortcuts from the window's own keys, which reach the app through the compositor rather than Slint: a
# section and Search with Ctrl, Ctrl+1 from the search field, a key typed alone, and Space.
shortcuts() {
  xdotool windowfocus --sync "$(window)" key ctrl+3
  check "Ctrl+3 opens Albums" wait_until 10 view_is Albums
  # On Albums, Ctrl+F finds in it first; from its field, it searches.
  xdotool key ctrl+f ctrl+f
  check "Ctrl+F twice opens Search from Albums" wait_until 10 view_is Search
  xdotool type nori
  xdotool key ctrl+1
  check "Ctrl+1 goes Home from the search field" wait_until 10 view_is Home
  xdotool key 4
  check "4 opens Artists" wait_until 10 view_is Artists
  xdotool key bracketright
  check "] opens the next section, Songs" wait_until 10 view_is Songs
  xdotool key bracketleft
  check "[ the one before" wait_until 10 view_is Artists
  # Back retraces every view gone to, not only pages, and Forward returns.
  xdotool key BackSpace
  check "Backspace returns to the view before, Songs" wait_until 10 view_is Songs
  xdotool key BackSpace BackSpace
  check "  and on back to Home" wait_until 10 view_is Home
  xdotool key alt+Right
  check "Alt+Right goes forward to Artists" wait_until 10 view_is Artists
  xdotool key space
  check "Space pauses" wait_until 10 status Paused
  xdotool key space
  check "  and plays again" wait_until 10 status Playing
  # Wait for the results before pressing Down once. The fixture has Album 0 through Album 299.
  xdotool key ctrl+3
  check "Ctrl+3 opens Albums again" wait_until 10 view_is Albums
  xdotool key slash
  xdotool type 'Album 1'
  check "/ finds Album 1, 10–19 and 100–199" wait_until 10 albums_shown 111
  xdotool key Down
  check "Down chooses the first match" wait_until 10 picked Albums 0
  xdotool key Return
  check "  where Enter opens the album" wait_until 10 view_is Page
  xdotool key ctrl+f
  check "Ctrl+F opens Search from a page" wait_until 10 view_is Search
  xdotool key ctrl+a
  xdotool type window
  check "Search finds the fixture album" wait_until 10 search_ready
  xdotool key Down
  check "Down chooses the top result" wait_until 10 picked Search 0
  xdotool key Down
  check "  then the song" wait_until 10 picked Search 1
  xdotool key Down
  check "  then the album" wait_until 10 picked Search 2
  xdotool key Return
  check "  where Enter opens one" wait_until 10 view_is Page
  xdotool key BackSpace
  check "Backspace from the album returns to what search found, the album chosen still" wait_until 10 picked Search 2
  # The keys stay with the page, not the search field: 1 goes Home rather than being typed.
  xdotool key 1
  check "  where the keys go on from it" wait_until 10 view_is Home
}

hidden_playback() {
  local before
  before=$(position)
  check "MPRIS Position advances while hidden" wait_until 10 advanced "$before"
  menu 3
  check "the tray pauses playback" wait_until 10 status Paused
  before=$(position)
  menu 3
  check "the tray resumes playback" wait_until 10 status Playing
  check "MPRIS Position advances again" wait_until 10 advanced "$before"
}

x11() {
  Xvfb -displayfd 3 -screen 0 1600x1000x24 -nolisten tcp 3>"$work/display" >"$work/xvfb.log" 2>&1 &
  wait_until 10 test -s "$work/display"
  local number
  read -r number <"$work/display"
  export DISPLAY=":$number"
  window() { xdotool search --limit 1 --classname nori 2>/dev/null; }
  shown() { xdotool search --onlyvisible --classname nori >/dev/null 2>&1; }
  hidden() { window >/dev/null && ! shown; }
  # nori draws its close button in the top right corner.
  close() {
    local w
    w=$(window)
    eval "$(xdotool getwindowgeometry --shell "$w")"
    xdotool mousemove $((X + WIDTH - 18)) $((Y + 24)) click 1
  }
  click_tray() { bus call "$tray" /StatusNotifierItem org.kde.StatusNotifierItem Activate ii 0 0; }

  local first
  first=$(data false false)
  launch "$first"
  check "a launch shows the window" wait_until 60 shown
  close
  check "closing quits by default" quit_cleanly

  start_player
  wait_until 60 shown
  shortcuts
  python3 "$here/desktop-app.py" --socket "$work/control" language 2 >/dev/null
  check "the tray switches to Spanish" wait_until 10 tray_label Salir
  python3 "$here/desktop-app.py" --socket "$work/control" language 1 >/dev/null
  check "the tray switches back to English" wait_until 10 tray_label Quit
  close
  check "closing hides the window" wait_until 10 hidden
  hidden_playback
  check "the tray controls leave the window hidden" hidden
  relaunch
  check "a later launch shows it" wait_until 10 shown
  close
  wait_until 10 hidden
  mpris_call Raise
  check "MPRIS Raise shows it" wait_until 10 shown
  xdotool windowfocus --sync "$(window)"
  click_tray
  check "the tray's click hides the window in front" wait_until 10 hidden
  click_tray
  check "  and shows it again" wait_until 10 shown
  menu 7
  check "the tray's Quit quits" quit_cleanly

  launch "$dir"
  wait_until 60 shown
  mpris_call Quit
  check "MPRIS Quit quits" quit_cleanly

  launch "$dir"
  wait_until 60 shown
  xdotool windowfocus --sync "$(window)" key ctrl+q
  check "Ctrl+Q quits" quit_cleanly
}

# Swipes on the Albums page with a touchpad on the seat, as a laptop has (touchpad-swipe.py).
touchpad_flings() {
  local before last='' stable=0
  python3 "$here/touchpad-swipe.py" stay >>"$work/swipe.log" 2>&1 &
  swipe() { python3 "$here/touchpad-swipe.py" swipe "$@" >>"$work/swipe.log" 2>&1; }
  travel() {
    local now
    now=$(state scroll) && python3 -c '
import sys
start, end, lower, upper = map(float, sys.argv[1:])
sys.exit(not lower < end - start < upper)' "$before" "$now" "$1" "${2:-inf}"
  }
  stopped() {
    local now
    now=$(state scroll) || return 1
    if [[ $now != "$last" ]]; then last=$now; stable=0; fi
    (( ++stable >= 3 ))
  }
  ctl open albums >/dev/null
  check "the Albums page is ready to scroll" wait_until 20 albums_shown 300
  # At scale 1, ten 30 px finger frames move the page 750 px, less the drag threshold.
  before=$(state scroll)
  swipe 10 30 --rest 200
  check "a touchpad swipe scrolls the page with the fingers" wait_until 5 travel 650 850
  wait_until 5 stopped
  # Measure from before the gesture. A busy client may handle several frames before the next read.
  before=$last
  swipe 10 30
  check "it glides on once the fingers lift" wait_until 2 travel 1050
  wait_until 10 stopped
  before=$last
  swipe 10 30 --rest 200
  check "the final swipe moves the list" wait_until 5 travel 650 850
  check "fingers that stop before they lift leave it still" holds_for 2 travel 650 850
}

wayland() {
  # The launch started by Sway inherits the same binary and data folder.
  export desktop="${nori[0]}"
  # Start the bar ourselves so only our watcher is stopped and replaced.
  cat >"$work/sway.conf" <<'EOF'
output HEADLESS-1 resolution 1600x1000
focus_on_window_activation focus
bar window-test {
  swaybar_command true
  tray_output *
}
EOF
  WLR_BACKENDS=headless WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 \
    sway -c "$work/sway.conf" >"$work/sway.log" 2>&1 &
  sockets() {
    local ipc=("$work"/sway-ipc.*.sock) display=("$work"/wayland-*)
    [[ -S ${ipc[0]} && -S ${display[0]} ]] || return 1
    export SWAYSOCK="${ipc[0]}" WAYLAND_DISPLAY="${display[0]##*/}"
  }
  wait_until 10 sockets
  swayctl() { swaymsg -r -s "$SWAYSOCK" "$@"; }
  start_bar() { swaybar -s "$SWAYSOCK" -b window-test >>"$work/bar.log" 2>&1 & bar=$!; }
  watcher() {
    bus call org.freedesktop.DBus /org/freedesktop/DBus org.freedesktop.DBus GetNameOwner s org.kde.StatusNotifierWatcher 2>/dev/null
  }
  replaced() { local owner; owner=$(watcher) && [[ $owner != "$1" ]]; }
  registered() {
    local items
    items=$(bus get-property org.kde.StatusNotifierWatcher /StatusNotifierWatcher org.kde.StatusNotifierWatcher RegisteredStatusNotifierItems 2>/dev/null) &&
      [[ $items == *"$tray"* ]]
  }
  windows() {
    swayctl -t get_tree | python3 -c '
import json, sys
def walk(n):
    if n.get("type") in ("con", "floating_con") and n.get("pid"):
        print(n["id"], n["pid"], n.get("app_id"), n.get("focused"))
    for child in n.get("nodes", []) + n.get("floating_nodes", []):
        walk(child)
walk(json.load(sys.stdin))'
  }
  front() { windows | awk -v pid="$1" '$2 == pid && $3 == "fm.nori.nori" && $4 == "True" { print $1 }'; }
  focused() { local id; id=$(front "$1") && [[ -n $id && $id == "${2:-$id}" ]]; }
  unmapped() { local tree; tree=$(windows) && ! grep -Eq "^($1 |[0-9]+ $app )" <<<"$tree"; }

  start_bar
  start_player
  check "a launch maps the window" wait_until 60 focused "$app"
  touchpad_flings
  local first mine previous other second
  first=$(front "$app")
  swayctl "[con_id=$first] kill" >/dev/null
  check "closing unmaps the window" wait_until 10 unmapped "$first"
  hidden_playback
  check "the tray controls leave the window hidden" unmapped "$first"
  relaunch
  check "a later launch maps it again, with its app id" wait_until 10 focused "$app"
  mine=$(front "$app")
  check "the tray is registered with the watcher" wait_until 10 registered
  previous=$(watcher)
  kill "$bar"
  wait "$bar" || true
  start_bar
  check "a new watcher takes over" wait_until 10 replaced "$previous"
  check "the tray registers with the new watcher" wait_until 10 registered

  other=$(data false false)
  "${nori[@]}" --data "$other" >>"$other/out.log" 2>&1 & second=$!
  check "the second window takes focus" wait_until 60 focused "$second"
  # Sway expands the variables when it launches the second instance.
  # shellcheck disable=SC2016
  swayctl exec 'exec "$desktop" --silent-output --data "$dir"' >/dev/null
  check "a later launch's token brings the window forward" wait_until 15 focused "$app" "$mine"
  kill "$second"
  wait "$second" || true

  swayctl workspace 2 >/dev/null
  swayctl "[con_id=$mine] kill" >/dev/null
  check "closing on an inactive workspace unmaps the window" wait_until 10 unmapped "$mine"
  swayctl workspace 1 >/dev/null
  mpris_call Raise
  check "MPRIS Raise restores the window" wait_until 10 focused "$app"
  mpris_call Quit
  check "MPRIS Quit quits" quit_cleanly
}

# Each mode sources these functions inside its own session bus.
[[ ${BASH_SOURCE[0]} == "$0" ]] || return 0
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
export here
unset DISPLAY XAUTHORITY WAYLAND_DISPLAY WAYLAND_SOCKET SWAYSOCK I3SOCK XDG_ACTIVATION_TOKEN DESKTOP_STARTUP_ID
unset DBUS_SESSION_BUS_ADDRESS XDG_CONFIG_HOME XDG_CACHE_HOME XDG_DATA_HOME XDG_STATE_HOME
root=$(mktemp -d "${TMPDIR:-/tmp}/nori-window.XXXXXX")
trap 'rm -rf "$root"' EXIT
if (( $# == 0 )); then set -- x11 wayland; fi
failed=0
for mode in "$@"; do
  case "$mode" in
    x11|wayland) echo "== $mode" ;;
    *) echo "unknown mode $mode: x11 or wayland" >&2; exit 2 ;;
  esac
  work=$(mktemp -d "$root/$mode.XXXXXX")
  export work HOME="$work" XDG_RUNTIME_DIR="$work" XDG_SESSION_TYPE="$mode"
  if ! dbus-run-session -- bash -c 'source "$1"; session "$2"' _ "$0" "$mode"; then
    failed=1
    for log in "$work"/*.log "$work"/data.*/out.log "$work"/data.*/logs/nori-crash.log; do
      if [[ -s $log ]]; then tail -v -n 40 "$log" >&2; fi
    done
  fi
done
exit "$failed"
