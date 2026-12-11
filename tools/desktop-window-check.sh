#!/usr/bin/env bash
# The desktop app's window and tray against real display servers: closing it while it keeps playing, a
# later launch and MPRIS's Raise and Quit bringing it back, the tray icon's clicks, menu and watcher, and a
# later launch's activation token. On X11 in Xvfb, and on Wayland in a headless sway, each on a private
# session bus, data folder and runtime folder, and on the silent output, so the owner's desktop, bus and
# sound card stay free. What it checks is the system's glue around the window; what the app decides is
# tested in Rust.
#   tools/desktop-window-check.sh [x11|wayland]...    (both by default; run inside `nix develop`)
#   NORI_DESKTOP=path/to/nori-desktop (default: the debug build)
# Needs Xvfb, xdotool, sway, swaymsg, busctl, dbus-run-session and python3. Exits non-zero on any failure.
set -uo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
nori() { "${NORI_DESKTOP:-$here/../target/debug/nori-desktop}" --silent-output "$@"; }
export here
work=$(mktemp -d "${TMPDIR:-/tmp}/nori-window.XXXX")
trap 'rm -rf "$work"' EXIT
pass=0; fail=0

wait_until() { # wait_until <seconds> <command...>
  local end=$(( $(date +%s) + $1 )); shift
  until "$@"; do [ "$(date +%s)" -ge "$end" ] && return 1; sleep 0.1; done
}

check() { # check <name> <command...>
  local name="$1"; shift
  if "$@"; then echo "  PASS  $name"; pass=$((pass+1)); else echo "  FAIL  $name"; fail=$((fail+1)); return 1; fi
}

# A data folder whose settings say `closeKeepsPlaying` and `trayIcon` (true or false).
data() {
  local dir="$work/data-$1-$2-$RANDOM"; mkdir -p "$dir"
  python3 - "$dir/nori.db" "$1" "$2" <<'EOF'
import sqlite3, sys
db = sqlite3.connect(sys.argv[1])
db.execute("create table if not exists settings(key text primary key, value text not null) without rowid")
for key, on in (("closeKeepsPlaying", sys.argv[2]), ("trayIcon", sys.argv[3])):
    db.execute("insert or replace into settings values(?, ?)", (key, '{"b":%s}' % on))
db.commit()
EOF
  echo "$dir"
}

alive() { kill -0 "$1" 2>/dev/null; }
gone() { ! kill -0 "$1" 2>/dev/null; }
mpris() { busctl --user list --no-legend 2>/dev/null | grep -o "org.mpris.MediaPlayer2.com.norifm.nori[^ ]*" | head -1; }
mpris_call() { busctl --user call "$(mpris)" /org/mpris/MediaPlayer2 org.mpris.MediaPlayer2 "$1" >/dev/null; }
# The tray item's bus name, from the watcher where there is one, else from whoever serves it.
tray() {
  local u
  for u in $(busctl --user list --unique --no-legend 2>/dev/null | awk '{print $1}'); do
    busctl --user get-property "$u" /StatusNotifierItem org.kde.StatusNotifierItem Id >/dev/null 2>&1 && { echo "$u"; return 0; }
  done
  return 1
}
tray_call() { local t; t=$(tray) && busctl --user call "$t" "$@" >/dev/null; }

x11() {
  echo "== X11"
  Xvfb :97 -screen 0 1600x1000x24 >/dev/null 2>&1 & local xvfb=$!
  export DISPLAY=:97; unset WAYLAND_DISPLAY
  wait_until 10 xdpyinfo >/dev/null 2>&1
  dbus-run-session -- bash -c "$(declare -f nori wait_until check data alive gone mpris mpris_call tray tray_call x11_steps); x11_steps" 2>&1
  local code=$?
  kill $xvfb
  return $code
}

x11_steps() {
  window() { xdotool search --classname nori 2>/dev/null | head -1; }
  shown() { [ -n "$(xdotool search --onlyvisible --classname nori 2>/dev/null)" ]; }
  hidden() { [ -n "$(window)" ] && ! shown; }
  # nori draws the title bar: its close button is the top right corner's.
  close() { local w; w=$(window); eval "$(xdotool getwindowgeometry --shell "$w")"; xdotool mousemove $((X + WIDTH - 18)) $((Y + 24)) click 1; }
  launch() { nori --data "$1" >>"$1/out.log" 2>&1 & app=$!; wait_until 60 shown; }

  check "a launch shows the window" launch "$(data false false)" || return 1
  close
  check "closing quits by default" wait_until 20 gone $app

  local dir; dir=$(data true true)
  launch "$dir" || return 1
  close
  check "closing hides the window" wait_until 10 hidden
  check "  and nori runs on" alive $app
  nori --data "$dir" >>"$dir/out.log" 2>&1
  check "a later launch shows it" wait_until 10 shown
  close; wait_until 10 hidden
  mpris_call Raise
  check "MPRIS Raise shows it" wait_until 10 shown
  xdotool windowfocus --sync "$(window)"
  tray_call /StatusNotifierItem org.kde.StatusNotifierItem Activate ii 0 0
  check "the tray's click hides the window in front" wait_until 10 hidden
  tray_call /StatusNotifierItem org.kde.StatusNotifierItem Activate ii 0 0
  check "  and shows it again" wait_until 10 shown
  tray_call /MenuBar com.canonical.dbusmenu Event isvu 7 clicked i 0 0
  check "the tray's Quit quits" wait_until 20 gone $app

  launch "$dir" || return 1
  mpris_call Quit
  check "MPRIS Quit quits" wait_until 20 gone $app

  launch "$dir" || return 1
  xdotool windowfocus --sync "$(window)" key ctrl+q
  check "Ctrl+Q quits" wait_until 20 gone $app
  return $fail
}

wayland() {
  echo "== Wayland"
  local run; run=$(mktemp -d "${TMPDIR:-/tmp}/nwl.XXXX"); chmod 700 "$run"
  printf 'output HEADLESS-1 resolution 1600x1000\nfocus_on_window_activation focus\nbar {\n  tray_output *\n}\n' >"$run/sway.conf"
  XDG_RUNTIME_DIR=$run WLR_BACKENDS=headless WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 \
    dbus-run-session -- bash -c "$(declare -f nori wait_until check data alive gone mpris mpris_call tray tray_call wayland_steps); wayland_steps" 2>&1
  local code=$?
  rm -rf "$run"
  return $code
}

wayland_steps() {
  unset DISPLAY
  sway -c "$XDG_RUNTIME_DIR/sway.conf" >"$XDG_RUNTIME_DIR/sway.log" 2>&1 & local sway=$!
  ipc() { ls "$XDG_RUNTIME_DIR"/sway-ipc.* >/dev/null 2>&1; }
  wait_until 10 ipc
  export SWAYSOCK; SWAYSOCK=$(ls "$XDG_RUNTIME_DIR"/sway-ipc.* | head -1)
  export WAYLAND_DISPLAY; WAYLAND_DISPLAY=$(basename "$(ls "$XDG_RUNTIME_DIR"/wayland-? | head -1)")
  # Each window: its sway id, app id and whether it has the focus.
  windows() {
    swaymsg -t get_tree | python3 -c '
import json, sys
def walk(n):
    if n.get("type") in ("con", "floating_con") and n.get("pid"):
        yield n
    for k in n.get("nodes", []) + n.get("floating_nodes", []):
        yield from walk(k)
for v in walk(json.load(sys.stdin)):
    print(v["id"], v.get("app_id"), v.get("focused"))'
  }
  count() { [ "$(windows | wc -l)" = "$1" ]; }
  focused() { windows | grep -q "^$1 com.norifm.nori True$"; }
  registered() { busctl --user get-property org.kde.StatusNotifierWatcher /StatusNotifierWatcher org.kde.StatusNotifierWatcher RegisteredStatusNotifierItems 2>/dev/null | grep -q StatusNotifierItem; }

  local dir; dir=$(data true true)
  nori --data "$dir" >>"$dir/out.log" 2>&1 & local app=$!
  check "a launch maps the window" wait_until 60 count 1 || return 1
  local first; first=$(windows | awk '{print $1}')
  swaymsg "[con_id=$first] kill" >/dev/null
  check "closing unmaps the window" wait_until 10 count 0
  check "  and nori runs on" alive $app
  nori --data "$dir" >>"$dir/out.log" 2>&1
  check "a later launch maps it again, with its app id" wait_until 10 bash -c "$(declare -f windows); windows | grep -q ' com.norifm.nori True$'"
  check "the tray is registered with the watcher" wait_until 10 registered
  pkill -x swaybar; swaymsg reload >/dev/null
  check "  and with a watcher that starts later" wait_until 10 registered

  # Another app on another folder takes the focus; a launch that sway gives a token brings nori forward.
  local other; other=$(data false false)
  nori --data "$other" >>"$other/out.log" 2>&1 & local second=$!
  wait_until 60 count 2
  local mine; mine=$(windows | awk '$2 == "com.norifm.nori" {print $1}' | head -1)
  swaymsg exec "${NORI_DESKTOP:-$here/../target/debug/nori-desktop} --silent-output --data $dir" >/dev/null
  check "a later launch's token brings the window forward" wait_until 15 focused "$mine"
  kill $second; wait $second 2>/dev/null

  mpris_call Quit
  check "MPRIS Quit quits" wait_until 20 gone $app
  kill $sway
  return $fail
}

export work
modes=("$@"); [ ${#modes[@]} -eq 0 ] && modes=(x11 wayland)
failed=0
for mode in "${modes[@]}"; do
  case "$mode" in
    x11) x11 || failed=1 ;;
    wayland) wayland || failed=1 ;;
    *) echo "unknown mode $mode: x11 or wayland" >&2; exit 2 ;;
  esac
done
exit $failed
