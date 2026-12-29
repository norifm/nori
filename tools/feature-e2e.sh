#!/usr/bin/env bash
# The rest of the app where only a device can say: the screens' buttons and what they start, the
# notification's commands, downloads through media3 and its notifications, playing offline and the
# offline bridge as the network really goes, the mock DAC's track, and a device's sound on connect. The
# decisions behind them (stars, playlists, scrobbling, lyrics choice, mixes, what plays when the queue
# runs out, the DAC's modes, AutoEQ) are the core's and tested by cargo test against fake servers;
# docs/developers/testing.md lists what moved where. Checks that the server has to agree with ask the server's API.
#   tools/feature-e2e.sh [--only <section>,...] [--list]     NORI_E2E_SERVER=local for tools/dev-server.sh
#   (the real server's credentials come from ~/.music.pass: url, blank, user, password)
# Its many looks at the screen share one connection to the device (ui-dump.sh --session); 0 opens one for each.
export NORI_UI_SESSION=${NORI_UI_SESSION:-start}
source "$(dirname "$0")/e2e-lib.sh"
SECTIONS="plugins lyrics status-bar notification media-card long-pause paused-card album-page artist-shuffle bridge download-notification background-download downloads mobile-data no-internet car-art foryou restored-seals group-rating group-headers dac device-sound turn sheets queue-panel search switch-queue sync remote remote-closed jam unopened first-sign-in"
OPT_IN="lyrics-services scrobble download-albums youtube-music local-files offline-launch"
list_sections
if { want scrobble || want download-albums; } && [ "$NORI_E2E_SERVER" != local ]; then
  echo "the scrobble and download-albums checks require NORI_E2E_SERVER=local" >&2
  exit 2
fi
json() { python3 -c "import sys,json;d=json.load(sys.stdin)['subsonic-response'];print(eval('d$1',{'d':d}))" 2>/dev/null; }
# What the screen itself reports, read out of the accessibility tree rather than guessed at from a
# screenshot: a label to assert on, and a node to press where the UI says the button is.
ui() { "$here/ui-dump.sh"; }
pill() { ui | grep -oE 'text="(Play|Pause)"' | head -1 | cut -d'"' -f2; }
pill_is() { [ "$(pill)" = "$1" ]; }
tapnode_now() { # $1 = text|content-desc, $2 = that value, $3 = which of several (the first by default)
  "$here/ui-dump.sh" --click "$1" "$2" "${3:-1}" >/dev/null 2>&1
}
tapnode() { wait_until 10 tapnode_now "$@"; }
# A finger held on the node whose text is $1, for what a long press opens where no long-click action is exposed.
holdtext() {
  local b; b=$(ui | python3 -c "
import sys,re
m=re.search(r'text=\"'+re.escape(sys.argv[1])+r'\"[^>]*bounds=\"\\[(\\d+),(\\d+)\\]\\[(\\d+),(\\d+)\\]',sys.stdin.read())
print('%d %d'%((int(m[1])+int(m[3]))//2,(int(m[2])+int(m[4]))//2) if m else '')" "$1")
  [ -n "$b" ] && adb shell input swipe $b $b 1000
}
on_screen() { ui | grep -q -- "$1"; }
# A field is filled once it has the focus, with its own SetText (ui-dump.sh --set-text): nori's text
# fields drop some of the keys `input keyevent` sends in one burst.
field_focused() { ui | grep -qE '<node [^>]*class="android.widget.EditText"[^>]*focused="true"'; }
fill_field() { "$here/ui-dump.sh" --set-text "$1" >/dev/null; }
off_screen() { local tree; tree=$(ui) || return 1; ! printf '%s' "$tree" | grep -q -- "$1"; }
car_read() {
  local parent="$1" before
  before=$(adb logcat -d -v brief -s noricar:I | wc -l | tr -d ' ')
  "$app" do "car tree $parent" >/dev/null
  car_done() {
    adb logcat -d -v brief -s noricar:I | tail -n "+$((before + 1))" > "$car_log"
    grep -Fq "done tree $parent" "$car_log"
  }
  wait_until 20 car_done && grep -Fq "tree $parent: code=0" "$car_log"
}
widget_albums() {
  local before
  before=$(adb logcat -d -v brief -s noriwidget:I | wc -l)
  "$app" do 'widgetalbums 6' >/dev/null
  widget_read() { adb logcat -d -v brief -s noriwidget:I | tail -n "+$((before + 1))" | grep -q 'albums '; }
  wait_until 30 widget_read || return 1
  adb logcat -d -v brief -s noriwidget:I | tail -1 | sed 's/.*albums //'
}
# Chrome may keep the landing page until its explicit app link is tapped.
open_invite() {
  local link="$1"
  [ -n "$link" ] || return 1
  if [ "${2:-}" = app ]; then
    link="nori://jam?${link#*#}"
    # To this build: another nori on the device (the perf build, nightly) would otherwise make Android ask which.
    adb shell am start -W -a android.intent.action.VIEW -p "$pkg" -d "'$link'" >/dev/null 2>&1 || return 1
  else
    # Chrome where it is installed; the plain AOSP image (tools/test-avd.sh) has only the WebView shell's browser.
    local browser=com.android.chrome
    adb shell pm path "$browser" >/dev/null 2>&1 || browser=org.chromium.webview_shell
    adb shell am start -W -a android.intent.action.VIEW -p "$browser" --ez create_new_tab true -d "'$link'" >/dev/null 2>&1 || return 1
  fi
  invite_opened() {
    local tree; tree=$(ui)
    if [[ "$tree" == *"package=\"$pkg\""* ]]; then return 0; fi
    # Another nori on the device (the perf build is "nori dev") makes Android ask which: this one, once.
    if [[ "$tree" == *'text="Just once"'* ]]; then tapnode text nori; tapnode text "Just once"; return 1; fi
    for button in "Use without an account" "Stay signed out" "No thanks" "Got it" "Open in nori"; do
      if [[ "$tree" == *"text=\"$button\""* ]]; then tapnode text "$button"; break; fi
    done
    return 1
  }
  wait_until 15 invite_opened
}
starred_on_server() { api getStarred2 | python3 -c "
import sys,json
d=json.load(sys.stdin)['subsonic-response'].get('starred2',{})
print(any(s['id']=='$1' for s in d.get('song',[])))"; }
# Account $1's (password $2) seal on song $3 on the server, True or False; seal_is: it reads $4.
seal_of() { local USER="$1" PASS="$2"; starred_on_server "$3"; }
seal_is() { [ "$(seal_of "$1" "$2" "$3")" = "$4" ]; }
group_open() { [ "$(fields kind members | tr '\n' ' ')" = "group 2 " ]; }
paused_on() { "$app" do pause >/dev/null; wait_for playing False 10 >/dev/null; }
# Up again after a force stop, in the profile in use: app_up would sign in to the fixture's.
relaunch() { "$app" wake >/dev/null; "$app" launch >/dev/null; }
# A debug build fails every open of a profile while files/fail-open is there (TestOpen); cleanup_feature
# takes it away if a run stops meanwhile. start_app starts the activity without waiting for it to answer.
open_fault_on() { adb shell run-as "$pkg" touch files/fail-open; open_fault=1; }
# The open of the saved profile signed in as $1 alone fails (TestOpen).
open_fault_for() { adb shell "run-as $pkg sh -c 'echo $1 > files/fail-open'"; open_fault=1; }
open_fault_off() { adb shell run-as "$pkg" rm -f files/fail-open; open_fault=0; }
start_app() { adb shell am start -n "$pkg/dev.nori.music.app.MainActivity" >/dev/null 2>&1; }
unopened_shown() { on_screen 'resource-id="profile-unopened"'; }
# The playback service runs; the phone is announced to the account's devices: a nori- mDNS name registered
# by this app's own uid (NsdService lists each client's registrations under its uid).
service_runs() { adb shell dumpsys activity services "$pkg/dev.nori.music.playback.PlaybackService" | grep -q ServiceRecord; }
advertised() {
  local uid; uid=$(adb shell pm list packages -U "$pkg" | sed -n "s/^package:$pkg uid:\([0-9]*\).*/\1/p")
  [ -n "$uid" ] && adb shell dumpsys servicediscovery | awk -v me="mUid $uid," '
    /^  mUid / { mine = index($0, me) > 0 }
    mine && /Advertiser: serviceFullName=nori-/ { found = 1 }
    END { exit !found }'
}
free_port() { python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])'; }
# The saved profiles a section added (names, accounts or kinds). forget_added signs in to the fixture's profile
# again and forgets them: at the section's end, or at the exit of a run stopped halfway.
added_profiles=""
forget_added() {
  "$app" login "$APP_URL|$USER|$PASS" >/dev/null
  wait_for user "$USER" 30 >/dev/null || return 1
  local p; for p in $added_profiles; do "$app" forget "$p" >/dev/null; done
  added_profiles=""
}
# Every saved profile but the fixture's, one a line, as forget names it: another account by its user, any other
# kind by its kind (kindTag in LoginScreen.kt; a plugin's is stored as its id).
other_profiles() {
  device_query "select value from settings where key='servers'" | python3 -c '
import json, sys
seen = set()
for p in json.loads(json.loads(sys.stdin.read())["s"]):
    kind = p.get("kind", "subsonic")
    name = (p.get("user") if p.get("user") != sys.argv[1] else "") if kind == "subsonic" else kind if kind in ("local", "group") else "plugin:" + kind
    if name and name not in seen: seen.add(name); print(name)' "$USER"
}
only_fixture() { local o; o=$(other_profiles) && [ -z "$o" ]; }
# The tools/header-proxy.py processes running, stopped at the end.
header_proxies=""

# Android's validation probes (they reach Google) sent to a closed port on the host: the Wi-Fi comes back up
# unvalidated, as a network that reaches only the music server does. Mobile data stays off meanwhile.
probes_off=0
no_internet() {
  probes_off=1
  local k; for k in captive_portal_https_url captive_portal_http_url captive_portal_fallback_url captive_portal_other_fallback_urls; do
    adb shell settings put global "$k" "$([ "$k" = captive_portal_https_url ] && echo https || echo http)://10.0.2.2:9/generate_204"
  done
  adb shell svc data disable; adb shell svc wifi disable; adb shell svc wifi enable
}
internet_again() {
  local k; for k in captive_portal_https_url captive_portal_http_url captive_portal_fallback_url captive_portal_other_fallback_urls; do
    adb shell settings delete global "$k" >/dev/null
  done
  adb shell svc wifi disable; online && probes_off=0
}
# The default network is the Wi-Fi and Android has judged it: validated (0), not (1), not yet or not Wi-Fi (2).
wifi_validation() {
  local c n line; c=$(adb shell dumpsys connectivity); n=$(sed -n 's/^Active default network: \([0-9]*\).*/\1/p' <<< "$c")
  line=$(grep "network{$n} .*ni{WIFI.*EVER_EVALUATED" <<< "$c") || return 2
  [[ $line == *IS_VALIDATED* ]] || return 1
}
validated_wifi() { wifi_validation; }
unvalidated_wifi() { wifi_validation; [ $? = 1 ]; }

cleanup_feature() {
  [ "${probes_off:-0}" = 0 ] || internet_again
  [ "${slowed:-0}" = 0 ] || curl -s "$URL/_slow?ids=" >/dev/null
  [ -z "${header_proxies:-}" ] || kill $header_proxies 2>/dev/null
  [ "${open_fault:-0}" = 0 ] || adb shell run-as "$pkg" rm -f files/fail-open
  [ "${turned:-0}" = 0 ] || { adb shell settings put system user_rotation 0; adb shell settings put system accelerometer_rotation 1; }
  [ "${feature_finished:-0}" = 0 ] || return 0
  [ -z "${sync_server:-}" ] || sync_cleanup
  if [ -n "${peer:-}" ]; then
    "$app" remote pick here >/dev/null
    "$app" set remoteControl false >/dev/null
    tmux kill-session -t "$peer" 2>/dev/null
  fi
  [ -z "${jam_peers:-}" ] || jam_peers_stop
  [ -z "${jam_reversed:-}" ] || unforward_port "$jam_reversed"
  [ -z "${added_profiles:-}" ] || forget_added
  [ -z "${seals_before[*]:-}" ] || seals "${seals_before[@]}"
}

whole_run_log
echo "== features end to end against $([ "$NORI_E2E_SERVER" = local ] && echo "the local server" || echo "the real server")"
local_server_up
adb shell am force-stop "$pkg" >/dev/null 2>&1
app_up >/dev/null || { echo "the app did not come up"; exit 1; }
# Profiles a run stopped halfway left (its device gone before it forgot them) take over where a check removes
# the profile in use: the run starts with the fixture's profile the only one saved.
leftovers=$(other_profiles)
if [ -n "$leftovers" ]; then
  echo "   saved profiles an earlier run left: $(paste -sd' ' <<< "$leftovers")"
  while read -r p; do "$app" forget "$p" >/dev/null; done <<< "$leftovers"
  check "the fixture's profile is the only one saved" wait_until 10 only_fixture
fi
remember_settings offload autoMix eq remoteControl
id=$(long_song)

if want scrobble; then section scrobble
  # The fixture profile tells its server what plays (SavedServer::scrobble_off left off).
  "$app" set autoMix off >/dev/null
  scrobble_first=$(song_id 'Long Track 01'); scrobble_second=$(song_id 'Long Track 02'); scrobble_third=$(song_id 'Long Track 03')
  count() { api getSong "&id=$1" | python3 -c 'import json,sys;print(json.load(sys.stdin)["subsonic-response"]["song"].get("playCount",0))'; }
  scrobble_before_first=$(count "$scrobble_first"); scrobble_before_second=$(count "$scrobble_second")
  "$app" play "song:$scrobble_first" >/dev/null
  check 'first track produces audio' sounds 15
  check 'first track starts' wait_for positionMs '>1000' 10
  "$app" play "song:$scrobble_second" >/dev/null
  check 'second track produces audio' sounds 15
  check 'an early skip does not count a play' test "$(count "$scrobble_first")" = "$scrobble_before_first"
  check 'second track advances' wait_for positionMs '>3000' 10
  "$app" do pause >/dev/null
  check 'pause stops audio' silent 10
  check 'pause does not submit a play' test "$(count "$scrobble_second")" = "$scrobble_before_second"
  "$app" do resume >/dev/null
  check 'resuming starts audio' sounds 10
  check 'half the song is heard' wait_for positionMs '>45000' 60
  "$app" play "song:$scrobble_third" >/dev/null
  count_is() { [ "$(count "$1")" = "$2" ]; }
  check 'the server counts the completed listen exactly once' wait_until 10 count_is "$scrobble_second" "$((scrobble_before_second + 1))"
  check 'the next track produces audio' sounds 10
  check 'the next track advances' wait_for positionMs '>2000' 10
  check 'the completed listen stays at one submission' test "$(count "$scrobble_second")" = "$((scrobble_before_second + 1))"
  "$app" do pause >/dev/null
fi

# The packed plugins (tools/pack.py's dist/<name>-<version>.noriplugin): nori-plugins' and nori-dev-plugins'.
# Beside the main checkout, which a worktree's git names.
checkouts=$(git -C "$here" rev-parse --path-format=absolute --git-common-dir)/../..
plugins_dist=${NORI_PLUGINS_DIST:-$checkouts/nori-plugins/dist}
dev_plugins_dist=${NORI_DEV_PLUGINS_DIST:-$checkouts/nori-dev-plugins/dist}
# The newest version in either repo: sorted by file name, not by the repo's path.
plugin_package() {
  ls "$plugins_dist/$1"-[0-9]*.noriplugin "$dev_plugins_dist/$1"-[0-9]*.noriplugin 2>/dev/null \
    | awk -F/ '{ print $NF "\t" $0 }' | sort -V | tail -1 | cut -f2
}
# Orbit's package as a repo of this computer's, over HTTP the emulator reaches: its index.json beside it.
serve_plugins() {
  local repo; repo=$(mktemp -d)
  cp "$(plugin_package orbit)" "$repo/" || return 1
  python3 - "$repo" <<'INDEX' || return 1
import hashlib, json, pathlib, sys, zipfile
repo = pathlib.Path(sys.argv[1]); pkg = next(repo.glob("orbit-*.noriplugin"))
version = pkg.stem.removeprefix("orbit-")
# The API it was built for, as nori offers no other: in the SDK's section after a format byte and two
# strings (its id and version), each behind its length.
section = zipfile.ZipFile(pkg).read("plugin.wasm").split(b"\x0bnori:plugin", 1)[1][1:]
for _ in range(2): section = section[2 + int.from_bytes(section[:2], "little"):]
api = int.from_bytes(section[:4], "little")
(repo / "index.json").write_text(json.dumps({"plugins": [{"id": "fm.nori.orbit", "name": "Orbit", "category": "playback", "versions": [
    {"version": version, "api": api, "url": pkg.name, "sha256": hashlib.sha256(pkg.read_bytes()).hexdigest()}]}]}))
INDEX
  plugins_port=$(free_port)
  python3 -m http.server "$plugins_port" --bind 127.0.0.1 --directory "$repo" >/dev/null 2>&1 &
  plugins_server=$!
  wait_until 10 curl -sf "http://127.0.0.1:$plugins_port/index.json" -o /dev/null
}
plugin_is() { "$app" plugin cards | grep -q "$1"; }
# $1 on screen, scrolling down to it (back up with $2 = up): a page's rows past the fold aren't in the tree.
# One swipe that scrolls the page down (`up`: back up), in the screen's turn as it is now.
swiped() {
  local w h low high
  read -r w h < <(ui | grep -oE 'bounds="\[0,0\]\[[0-9]+,[0-9]+\]"' | head -1 | grep -oE '[0-9]+' | tail -2 | tr '\n' ' ')
  low=$((h * 3 / 4)); high=$((h / 3))
  [ "${1:-}" = up ] && { low=$((h / 3)); high=$((h * 3 / 4)); }
  adb shell input swipe $((w / 2)) $low $((w / 2)) $high 1000
}
scrolled_to() {
  for _ in 1 2 3 4 5 6 7 8; do wait_until 3 on_screen "$1" && return 0; swiped "${2:-}"; done
  on_screen "$1"
}
# Installs and turns on plugin $1's newest package, pushed into the app's cache: the id.
plugin_from_file() {
  adb exec-in run-as "$pkg" sh -c "cat > cache/$1.noriplugin" < "$(plugin_package "$1")" || return 1
  local id; id=$("$app" plugin install "/data/data/$pkg/cache/$1.noriplugin")
  [[ "$id" == *.* && "$id" != *failed* ]] || return 1
  "$app" plugin turn "$id on" >/dev/null && echo "$id"
}

if want plugins; then section "plugins: a repo added and renamed, orbit installed from it, turned on and off, removed; the showcase's slots and rows; music sounding"
  # The plugin host's runtime on the device's ABI, the Plugins page and its sheets, a repo fetched through
  # OkHttp, and a plugin's sound stage reaching the AudioTrack player at once; what plugins may do is Rust's.
  check "orbit is packed" test -n "$(plugin_package orbit)"
  check "its repo is served" serve_plugins
fi
# Without a served repo the rest of the section has nothing to install.
if want plugins && [ -n "${plugins_port:-}" ]; then
  "$app" plugin reset >/dev/null
  "$app" play "$SONG" >/dev/null
  check "music sounds before any plugin" sounds 20
  "$app" open plugins >/dev/null
  check "the Plugins page opens, empty" wait_until 10 on_screen 'Plugins add music sources'
  shots="$here/../build/e2e/$ANDROID_SERIAL/plugins"; mkdir -p "$shots"
  adb exec-out screencap -p > "$shots/plugins-empty.png"
  tapnode content-desc "Get plugins"
  tapnode content-desc Repos
  tapnode content-desc "Add repo"
  check "adding a repo warns first" wait_until 10 on_screen 'Add it only if you trust it'
  check "its field says what to type" wait_until 10 on_screen 'user/repo or https://'
  tapnode text "Repo address"
  check "its field takes the focus" wait_until 10 field_focused
  fill_field "http://10.0.2.2:$plugins_port/index.json"
  tapnode text Add
  check "the repo is listed by its host" wait_until 30 on_screen 'text="10.0.2.2"'
  tapnode text 10.0.2.2
  check "its row renames it" wait_until 10 on_screen 'text="Rename"'
  check "the name's field takes the focus" wait_until 10 field_focused
  fill_field Local
  tapnode text Save
  # The dialog's field reads the same until it closes.
  wait_until 10 off_screen 'text="Save"'
  check "the repo has its new name" wait_until 10 on_screen 'text="Local"'
  adb exec-out screencap -p > "$shots/repos.png"
  adb shell input keyevent 4
  # A page per category: orbit is on Playback's, beside the official repo's AutoMix tuning.
  check "the browser has a page per category" wait_until 30 on_screen 'text="Playback"'
  tapnode text Playback
  check "the browser offers orbit" wait_until 30 on_screen 'text="Orbit"'
  adb exec-out screencap -p > "$shots/browser.png"
  # Only this repo's plugins, not the official repo's beside it.
  tapnode text Local
  check "the repo's filter shows its orbit only" wait_until 10 off_screen 'text="Moving covers"'
  tapnode text Orbit
  # Its page, the browser gone: the browser's rows have Install buttons too.
  offered() { on_screen 'text="Install"' && off_screen 'text="Get plugins"'; }
  check "its page offers it" wait_until 10 offered
  tapnode text Install
  check "before installing, its sheet says what it may do" wait_until 30 on_screen 'Change the sound'
  check "and nothing is installed yet" plugin_is none
  adb exec-out screencap -p > "$shots/install-sheet.png"
  watch_from_now
  tapnode text Install
  check "orbit installs from the repo, on" wait_until 30 plugin_is 'fm.nori.orbit:on'
  check "the player takes its stage in at once" waitfor_log 'the chain changes' 10
  check "installed, its page stops offering it" wait_until 10 off_screen 'text="Install"'
  check "music sounds with orbit's stage in the chain" sounds 10
  adb exec-out screencap -p > "$shots/plugins.png"
  watch_from_now
  "$app" plugin turn "fm.nori.orbit off" >/dev/null
  check "turned off, the player lets its stage go at once" waitfor_log 'the chain changes' 10
  watch_from_now
  "$app" plugin turn "fm.nori.orbit on" >/dev/null
  check "and takes it in again" waitfor_log 'the chain changes' 10
  check "its page shows each level's value" wait_until 10 on_screen 'Width · 0.80'
  adb exec-out screencap -p > "$shots/orbit.png"
  "$app" play "$SONG" >/dev/null
  check "a song started with orbit on sounds" sounds 10
  check "and plays on" wait_for positionMs '>3000' 15
  tapnode content-desc More
  tapnode text Remove
  check "Remove asks first" wait_until 10 on_screen 'Its own settings go with it'
  watch_from_now
  tapnode text Remove
  check "removed, it is gone" wait_until 10 plugin_is none
  check "and so is its stage" waitfor_log 'the chain changes' 10
  "$app" open plugins >/dev/null
  check "the list is empty again" wait_until 10 on_screen 'Plugins add music sources'
  # The showcase fills every slot and kind of row; installed from its package file.
  check "the showcase installs from its file and turns on" test -n "$(plugin_from_file showcase)"
  "$app" open player >/dev/null
  check "its line shows under the player's output" wait_until 15 on_screen 'Showcase is on'
  tapnode content-desc More
  check "its action joins the song's menu after nori's own" wait_until 10 on_screen 'text="Show song facts"'
  adb exec-out screencap -p > "$shots/menu.png"
  tapnode text "Show song facts"
  check "its action runs and its notice shows as the app's message" wait_until 10 on_screen 'Long Track 07 by'
  tapnode content-desc More
  tapnode text More
  tapnode content-desc Details
  check "its lines join the song's info" scrolled_to 'Search the web'
  adb exec-out screencap -p > "$shots/song-info.png"
  adb shell input keyevent 4
  # Its rows join the devices sheet ("Playing on") after nori's own, remote control on or not.
  "$app" open devices >/dev/null
  check "its rows show directly on the devices sheet" scrolled_to 'Level · 0.00 dB'
  check "with a level's hint" scrolled_to 'Two decimals'
  adb exec-out screencap -p > "$shots/devices.png"
  adb shell input keyevent 4
  "$app" open plugins >/dev/null
  wait_until 10 on_screen 'text="INSTALLED"'
  tapnode text Showcase
  check "its page shows a level's value with its unit" wait_until 10 on_screen 'Level · 0.00 dB'
  check "and a hint under it" on_screen 'Two decimals'
  adb exec-out screencap -p > "$shots/showcase.png"
  check "and its link row" scrolled_to 'website'
  adb exec-out screencap -p > "$shots/showcase-links.png"
  # The artwork slot: moving-covers has no loop for the fixture's album, so the cover stays and no loop
  # player is made. (A loop playing, fading in and letting go with the screen off was checked by hand.)
  check "moving-covers installs from its file and turns on" test -n "$(plugin_from_file moving-covers)"
  "$app" play "$SONG" >/dev/null
  "$app" open player >/dev/null
  check "a song without a loop keeps its cover" wait_for artworkLoops False 15
  check "and no loop player is made" wait_for motionPlayers 0 5
  check "and it plays" sounds 15
  "$app" do pause >/dev/null
  "$app" plugin reset >/dev/null
  kill "$plugins_server" 2>/dev/null
  "$app" open settings >/dev/null
fi

if want lyrics; then section lyrics
  # Which answer wins, word timing, the lookups switch and every service's format are the lyrics crate's
  # (crates/lyrics tests, over recorded answers). Here: that an answer comes back through the platform.
  if [ "$NORI_E2E_SERVER" = local ]; then
    remember_settings lyricsOnline autoFill
    lyrics_fill=$(field autoFill)
    "$app" set autoFill off >/dev/null
    "$app" set lyricsOnline false >/dev/null
    "$app" play "$LYRICS_SONG" >/dev/null; sounds 20
    check "the lyrics fixture is the current song" wait_for title "Long Track 05" 10
    lyric_id=$(song_id "Long Track 05")
    "$app" do "lyrics song:$lyric_id" >/dev/null
    check "fixture lyrics arrive through the Android binding" wait_for lyricLines ">0" 10
    check "the fixture keeps its line timing" test "$(field lyricsSynced)" = True
    next_id=$(song_id "Long Track 06")
    "$app" do "undownload song:$next_id" >/dev/null
    check "the upcoming fixture has no download" wait_until 10 download_is "$next_id" absent
    # The songs ahead are warmed only while the lyrics are open (Client::lyrics_view).
    "$app" open lyrics >/dev/null
    watch_from_now
    "$app" do "enqueue song:$next_id" >/dev/null
    check "with the lyrics open, the upcoming lyrics finish preparing" waitfor_log "lyrics: prefetched $next_id" 20
    "$app" open home >/dev/null
    offline
    "$app" do "lyrics song:$next_id" >/dev/null
    check "the upcoming words are cached before downloading" wait_for lyricsAnswerSong "$next_id" 10
    check "the cached upcoming answer has lines" test "$(field lyricsAnswerLines)" -gt 0
    online
    "$app" do "download song:$next_id" >/dev/null
    check "the upcoming fixture song is downloaded" wait_until 30 download_is "$next_id" saved
    offline
    "$app" do next >/dev/null
    check "the downloaded upcoming song plays offline" wait_for title "Long Track 06" 15
    "$app" do "lyrics song:$next_id" >/dev/null
    check "its prefetched lyrics cross the binding offline" wait_for lyricsSong "$next_id" 10
    check "cached lyrics retain their timing offline" test "$(field lyricsSynced)" = True
    online
    "$app" set autoFill "$lyrics_fill" >/dev/null
  else
    "$app" set thirdPartyLookups true >/dev/null
    "$app" play "$LYRICS_SONG" >/dev/null; sounds 20
    "$app" do lyrics >/dev/null
    check "lyrics arrive for a well-known song" wait_for lyricLines ">0" 30
    echo "     $(field lyricLines) lines from $(field lyricsSource)"
  fi
fi

if want lyrics-services; then section "each lyrics service (a report, not a check)"
  # Each service asked on its own for the same song: whether the services still answer is theirs to
  # say, not the app's. A service's answer and a failure are kept in the response cache, so a second run
  # reads what the first found: clear the app's data to ask them all again.
  "$app" set lyricsOnline true >/dev/null
  "$app" play "$LYRICS_SONG" >/dev/null; sounds 20
  answered=0
  services="lyrics_plus better_lyrics lrclib kugou netease binilyrics paxsenix unison paxsenix_musixmatch paxsenix_spotify youtube_music"
  for s in $services; do
    "$app" set lyricsSources "$s" >/dev/null
    "$app" do lyrics >/dev/null; wait_for lyricsSource "!SERVER" 12 2>/dev/null
    src=$(field lyricsSource)
    echo "     $s: $(field lyricLines) lines from $src (synced=$(field lyricsSynced), wordTimed=$(field lyricsWordTimed))"
    [ "$src" != "SERVER" ] && answered=$((answered+1))
  done
  echo "     $answered of $(echo $services | wc -w) services answered"
  "$app" set lyricsSources default >/dev/null
fi

if want youtube-music; then section "a YouTube Music profile, then the server's again (YouTube's to answer)"
  # The song's address is resolved through the core and its bytes come through media3's data source
  # from googlevideo: the glue Rust's tests stand in for. Opt-in, since YouTube may refuse on any day.
  server_widget_albums=$(widget_albums)
  check "the album widget has server albums before switching" test -n "$server_widget_albums"
  # YouTube Music is a plugin: installed from its package and turned on, its kind is offered.
  ytid=$(plugin_from_file youtube-music)
  check "the YouTube Music plugin installs and turns on" test -n "$ytid"
  "$app" login "kind:plugin:$ytid" >/dev/null
  added_profiles="plugin:$ytid"
  check "the YouTube Music profile opens" wait_for kind "plugin:$ytid" 20
  yt_widget_albums=$(widget_albums)
  check "the album widget replaces the server's albums with YouTube albums" python3 - "$yt_widget_albums" <<'WIDGET'
import sys
ids = sys.argv[1].split(',')
assert ids and all(id.startswith('yt-') for id in ids), ids
WIDGET
  # Google's sign-in page is the provider's sign-in page, a WebView of the app's own; when it is done is
  # Rust's (the provider's sign_in_done, auth::signed_in_at).
  # That it opens, and that Cancel leaves the WebView no cookies, only a device can say.
  if [ "$(field signInOffer)" = True ]; then
    check "the profile just added offers Google's sign-in" tapnode text "Sign in to YouTube Music"
  else
    "$app" open sign-in >/dev/null
  fi
  check "the sign-in page opens" wait_for signInPage True 10
  check "and shows Google's sign-in form" wait_until 30 on_screen 'text="to continue to YouTube"'
  tapnode text Cancel
  check "Cancel closes it" wait_for signInPage False 10
  no_web_cookies() { [ "$("$app" webcookies)" = "cookies 0" ]; }
  check "and leaves the WebView no cookies" wait_until 10 no_web_cookies
  remember_settings autoMix autoFill lyricsOnline
  "$app" set autoMix smooth >/dev/null
  "$app" set autoFill off >/dev/null
  "$app" set lyricsOnline true >/dev/null
  watch_from_now
  "$app" play "search:daft punk one more time" >/dev/null
  check "a song found on YouTube Music plays through the AudioTrack" sounds 45
  at=$(field positionMs); written=$(field sinkBytes)
  check "its position advances" wait_for positionMs ">$((at + 3000))" 15
  check "and the sink takes its bytes" wait_for sinkBytes ">$written" 10
  echo "     playing '$(field title)' by '$(field artist)'"
  yt_first=$(field songId); yt_title=$(field title)
  "$app" do 'playnext search:daft punk harder better faster stronger' >/dev/null
  yt_analyzed() {
    [ "$(device_query "select count(*) from vocal_curve join track_analysis using(server,song_id) where song_id=$(sql_text "$1") and length(curve)>0")" -gt 0 ]
  }
  check "YouTube playback bytes are analyzed" wait_until 120 yt_analyzed "$yt_first"
  "$app" open lyrics >/dev/null
  check "YouTube lyrics arrive" wait_for lyricLines '>0' 40
  "$app" do "lyrics song:$yt_first" >/dev/null
  yt_timing_checked() { [[ "$(field lyricsAnswerTiming)" == auto:* ]]; }
  check "the analyzed YouTube song gets a vocal timing check" wait_until 30 yt_timing_checked
  dur=$(field durationMs)
  "$app" do "seek $((dur - 30000))" >/dev/null
  check "the YouTube pair mixes" wait_for mixing True 45
  check "the next YouTube song takes over" wait_for title "!$yt_title" 30
  check "the incoming YouTube song has analysis and a vocal curve" wait_until 120 yt_analyzed "$(field songId)"
  check "and keeps sounding" sounds 10
  check "the incoming song plays beyond the transition" wait_for positionMs '>15000' 30
  "$app" do "undownload song:$yt_first" >/dev/null
  check "the YouTube fixture has no download" wait_until 10 download_is "$yt_first" absent
  "$app" do "download song:$yt_first" >/dev/null
  check "a YouTube song downloads through its resolver" wait_until 60 download_is "$yt_first" saved
  offline
  watch_from_now
  "$app" play "downloaded:$yt_first" >/dev/null
  check "the saved YouTube song is selected offline" wait_for songId "$yt_first" 10
  check "the downloaded YouTube song plays offline" sounds 20
  check "playback opens its downloaded files" waitfor_log 'yt-.*opens from its download' 10
  car_log=$(mktemp)
  check "Android Auto opens YouTube downloads offline" car_read downloads
  check "Android Auto lists the saved YouTube album" grep -Fq 'browse=true' "$car_log"
  "$app" do widgetfaces >/dev/null
  check "YouTube metadata renders in every widget face" waitfor_log "rendered six faces for $yt_first" 20
  online
  # Signed out, Home is YouTube's feed for everyone: its first song shelf plays from there.
  before=$(field title)
  "$app" play home >/dev/null
  check "the Home feed's first song plays" wait_for title "!$before" 30
  check "through the AudioTrack" sounds 45
  # Home's rows show no length; the core asks YouTube for them, so the seek bar has one and moves.
  home_song=$(field songId)
  check "the Home song has its length" wait_for durationMs '>0' 5
  check "and plays past 20 s" wait_for positionMs '>20000' 45
  check "without moving on" wait_for songId "$home_song" 1
  # The feed is read once for the visit (the core keeps it): scrolled away and back, YouTube is not
  # asked again, so the shelves show what they showed.
  "$app" open home >/dev/null
  home_top() { ui | grep -oE 'text="[^"]+"' | head -6; }
  home_shown() { local t; t=$(home_top); [ "$(printf '%s\n' "$t" | wc -l)" -ge 6 ] && first_home="$t"; }
  wait_until 30 home_shown
  size=$(adb shell wm size | grep -oE '[0-9]+x[0-9]+' | tail -1); w=${size%x*}; h=${size#*x}
  for _ in 1 2 3; do adb shell input swipe $((w / 2)) $((h * 3 / 4)) $((w / 2)) $((h / 4)) 200; done
  for _ in 1 2 3 4; do adb shell input swipe $((w / 2)) $((h / 4)) $((w / 2)) $((h * 3 / 4)) 200; done
  home_same() { [ "$(home_top)" = "$first_home" ]; }
  check "scrolled down and back up, Home's first shelf shows the same" wait_until 10 home_same
  "$app" open player >/dev/null
  check "the YouTube song menu opens" tapnode content-desc More
  radio_seed=$(field songId); radio_from=$(field positionMs)
  check "YouTube offers an instant mix" tapnode content-desc 'Instant mix'
  check "a YouTube instant mix fills the queue" wait_for queue '>1' 30
  check "a YouTube instant mix plays through the AudioTrack" sounds 20
  check "the song the instant mix started from plays on" wait_for positionMs ">$((radio_from + 30000))" 45
  check "without moving on" wait_for songId "$radio_seed" 1
  check "the server's profile opens again, YouTube Music's forgotten" forget_added
  "$app" play "$SONG" >/dev/null
  check "and its songs play" sounds 20
  "$app" plugin reset >/dev/null
fi

if want local-files; then section "a local files profile reads the device's music through MediaStore and plays a file"
  # The core opens the paths MediaStore lists (MediaLibrary.kt) once the music permission is granted, and
  # takes MediaStore's album picture (here the folder's cover.jpg, as the file holds none) and its .m3u
  # playlists: only a device can say that its storage and MediaStore give them under the music permission
  # alone. The scan and the library are Rust's (providers/local tests). Opt-in: it switches the profile in
  # use. The folder is in Download: adb may not put a picture in Music.
  dir=/sdcard/Download/nori-e2e
  adb shell mkdir -p "$dir"
  adb push "$here/../crates/player/testdata/tone440.mp3" "$dir/nori e2e tone.mp3" >/dev/null
  adb push "$here/../crates/covers/testdata/photo.jpg" "$dir/cover.jpg" >/dev/null
  list=$(mktemp)
  printf '#EXTM3U\nnori e2e tone.mp3\n' > "$list"
  adb push "$list" "$dir/nori e2e list.m3u" >/dev/null
  rm "$list"
  adb shell content call --uri content://media --method scan_volume --arg external_primary >/dev/null
  adb shell pm grant "$pkg" android.permission.READ_MEDIA_AUDIO
  "$app" login kind:local >/dev/null
  added_profiles=local
  check "the local files profile opens" wait_for kind local 20
  "$app" play "search:nori e2e tone" >/dev/null
  check "its song from MediaStore is the one playing" wait_for title "nori e2e tone" 20
  check "and it opens from its file, not the network" wait_until 10 bash -c "adb logcat -d -s nori:I | grep -q 'opens from its file'"
  folder_cover() { "$app" state | grep -q '"cover":"[^"]*local-covers/'; }
  check "its cover is the folder's picture MediaStore gave" wait_until 10 folder_cover
  "$app" open library/PLAYLISTS >/dev/null
  check "the folder's .m3u is a playlist" wait_until 10 on_screen "nori e2e list"
  check "the server's profile opens again, the local files' forgotten" forget_added
  adb shell rm -r "$dir"
fi

if want status-bar; then section "the status bar's icons after a theme change under a page"
  # What the window was told, which no Rust test can see.
  dark_icons() { adb shell dumpsys window | grep -A1 'mLastStatusBarAppearanceRegions=' | tail -1 | grep -q LIGHT_STATUS; }
  white_icons() { ! dark_icons; }
  pale=$(api getAlbumList2 "&type=alphabeticalByName&size=500" | python3 -c "import json,sys; print(next((a['id'] for a in json.load(sys.stdin)['subsonic-response']['albumList2']['album'] if a['name'] == 'Paper Sleeve'), ''))")
  if [ -z "$pale" ]; then
    echo "     (no Paper Sleeve album; the local server has one)"
  else
    "$app" set theme Light >/dev/null
    "$app" open home >/dev/null
    check "a light page has dark icons" wait_until 8 dark_icons
    "$app" open "album/$pale" >/dev/null
    # The cover runs under the status bar on a phone, shaded for white icons even when it is pale.
    check "a pale album's cover takes white ones" wait_until 8 white_icons
    "$app" set theme Dark >/dev/null
    adb shell input keyevent 4
    check "back on a page gone dark, they are white" wait_until 8 white_icons
    "$app" set theme System >/dev/null
  fi
fi

if want notification; then section "the notification's seal and shuffle"
  # "notification <x>" sends the same session command the notification's button sends; "notification"
  # in the state is what the session last published to its controllers (the notification is one of them).
  # That the star reaches the server as Subsonic asks is client.rs a_heart_a_new_playlist_...
  "$app" play "song:$id" >/dev/null; sounds 20
  if [ "$NORI_E2E_SERVER" = local ]; then
    check "the notification fixture is the current song" wait_for title "Far Song Three" 10
  fi
  was=$(field starred); flip=$([ "$was" = True ] && echo False || echo True)
  check "the notification has the song's seal" wait_until 10 notification_is "$was"
  # What the system's notification and lock screen draw: the platform session's custom actions, by name.
  system_actions() { adb shell dumpsys media_session | grep -o "custom actions=\[.*" | grep -o "mName='[^,]*"; }
  seal_and_shuffle() { local a; a=$(system_actions); [[ "$a" == *Shuffle*favorites* ]]; }
  check "the system's notification has the seal and shuffle ($(system_actions | tr '\n' ' '))" wait_until 10 seal_and_shuffle
  "$app" do "notification favourite" >/dev/null
  check "the notification's seal stars the song in the app ($was -> $flip)" wait_for starred "$flip" 10
  check "the notification's seal redraws" wait_until 10 notification_is "$flip"
  "$app" do "notification favourite" >/dev/null
  check "the original favorite returns" wait_for starred "$was" 10
  check "the original seal returns" wait_until 10 notification_is "$was"
  shuffle=$(field notification | grep -oE 'shuffle_(on|off)')
  check "the notification has a shuffle button" test -n "$shuffle"
  "$app" do "notification shuffle" >/dev/null
  flipped=$([ "$shuffle" = shuffle_on ] && echo shuffle_off || echo shuffle_on)
  shuffled() { [ "$(field notification | grep -oE 'shuffle_(on|off)')" = "$1" ]; }
  check "the notification's shuffle toggles ($shuffle -> $flipped)" wait_until 5 shuffled "$flipped"
  "$app" do "notification shuffle" >/dev/null
  check "the original shuffle button returns" wait_until 5 shuffled "$shuffle"
  # The song's cover as the notification, the lock screen and the headphones open it (CarArtProvider):
  # drawn once, then read from the disk, with nothing in the app woken to draw it again.
  art="content://$pkg.carart/c/$(field cover)?s=800"
  adb shell "content read --uri '$art'" >/dev/null 2>&1
  drawn=$(field coversDrawn)
  kept_bytes=$(adb shell "content read --uri '$art' | wc -c" | tr -d '\r ')
  drawn_still() { [ "${kept_bytes:-0}" -gt 1000 ] && [ "$(field coversDrawn)" = "$drawn" ]; }
  check "the cover opened again is read from the disk, not drawn again ($kept_bytes bytes)" drawn_still
fi

# The system's media controls. One line per card of this app: "<resume|live> <song>", and "session" after a
# resume card the browse has given the session's token (a card made resumable when its notification went has none).
sysui_cards() { adb shell dumpsys activity service com.android.systemui/.SystemUIService MediaCarouselController | python3 -c "
import re,sys
line=next((l for l in sys.stdin if 'visiblePlayerSortKeys:' in l),'')
for c in line.split('MediaSortKey(')[1:]:
    if 'packageName=$pkg,' not in c: continue
    resume='resumption=true' in c
    print('resume' if resume else 'live', re.search(r'\bsong=([^,]*)',c)[1] + (' session' if resume and 'token=null' not in c else ''))"; }
cards_are() { [ "$(sysui_cards)" = "$1" ]; }
# At unlock SystemUI adds a resume card for each app it resumes (MediaResumeListener) from the app's recent
# root, even if the app already has a live card; the broadcast needs root.
unlock_browse() { adb shell am broadcast -a android.intent.action.USER_UNLOCKED --ei android.intent.extra.user_handle 0 -p com.android.systemui >/dev/null; }
# The playback notification among the active ones (not Android's archive of those taken down).
media_notified() { adb shell cmd notification list | grep -q "|$pkg|1001|"; }
service_foreground() { adb shell dumpsys activity services "$pkg/dev.nori.music.playback.PlaybackService" | grep -q "isForeground=true"; }
session_title() { adb shell dumpsys media_session | grep -A25 "package=$pkg" | sed -n 's/.*description=\([^,]*\),.*/\1/p' | head -1; }
session_position() { adb shell dumpsys media_session | grep -A25 "package=$pkg" | sed -n 's/.*state=PlaybackState {state=[A-Z_]*([0-9]*), position=\([0-9]*\),.*/\1/p' | head -1; }
# The full quick settings open, scrolled to the media card's button $1: only there does SystemUI show a resume
# card or one paused past its timeout. Just after Home, expand-settings may stop at the shade's top; a pull
# down opens the rest. A swipe while the panel still opens closes it.
qs_open() { on_screen 'content-desc="Power menu"'; }
card_button() {
  local size w h
  size=$(adb shell wm size | grep -oE '[0-9]+x[0-9]+' | tail -1); w=${size%x*}; h=${size#*x}
  adb shell cmd statusbar expand-settings
  wait_until 5 qs_open || { adb shell input swipe $((w / 2)) $((h / 8)) $((w / 2)) $((h * 3 / 4)) 300; wait_until 10 qs_open; } || return 1
  scrolled_to "content-desc=\"$1\""
}

if want media-card; then section "one card for nori in the system's media controls after a stop"
  # media3 answers the resume browse with a song only while the player is idle. If the idle player kept its
  # notification, the resume card would sit beside it with the session's controls and the title of that
  # moment. The stop is what swiping the notification away sends.
  root_before=$(adb shell id -u | tr -d '\r')
  [ "$root_before" = 0 ] || { adb root >/dev/null; adb wait-for-device; }
  "$app" play "album:$(mix_album)" >/dev/null; sounds 20
  # The queue restored at start may already stand where `next` leads: wait for the song to change, and for
  # SystemUI's card, which the stop turns into the resume card.
  played=$(field title)
  "$app" do next >/dev/null; wait_for title '!'"$played" 10 >/dev/null
  "$app" do pause >/dev/null; wait_for playing False 10 >/dev/null
  paused_on=$(field title)
  wait_until 10 cards_are "live $paused_on"
  adb shell cmd media_session dispatch stop >/dev/null
  check "the stopped player leaves only a resume card, on $paused_on" wait_until 10 cards_are "resume $paused_on"
  echo "     cards: $(sysui_cards | tr '\n' ';')"
  unlock_browse
  check "SystemUI's resume browse adds no second card" wait_until 10 cards_are "resume $paused_on session"
  echo "     cards: $(sysui_cards | tr '\n' ';')"
  "$app" do resume >/dev/null; sounds 20
  "$app" do next >/dev/null; wait_for title '!'"$paused_on" 10 >/dev/null
  adb shell cmd media_session dispatch pause >/dev/null; wait_for playing False 10 >/dev/null
  now_on=$(field title)
  check "played on, one card shows the song paused on, $now_on" wait_until 10 cards_are "live $now_on"
  echo "     cards: $(sysui_cards | tr '\n' ';')"
  # The process killed while paused: the system restarts the service, whose player comes back idle with the
  # saved queue.
  # Paused well into the song, so that a start from its top shows.
  "$app" do resume >/dev/null; sounds 20
  half=$(( $(field durationMs) / 2 ))
  "$app" do "seek $half" >/dev/null; wait_for positionMs ">$(( half - 1000 ))" 10 >/dev/null
  adb shell cmd media_session dispatch pause >/dev/null; wait_for playing False 10 >/dev/null
  killed_on=$(field title)
  killed_at=$(session_position)
  killed=$(adb shell pidof "$pkg" | tr -d '\r')
  adb shell kill -9 "$killed"
  restarted() {
    local now; now=$(adb shell pidof "$pkg" | tr -d '\r')
    [ -n "$now" ] && [ "$now" != "$killed" ] && adb shell dumpsys media_session | grep -A25 "package=$pkg" | grep -q "description=$killed_on,"
  }
  wait_until 15 restarted
  unlock_browse
  check "after the process died, the resume browse leaves one card, on $killed_on" wait_until 15 cards_are "resume $killed_on session"
  echo "     cards: $(sysui_cards | tr '\n' ';')"
  # Play on that card with no screen of the app up: the restarted service plays the saved place.
  adb shell input keyevent KEYCODE_HOME
  card_button Play && tapnode content-desc Play
  # Read as the session starts playing: within a few seconds of the saved place, not from the song's top.
  session_playing() { adb shell dumpsys media_session | grep -A25 "package=$pkg" | grep -q 'state=PlaybackState {state=PLAYING'; }
  wait_until 15 session_playing
  resumed_at=$(session_position)
  at_saved_place() { [ -n "$killed_at" ] && [ -n "$resumed_at" ] && [ "$(session_title)" = "$killed_on" ] && [ "$resumed_at" -ge $(( killed_at - 1000 )) ] && [ "$resumed_at" -le $(( killed_at + 5000 )) ]; }
  check "from $killed_on at ${killed_at}ms, where it was (${resumed_at}ms)" at_saved_place
  check "play on the resume card sounds, the app in the background" sounds 20
  adb shell cmd statusbar collapse
  # The app's screen up again, so that its state reads the session.
  "$app" launch >/dev/null
  "$app" do next >/dev/null; wait_for title '!'"$killed_on" 10 >/dev/null
  adb shell cmd media_session dispatch pause >/dev/null; wait_for playing False 10 >/dev/null
  now_on=$(field title)
  check "played on from there, one card shows $now_on" wait_until 10 cards_are "live $now_on"
  echo "     cards: $(sysui_cards | tr '\n' ';')"
  [ "$root_before" = 0 ] || { adb unroot >/dev/null; adb wait-for-device; }
fi

if want long-pause; then section "a song paused in the background keeps its notification however long it waits"
  # Five minutes paused (IDLE_RELEASE_MS, not shortened on Android), the engine lets its output and the song's
  # bytes go (Event::LongPause); the session stays paused. Ten minutes in, media3's foreground timeout passes,
  # and a service out of the foreground is stopped by Android a minute later (app idle), its session and
  # notification with it: nori's stays in the foreground while it shows a song. Through all of it one card
  # shows the song, the resume browse at unlock adds none (media3 answers it with a song only while the
  # player is idle), and play on the card sounds again. Ten minutes paused, SystemUI shows any app's card
  # only in the full quick settings, below the tiles (PAUSED_MEDIA_TIMEOUT), not on the lock screen.
  # The unlock broadcast needs root.
  root_before=$(adb shell id -u | tr -d '\r')
  [ "$root_before" = 0 ] || { adb root >/dev/null; adb wait-for-device; }
  "$app" play "album:$(mix_album)" >/dev/null; sounds 20
  adb shell input keyevent KEYCODE_HOME
  watch_from_now
  adb shell cmd media_session dispatch pause >/dev/null; silent 10
  paused_on=$(session_title)
  check "the engine lets its output go five minutes into the pause" waitfor_log "paused a long while: output released" 330
  check "the notification of $paused_on is still posted" media_notified
  check "one card shows $paused_on" wait_until 10 cards_are "live $paused_on"
  check "media3's foreground timeout passes ten minutes into the pause" waitfor_log "past media3's foreground timeout" 330
  # What Android does by itself a minute after a service leaves the foreground, now.
  adb shell am make-uid-idle "$pkg"
  check "the service is still in the foreground" service_foreground
  check "the notification is still posted" media_notified
  adb logcat -c
  unlock_browse
  # SystemUI drops a resume answer without a title (MediaDataLoader: "Description incomplete").
  browse_dropped() { adb logcat -d -s MediaDataManager:D | grep -q "No MediaData result for resumption" && cards_are "live $paused_on"; }
  check "SystemUI's resume browse adds no second card" wait_until 15 browse_dropped
  echo "     cards: $(sysui_cards | tr '\n' ';')"
  card_button Play && tapnode content-desc Play
  check "play on the card sounds again" sounds 20
  adb shell cmd statusbar collapse
  adb shell cmd media_session dispatch pause >/dev/null; silent 10
  [ "$root_before" = 0 ] || { adb unroot >/dev/null; adb wait-for-device; }
fi

if want paused-card; then section "a paused card closes from the system's controls, and with the app"
  # A foreground card can be neither hidden nor swiped away on Android 13 and older: the paused card's
  # Close stops the session, whose card and foreground go. Closing the app from Recents with its queue
  # played to the end (still wanting to play) ends the service as a paused one does.
  "$app" play "album:$(mix_album)" >/dev/null; sounds 20
  adb shell input keyevent KEYCODE_HOME
  adb shell cmd media_session dispatch pause >/dev/null; silent 10
  check "the paused card offers Close" card_button Close
  # SystemUI reads custom actions in session order, even when the buttons specify slots.
  close_before_seal() {
    local actions
    actions=$(adb shell dumpsys media_session | grep 'custom actions=' | grep "mName='Close" | grep -o "mName='[^,]*" | head -2)
    [[ "$actions" == *"mName='Close"*favorites* ]]
  }
  check "the seal stays on the right when Close appears" wait_until 5 close_before_seal
  tapnode content-desc Close
  adb shell cmd statusbar collapse
  check "Close takes the notification down" wait_until 10 eval '! media_notified'
  check "and the service out of the foreground" wait_until 10 eval '! service_foreground'
  remember_settings autoFill
  "$app" set autoFill off >/dev/null
  "$app" launch >/dev/null
  "$app" play "$PLAIN" >/dev/null; sounds 20
  check "repeat is off" repeat_off
  "$app" do "seek $(( $(field durationMs) - 3000 ))" >/dev/null
  played_out() { stopped && [ "$(field playing)" = False ]; }
  check "the queue plays to its end" wait_until 15 played_out
  app_task() { adb shell am stack list | sed -n "s#.*taskId=\([0-9]*\): $pkg/.*#\1#p" | head -1; }
  close_app() { local task; task=$(app_task); [ -n "$task" ] && adb shell am stack remove "$task" && wait_until 10 eval '[ -z "$(app_task)" ]'; }
  check "the app closes from Recents" close_app
  check "the service leaves the foreground" wait_until 10 eval '! service_foreground'
  check "and ends" wait_until 10 eval '! service_runs'
  check "the notification is down" eval '! media_notified'
  # Removing the task during playback keeps the service. Stop without pausing first leaves
  # playWhenReady set, but the idle service should end when the reopened task goes away.
  "$app" launch >/dev/null
  "$app" play "$PLAIN" >/dev/null
  check "the reopened app plays again" sounds 20
  check "the service enters the foreground" wait_until 10 service_foreground
  check "the app closes during playback" close_app
  "$app" launch >/dev/null
  check "music keeps playing across task removal" playing_audio
  adb shell cmd media_session dispatch stop >/dev/null
  check "Stop silences the track" silent 10
  check "Stop takes the service out of the foreground" wait_until 10 eval '! service_foreground'
  check "the app closes from Recents after Stop" close_app
  check "the idle playback service ends" wait_until 10 eval '! service_runs'
  # The sections after this one, and the settings put back, need the app up again.
  "$app" launch >/dev/null
  restore_settings
fi

if want car-art; then section "the car's mosaic when a cover is unavailable"
  covers=$(api getAlbumList2 "&type=newest&size=20" | python3 -c '
import json,sys
albums=json.load(sys.stdin)["subsonic-response"]["albumList2"].get("album",[])
ids=list(dict.fromkeys(a["coverArt"] for a in albums if a.get("coverArt")))[:4]
assert len(ids)==4, "four distinct fixture covers are needed"
print("|".join(ids))')
  art_log=$(mktemp)
  before=$(adb logcat -d -v brief -s noricar:I | wc -l | tr -d ' ')
  "$app" do "car art $covers" >/dev/null
  car_art_done() {
    adb logcat -d -v brief -s noricar:I | tail -n "+$((before + 1))" > "$art_log"
    grep -Fq "done art $covers" "$art_log"
  }
  check "the artwork provider's pictures decode" wait_until 20 car_art_done
  check "a missing cover keeps the other three in their quadrants" grep -Fq "kept=true" "$art_log"
  rm -f "$art_log"
fi

if want album-page; then section "the album page answers for its own queue"
  # The hero's pills answer for the queue the page started: Play becomes Pause while that queue sounds,
  # and Shuffle always starts a fresh shuffled queue. What each press means is the host's
  # a_page_shuffle_starts_a_fresh_shuffled_queue; here the taps on the real screen. Picked: an
  # album whose songs all run past a minute, all the server's own, and not the one playing now.
  "$app" wake >/dev/null
  aid=""; playing_title=$(field title)
  if [ "$NORI_E2E_SERVER" = local ]; then
    aid=$(mix_album)
  else
    for a in $(api getAlbumList2 "&type=recent&size=25" | python3 -c "
import sys,json
for x in json.load(sys.stdin)['subsonic-response']['albumList2'].get('album',[]):
    if not x['id'].startswith('ext-') and x.get('songCount',0) >= 2: print(x['id'])"); do
      d=$(api getAlbum "&id=$a" | python3 -c "
import sys,json
s=json.load(sys.stdin)['subsonic-response']['album']['song']
t='''$playing_title'''
print(0 if any(x.get('title')==t or x['id'].startswith('ext-') or x.get('suffix')=='Remote' for x in s) else min(x.get('duration',0) for x in s))" 2>/dev/null)
      [ "${d:-0}" -ge 60 ] && { aid=$a; break; }
    done
  fi
  if [ -z "$aid" ]; then
    echo "     (no album of songs a minute or more long; nothing to tap at)"
  else
    # "pause" toggles: a section before may have left it paused.
    [ "$(field playing)" = True ] && "$app" do pause >/dev/null
    wait_for playing False 10 >/dev/null
    "$app" open "album/$aid" >/dev/null
    check "the pill reads Play before the album is played" wait_until 8 pill_is Play
    read -r w h < <(ui | grep -oE 'bounds="\[0,0\]\[[0-9]+,[0-9]+\]"' | head -1 | grep -oE '[0-9]+' | tail -2 | tr '\n' ' ')
    adb shell input swipe $((w / 4)) $((h / 4)) $((w * 4 / 5)) $((h / 4)) 800
    left_album() { local r; r=$(field route); [ -n "$r" ] && [[ "$r" != album/* ]]; }
    check "a slow swipe right on the page goes back" wait_until 8 left_album
    "$app" open "album/$aid" >/dev/null
    wait_until 8 pill_is Play
    name=$(api getAlbum "&id=$aid" | python3 -c "import json,sys; print(json.load(sys.stdin)['subsonic-response']['album']['name'])")
    check "holding the album's own title opens the album's menu" holdtext "$name"
    check "the album's menu offers Add to queue" wait_until 8 on_screen 'text="Add to queue"'
    adb shell input keyevent 4
    track=$(api getAlbum "&id=$aid" | python3 -c "import json,sys; print(json.load(sys.stdin)['subsonic-response']['album']['song'][0]['title'])")
    scrolled_to "text=\"$track\""
    check "holding a track opens its song menu" "$here/ui-dump.sh" --long-click text "$track"
    check "the hold menu offers Play next" wait_until 8 on_screen 'text="Play next"'
    adb shell input keyevent 4
    scrolled_to 'text="Play"' up
    "$app" play "album:$aid" >/dev/null; sounds 20
    check "the pill reads Pause while this album is what sounds" wait_until 8 pill_is Pause
    was=$(field shuffle)
    tapnode content-desc Shuffle
    check "shuffle starts this page's queue and lights ($was -> True)" wait_for shuffle True 8
    check "and the pill stays Pause over the queue it started" wait_until 5 pill_is Pause
    tapnode content-desc Shuffle
    check "a second press starts it shuffled afresh, shuffle still on" wait_for shuffle True 8
    check "and the pill is still Pause" wait_until 5 pill_is Pause
    tapnode text Pause
    check "the pill pauses playback" wait_for playing False 8
    check "and reads Play again" wait_until 5 pill_is Play
    pos=$(field positionMs)
    tapnode text Play
    check "Play picks the queue up where it stopped (from $pos ms)" wait_for positionMs ">$((pos + 500))" 10
  fi
fi

if want artist-shuffle; then section "an artist's Shuffle after a paused queue starts at a song's start, heard"
  # media3 reads an unset start index from a controller as the song playing now at its place: a shuffled
  # start said that way began the new queue at the last one's place (PlayerConnection.play). Which song
  # starts is the core's (Playlist::set) and the engine's start is Rust's (start_past_the_end_is_heard).
  if [ "$NORI_E2E_SERVER" != local ]; then
    echo "     (the local server's seeded artists only)"
  else
    "$app" wake >/dev/null
    artist=$(api search3 "&artistCount=1&albumCount=0&songCount=0&query=Beta%20Band" | json '["searchResult3"]["artist"][0]["id"]')
    "$app" play "album:$(mix_album)" >/dev/null; sounds 20
    "$app" do "seek 40000" >/dev/null
    check "the last queue plays at 40 s" wait_for positionMs ">39000" 8
    "$app" do pause >/dev/null
    check "and pauses" wait_for playing False 8
    "$app" open "artist/$artist" >/dev/null
    tapnode content-desc Shuffle
    check "Shuffle plays the artist" wait_for artist "Beta Band" 8
    check "from its song's start, not the last queue's place" wait_for positionMs "<10000" 3
    check "and is heard, not loading" wait_for playing True 8
    check "nor loading a moment later" eval '[ "$(fields playing buffering | tr "\n" " ")" = "True False " ]'
  fi
fi

if want bridge; then section "the offline bridge"
  # A long library album, started while online and paused at once. Offline, a skip past what was fetched
  # ahead cannot play; with the bridge on, downloads play instead, and the album comes back with the
  # network. Which song is parked and where the album comes back is the core's (bridge.rs, and
  # a_bridge_is_started_and_undone_over_the_core_queue); here the network really going and coming.
  # Something has to be downloaded to stand in: the smoke's download, or this one.
  if [ "$(field downloaded)" = 0 ]; then
    "$app" do "download song:$id" >/dev/null; wait_for downloaded ">0" 60 >/dev/null
  fi
  "$app" set bridgeOffline true >/dev/null
  # Nothing of the album may already be on the phone: a song in the stream cache or downloaded plays
  # offline, rightly, and then there is nothing to bridge. What the phone holds is read from its database.
  "$app" set clearStreamCache true >/dev/null
  dl=$(mktemp -d)
  for f in nori.db nori.db-wal nori.db-shm; do adb exec-out run-as "$pkg" cat files/$f > "$dl/$f" 2>/dev/null; done
  python3 -c "
import sqlite3
c=sqlite3.connect('$dl/nori.db')
print('\n'.join(r[0] for r in c.execute('select id from downloads')))" > "$dl/held" 2>/dev/null
  if [ "$NORI_E2E_SERVER" = local ]; then candidates=$(mix_album); else
    candidates=$(api getAlbumList2 "&type=random&size=100" | python3 -c "
import sys,json
for a in json.load(sys.stdin)['subsonic-response']['albumList2'].get('album',[]):
    if not a['id'].startswith('ext-') and a.get('songCount',0) >= 10: print(a['id'])"); fi
  bid=$(for a in $candidates; do api getAlbum "&id=$a" | python3 -c "
import sys,json
held=set(open('$dl/held').read().split())
s=json.load(sys.stdin)['subsonic-response']['album']['song']
own=all(not x['id'].startswith('ext-') and x.get('suffix')!='Remote' for x in s)
print('$a' if own and len(s)>=10 and not any(x['id'] in held for x in s) else '')"; done | grep . | head -1)
  rm -rf "$dl"
  if [ -n "$bid" ]; then
    "$app" play "album:$bid" >/dev/null; wait_for playing True 20 >/dev/null; "$app" do pause >/dev/null
    offline
    for _ in 1 2 3 4 5 6; do "$app" do next >/dev/null; done
    check "downloads stand in while the server is out of reach" wait_for bridging True 30
    check "and they play" sounds 20
    online
    check "the album comes back with the network" wait_for bridging False 30
    "$app" do pause >/dev/null
  else
    echo "     (no library album of ten songs with nothing of it downloaded)"
  fi
  "$app" set bridgeOffline false >/dev/null
fi

if want download-notification; then section "the download queue from its notification"
  # The notification's tap is this intent; the app is already running, so it arrives as a new intent.
  "$app" open home >/dev/null
  adb shell am start -a dev.nori.music.OPEN_DOWNLOADS -n "$pkg/dev.nori.music.app.MainActivity" >/dev/null 2>&1
  check "tapping the download notification opens the queue" wait_for route downloads 8
fi

if want background-download; then section "a download that starts while nori is away from the screen"
  # A kept playlist's change and the car ask for downloads then. Android refuses their service the foreground,
  # which ended the app; nori downloads without it, and has its notification again once on screen.
  dl=$(song_id "Long Track 03")
  worker_in_front() { adb shell dumpsys activity services "$pkg" | tr -d '\r' | awk '/ServiceRecord/{w=/DownloadWorker/} w&&/isForeground=true/{f=1} END{exit !f}'; }
  # Music left playing by another section would let nori start it.
  adb shell am force-stop "$pkg"
  app_up >/dev/null; "$app" open home >/dev/null
  "$app" do "undownload song:$dl" >/dev/null
  check "the song starts with no download" wait_until 10 download_is "$dl" absent
  adb shell input keyevent KEYCODE_HOME
  # Android goes on allowing it for some seconds after the app has left.
  SECONDS=0; away_long() { [ "$SECONDS" -ge 12 ]; }
  wait_until 20 away_long
  watch_from_now
  background_since=$(device_now)
  slowed=1; curl -s "$URL/_slow?ids=$dl" >/dev/null
  "$app" do "download song:$dl" >/dev/null
  check "Android refuses the service the foreground" waitfor_log "downloads stay in the background" 15
  check "and the download runs all the same" wait_for dlActive ">0" 10
  "$app" start >/dev/null
  check "back on screen, its notification is up" wait_until 10 worker_in_front
  curl -s "$URL/_slow?ids=" >/dev/null; slowed=0
  check "and the song is downloaded" wait_until 60 download_is "$dl" saved
  check "nothing crashed" test "$(dropbox_since data_app_crash "$background_since")" = 0
  "$app" do "undownload song:$dl" >/dev/null
fi

if want mobile-data; then section "a download asked for on mobile data waits for a yes"
  # Whether the phone is on mobile data is Android's (ConnectivityManager); asking first is the app's.
  check "the emulator starts on Wi-Fi" wait_until 30 active_network WIFI
  dl=$(song_id "Long Track 02")
  "$app" do "undownload song:$dl" >/dev/null
  check "the song starts with no download" wait_until 10 download_is "$dl" absent
  "$app" open home >/dev/null
  "$app" do "download song:$dl" >/dev/null
  check "on Wi-Fi it downloads without asking" wait_until 60 download_is "$dl" saved
  check "and nothing asks" off_screen 'text="Download on mobile data?"'
  "$app" do "undownload song:$dl" >/dev/null
  check "the previous download was removed" wait_until 10 download_is "$dl" absent
  adb shell svc wifi disable; adb shell svc data enable
  check "the emulator is on mobile data" wait_until 30 active_network MOBILE
  "$app" do "download song:$dl" >/dev/null
  check "on mobile data it asks first" wait_until 10 on_screen 'text="Download on mobile data?"'
  check "and has not downloaded" download_is "$dl" absent
  # The song sent slowly keeps the download's connection busy past the switch to Wi-Fi; once done, the
  # connection goes back to the pool. A request on Wi-Fi taking it would wait out its timeout: Android lets
  # the app send nothing more over mobile data once Wi-Fi is the default network.
  slowed=1; curl -s "$URL/_slow?ids=$dl" >/dev/null
  tapnode text "Download"
  check "a yes starts it" wait_for dlActive ">0" 10
  online
  check "it is still coming over mobile data when Wi-Fi takes over" download_is "$dl" queued
  curl -s "$URL/_slow?ids=" >/dev/null; slowed=0
  check "and then done" wait_until 60 download_is "$dl" saved
  check "and Wi-Fi is back" active_network WIFI
  "$app" do "undownload song:$dl" >/dev/null
  check "the previous download was removed" wait_until 10 download_is "$dl" absent
  "$app" do "download song:$dl" >/dev/null
  check "the next download starts at once, not on the connection kept from mobile data" wait_until 15 download_is "$dl" saved
  # A connection kept from mobile data is no use once Wi-Fi takes over: the next request would still go
  # over mobile data or, with it gone, wait out its read timeout (30 s) on a network that is no more.
  "$app" do "undownload song:$dl" >/dev/null
  check "the previous download was removed" wait_until 10 download_is "$dl" absent
  adb shell svc data disable
  "$app" do "download song:$dl" >/dev/null
  check "with mobile data gone, the next download starts at once" wait_until 15 download_is "$dl" saved
  "$app" do "undownload song:$dl" >/dev/null
  check "the previous download was removed" wait_until 10 download_is "$dl" absent
  # No network at all is no mobile data: the download waits for a network without asking. Asked from its row
  # on the album page opened before the network goes, as a person would: `do download` looks the song up on
  # the server first.
  "$app" open "album/$(mix_album)" >/dev/null
  scrolled_to 'text="Long Track 02"'
  adb shell svc wifi disable
  check "the emulator has no network" wait_until 30 no_network
  "$here/ui-dump.sh" --long-click text "Long Track 02" >/dev/null 2>&1 && tapnode content-desc Download
  check "with no network the download is queued" wait_until 10 download_is "$dl" queued
  check "and nothing asks about mobile data" off_screen 'text="Download on mobile data?"'
  adb shell svc wifi enable
  check "and it downloads once Wi-Fi is back" wait_until 60 download_is "$dl" saved
  adb shell svc data enable
  "$app" do "undownload song:$dl" >/dev/null
fi

if want no-internet; then section "a download runs on a network that reaches only the server"
  # A home network with nothing but the server is one Android never validates (its probes go to Google);
  # media3's network requirement waits for a validated one. no_internet makes the emulator's Wi-Fi such a
  # network, with mobile data off and the server still in reach.
  dl=$(song_id "Long Track 04")
  "$app" do "undownload song:$dl" >/dev/null
  check "the song starts with no download" wait_until 10 download_is "$dl" absent
  no_internet
  check "the Wi-Fi is up and not validated" wait_until 60 unvalidated_wifi
  host=$(printf '%s' "$APP_URL" | sed -E 's#https?://##; s#[/:].*##')
  pings() { adb shell "ping -c 1 -W 1 $host" >/dev/null 2>&1; }
  check "the server is in reach" wait_until 30 pings
  "$app" do "download song:$dl" >/dev/null
  check "the song downloads" wait_until 60 download_is "$dl" saved
  internet_again
  check "and the Wi-Fi is validated again" wait_until 60 validated_wifi
  "$app" do "undownload song:$dl" >/dev/null
fi

if want downloads; then section "downloads run side by side through media3 and survive a force stop"
  # How the batch is counted, its speed and time left are transfers.rs; here media3 running them.
  # Choose one untouched album. The server supplies the expected songs independently of the phone.
  held=$(download_rows 'distinct album_id' '1') || exit 1
  if [ "$NORI_E2E_SERVER" = local ]; then
    # Keep the Long Album free for the offline bridge.
    listing="&type=alphabeticalByName&size=500"; minimum=3; held+=$'\n'"$(mix_album)"
  else
    listing="&type=random&size=100"; minimum=6
  fi
  candidates=$(api getAlbumList2 "$listing" | python3 -c '
import sys,json
held=set(sys.argv[1].splitlines())
for album in json.load(sys.stdin)["subsonic-response"]["albumList2"].get("album",[]):
    if album.get("songCount",0)>=int(sys.argv[2]) and album["id"] not in held and not album["id"].startswith("ext-"):
        print(album["id"])' "$held" "$minimum") || exit 1
  expected=""
  for a in $candidates; do
    expected=$(api getAlbum "&id=$a" | python3 -c '
import sys,json
songs=json.load(sys.stdin)["subsonic-response"]["album"]["song"]
if len(songs)>=int(sys.argv[1]) and all(not s["id"].startswith("ext-") and s.get("suffix")!="Remote" for s in songs):
    for song in songs: print(song["id"])' "$minimum" | sort) || exit 1
    [ -z "$expected" ] || break
  done
  if [ -n "$expected" ]; then
    album_filter="album_id=$(sql_text "$a")"
    album_is() {
      local ids
      ids=$(download_rows id "$album_filter and done=$1" | sort) && [ "$ids" = "$expected" ]
    }
    # Only live notifications count. Downloads used to replace playback's notification (1001).
    download_notified() { adb shell cmd notification list | grep -F -e "|$pkg|2001|" -e "|$pkg|2002|" >/dev/null; }
    if [ "$NORI_E2E_SERVER" = local ]; then
      # Keep the small fixture files in flight until the force stop.
      slowed=1
      curl -fsS -G "$URL/_slow" --data-urlencode "ids=$(paste -sd, - <<< "$expected")" >/dev/null || exit 1
      "$app" do "download album:$a" >/dev/null
      check "several songs download at once" wait_for dlActive ">1" 10
      check "the download notification posts under its own id" wait_until 10 download_notified
    else
      # A real server has no throttle. Queue from the loaded page without a network,
      # so even the smallest album still has work when Android stops the app.
      "$app" open "album/$a" >/dev/null
      check "the album offers Download" wait_until 20 on_screen 'content-desc="Download"' || exit 1
      offline || exit 1
      check "the album accepts Download offline" tapnode content-desc Download || exit 1
      check "the entire album waits for a network" wait_until 20 album_is 0 || exit 1
    fi
    check "the app is force-stopped with downloads pending" adb shell am force-stop "$pkg"
    check "the stopped app has unfinished songs in this album" test -n "$(download_rows id "$album_filter and done=0")"
    if [ "$NORI_E2E_SERVER" = local ]; then
      curl -fsS "$URL/_slow?ids=" >/dev/null || exit 1; slowed=0
    fi
    check "the app restarts" app_up
    if [ "$NORI_E2E_SERVER" = local ]; then
      resumed() { [ "$(field dlActive)" -gt 0 ] 2>/dev/null || album_is 1; }
      check "after a force stop the queue picks up again" wait_until 15 resumed
    else
      # Only the throttled fixture guarantees overlapping transfers last long enough to sample.
      check "the server is back in reach" online
      check "the download notification posts under its own id" wait_until 45 download_notified
    fi
    check "every song in the interrupted album finishes" wait_until 180 album_is 1
    check "the download queue drains" wait_for downloading 0 10
    # Leave this local fixture available for the next run.
    if [ "$NORI_E2E_SERVER" = local ]; then "$app" do "undownload album:$a" >/dev/null; fi
  else
    echo "     no library-only album with work left found; skipped"
  fi
fi

if want download-albums; then section "downloaded albums on the phone and through the car's media browser"
  album_id=$(mix_album); first_id=$(song_id "Long Track 01"); third_id=$(song_id "Long Track 03")
  car_log=$(mktemp)
  "$app" do "undownload album:$album_id" >/dev/null
  removed_album() { car_read downloads && ! grep -Fq "downloaded:$album_id |" "$car_log"; }
  check "the fixture album starts without saved tracks" wait_until 20 removed_album
  before=$(field downloaded)
  "$app" do "download song:$first_id" >/dev/null
  check "the first fixture track finishes through media3" wait_for downloaded ">$before" 60
  "$app" do "download song:$third_id" >/dev/null
  check "the second fixture track finishes through media3" wait_for downloaded ">$((before + 1))" 60
  check "the car can read its downloads tab" car_read downloads
  check "the car lists the saved album as a folder" grep -Fq "downloaded:$album_id | Long Album" "$car_log"
  check "the car opens the saved tracks" car_read "downloaded:$album_id"
  check "only downloaded tracks appear in the album" python3 - "$car_log" "$first_id" "$third_id" <<'CAR'
import re,sys
text=open(sys.argv[1]).read()
ids=re.findall(r': at\|\d+\|\d+\|downloaded:[^|]+\|([^ ]+) \|',text)
assert ids == sys.argv[2:], ids
CAR
  # A tap on the song already current resumes it as it was and opens the player (ActionsViewModel.tap);
  # an earlier section can leave this album's first track there, so another song is current.
  "$app" play "$OTHER" >/dev/null; wait_for playing True 20 >/dev/null; "$app" do pause >/dev/null
  "$app" open library >/dev/null
  # Once there: the library left names the album too, and tapping it opens its own page.
  downloads_open() { tapnode content-desc Downloads && wait_until 8 on_screen 'text="Downloads"'; }
  check "the library's Downloads place opens its page" downloads_open
  check "the phone lists the saved album" wait_until 10 on_screen 'text="Long Album"'
  check "the phone opens the downloaded album" tapnode text "Long Album"
  check "the album uses its downloaded page" wait_for route "downloaded/{id}" 8
  check "its saved tracks appear on the phone" scrolled_to 'text="Long Track 01"'
  # The song an earlier section left playing is named in the now playing bar; only a row of the page counts.
  # A row under the now playing bar is not in the tree, so the saved track after the unsaved one is
  # scrolled clear of it first.
  unsaved_absent() {
    scrolled_to 'text="Long Track 03"' || return 1
    local rows; rows=$(ui | grep -o 'text="Long Track 02"' | wc -l)
    [ "$(field title)" = "Long Track 02" ] && rows=$((rows - 1))
    [ "$rows" -le 0 ]
  }
  check "unsaved tracks are absent on the phone" unsaved_absent
  offline
  check "a saved album track can be tapped offline" tapnode text "Long Track 01"
  check "a saved album track plays offline" sounds 10
  online
  was_starred=$(starred_on_server "$first_id")
  # The star is sent once the song is read, over a network just back: the car is asked once it landed.
  star_landed() { [ "$(starred_on_server "$first_id")" = True ]; }
  [ "$was_starred" = True ] || { "$app" do "star song:$first_id" >/dev/null; wait_until 20 star_landed; }
  check "the car's Favorites tab loads" car_read starred
  check "the favorite crosses the native media browser" grep -Fq "|starred|$first_id |" "$car_log"
  [ "$was_starred" = True ] || "$app" do "star song:$first_id" >/dev/null
  # The downloaded album's page is still open: once none of its tracks are saved it shows the album itself.
  check "the downloaded album's page is still open" wait_for route "downloaded/{id}" 8
  app_pid=$(adb shell pidof "$pkg" | tr -d '\r')
  "$app" do "undownload album:$album_id" >/dev/null
  check "removing the saved tracks removes the album folder" wait_until 20 removed_album
  check "emptying the open downloaded album does not crash the app" test "$(adb shell pidof "$pkg" | tr -d '\r')" = "$app_pid"
  check "the emptied album's page stays open" wait_for route "downloaded/{id}" 8
  check "it shows the album's unsaved tracks" scrolled_to 'text="Long Track 02"'
  rm -f "$car_log"
fi

if want foryou; then section "for you: favourites and mixes open as pages"
  # What a mix page shows, read from the screen: "<count>|<title>@<x>,<y>|..." for the song count in its
  # caption and every fully visible row title (rows sit below the caption and above the mini player or the
  # tabs, their title over their artists). Which songs a mix holds, and that it stays the same when opened
  # again, is mixes.rs.
  page() {
    ui | python3 -c "
import sys,re
nodes=[(t,d,*map(int,b)) for t,d,b in ((m.group(1),m.group(2),re.findall(r'\d+',m.group(3))) for m in re.finditer(r'text=\"([^\"]*)\"[^>]*content-desc=\"([^\"]*)\"[^>]*bounds=\"([^\"]*)\"',sys.stdin.read()))]
caption=next((n for n in nodes if re.match(r'\d+ songs? ',n[0])),None)
count=int(caption[0].split()[0]) if caption else 0
top=caption[5] if caption else 0
bar=min([y1 for t,d,x1,y1,x2,y2 in nodes if d in ('Now playing bar','Home')],default=10**6)
rows=[n for n in nodes if n[0] and n[3]>=top and n[5]<=bar]
titles=[n for i,n in enumerate(rows) if i%2==0]
print('|'.join([str(count)]+['%s@%d,%d'%(t,(x1+x2)//2,(y1+y2)//2) for t,d,x1,y1,x2,y2 in titles]))"
  }
  # The caption dragged slowly (no fling) up to a quarter of the screen's height, for three rows under it on
  # a short screen.
  caption_up() {
    local size w h y
    size=$(adb shell wm size | grep -oE '[0-9]+x[0-9]+' | tail -1); w=${size%x*}; h=${size#*x}
    y=$(ui | python3 -c "
import sys,re
m=re.search(r'text=\"\d+ songs? [^\"]*\"[^>]*bounds=\"\[\d+,(\d+)\]',sys.stdin.read())
print(m[1] if m else '')")
    [ -n "$y" ] || return 1
    [ "$y" -le $((h / 4)) ] || adb shell input swipe $((w / 2)) "$y" $((w / 2)) $((h / 4)) 1500
  }
  count_is() { [ "$(page | cut -d'|' -f1)" = "$1" ]; }
  starred_count() { api getStarred2 | python3 -c "
import sys,json
d=json.load(sys.stdin)['subsonic-response'].get('starred2',{})
print(sum(1 for s in d.get('song',[]) if not s.get('isExternal') and not s['id'].startswith(('ext-','pl-'))))"; }
  "$app" open mix/favourites >/dev/null
  check "the favourites tile opens its page" wait_for route "mix/{id}" 8
  server=$(starred_count)
  check "it lists the songs the server has starred (server $server)" wait_until 8 count_is "$server"
  star_delta=$([ "$(starred_on_server "$id")" = True ] && echo -1 || echo 1)
  "$app" do "star song:$id" >/dev/null
  check "toggling a favorite updates the open page" wait_until 10 count_is "$((server + star_delta))"
  "$app" do "star song:$id" >/dev/null   # put it back
  check "restoring the favorite restores the open page" wait_until 10 count_is "$server"
  if [ "$NORI_E2E_SERVER" = local ]; then
    # A fresh fixture profile needs album rows in its local index for Discover.
    "$app" open "album/$(mix_album)" >/dev/null
    check "the fixture album loads" scrolled_to 'text="Long Track 01"'
  fi
  "$app" open mix/discover >/dev/null
  wait_until 8 bash -c "'$app' state | grep -q 'mix/{id}'"
  # A mix is drawn once a day and kept: today's may predate the album indexed above.
  tapnode content-desc "New mix"
  wait_until 15 caption_up
  first=""
  page_ready() { first=$(page) || return 1; [ -n "$(echo "$first" | cut -s -d'|' -f4)" ]; }
  wait_until 15 page_ready
  # What you see is what plays: a tap on the third row starts the whole mix at that row.
  n=$(echo "$first" | cut -d'|' -f1); third=$(echo "$first" | cut -s -d'|' -f4)
  if [ -n "$third" ]; then
    xy=${third##*@}; adb shell input tap "${xy%,*}" "${xy#*,}"
    tapped_queue() {
      "$app" state | python3 -c '
import json,sys
s=json.load(sys.stdin)
sys.exit(0 if s.get("title")==sys.argv[1] and s.get("index")==2 and s.get("queue")==int(sys.argv[2]) else 1)
' "${third%@*}" "$n"
    }
    check "tapping a row starts the whole mix at that song (${third%@*}, page $n)" wait_until 10 tapped_queue
    "$app" do pause >/dev/null
  else
    check "the mix has songs to play" false
  fi
fi

if want restored-seals; then section "a restored queue's seals as each account has its favorites now"
  # A saved queue holds each song's seal as it was when queued. That each source is asked for its own
  # favorites after a restore and corrects only its own songs is the core's (sources.rs
  # a_restored_queue_shows_the_favourites_listed_now); here the playback service asking as the process
  # starts, and the player's, the notification's and a list's seals reading the core's answer across JNI.
  if [ "$NORI_E2E_SERVER" != local ]; then
    echo "  NOTE  only against the local server (NORI_E2E_SERVER=local), where it makes a second account"
  else
    # The group's second member: this device's second fixture account, made as tools/dev-user.py makes
    # them, with their password (nori-e2e).
    user2="$USER-two"; pass2=nori-e2e; group=nori-e2e-seals
    check "the second account exists" python3 "$here/with-resource.py" local-server python3 "$here/dev-user.py" "$user2"
    x=$(song_id "Long Track 10"); y=$(song_id "Long Track 11"); z=$(song_id "Long Track 12")
    # Account $1's (password $2) seal on song $3 set to $4 on the server.
    set_seal() { local USER="$1" PASS="$2"; api "$([ "$4" = True ] && echo star || echo unstar)" "&id=$3" >/dev/null; seal_is "$@"; }
    # Each "<user> <password> <song> <True|False>" given.
    seals() { local s; for s in "$@"; do set_seal $s || return 1; done; }
    # Each account's seals on the three songs, put back at the end (by cleanup_feature if the run stops).
    seals_before=()
    for who in "$USER $PASS" "$user2 $pass2"; do
      for song in "$x" "$y" "$z"; do seals_before+=("$who $song $(seal_of $who "$song")"); done
    done
    # Home's For you, up as the app starts, reads the favorites too: kept for less than two minutes
    # (cache_policy.rs BROWSE), it takes them as kept, and only the restored queue asks the server.
    keep_favorites() { "$app" open mix/favourites >/dev/null; wait_for route "mix/{id}" 8 >/dev/null; }

    # One account, both ways: only the restore's correction unseals a song queued sealed.
    check "the fixture's profile is in use" wait_for user "$USER" 10
    check "song A unsealed on the server" set_seal $USER $PASS "$x" False
    "$app" play "song:$x" >/dev/null
    check "song A is the current song" wait_for title "Long Track 10" 20
    paused_on
    check "queued unsealed, the player's seal is open" wait_for starred False 10
    keep_favorites
    adb shell am force-stop "$pkg"
    check "sealed on the server while the app is stopped" set_seal $USER $PASS "$x" True
    relaunch
    check "the queue comes back on song A" wait_for title "Long Track 10" 30
    check "the player's seal fills" wait_for starred True 15
    check "the notification's seal fills" wait_until 10 notification_is True
    "$app" play "song:$x" >/dev/null
    wait_for playing True 20 >/dev/null; paused_on
    check "queued sealed, the player's seal is filled" wait_for starred True 10
    keep_favorites
    adb shell am force-stop "$pkg"
    check "unsealed on the server while the app is stopped" set_seal $USER $PASS "$x" False
    relaunch
    check "the queue comes back on song A again" wait_for title "Long Track 10" 30
    check "the player's seal opens" wait_for starred False 15
    check "the notification's seal opens" wait_until 10 notification_is False

    # A group of two accounts, each asked for its own favorites: song A the first member's, B the second's.
    added_profiles="$group $user2"
    "$app" login "$APP_URL|$user2|$pass2" >/dev/null
    check "the second account signs in" wait_for user "$user2" 30
    "$app" do "group $group|$USER|$user2" >/dev/null
    check "a group of the two accounts is in use" wait_until 20 group_open
    # Each song is queued sealed by its own member, whose list alone can unseal it.
    check "before queueing, each member seals its own song and not the other's" \
      seals "$USER $PASS $x True" "$USER $PASS $y False" "$user2 $pass2 $x False" "$user2 $pass2 $y True"
    "$app" play "song:$x@$USER" >/dev/null
    check "the first member's song A is current" wait_for title "Long Track 10" 20
    "$app" do "enqueue song:$y@$user2" >/dev/null
    check "the second member's song B is next" wait_until 10 bash -c "'$app' state | grep -q '\"upNext\":\"$y'"
    paused_on
    check "song A's seal is filled" wait_for starred True 10
    keep_favorites
    adb shell am force-stop "$pkg"
    check "while the app is stopped, each member unseals its own song and seals the other's" \
      seals "$USER $PASS $x False" "$USER $PASS $y True" "$user2 $pass2 $x True" "$user2 $pass2 $y False"
    relaunch
    check "the group's queue comes back on song A" wait_for title "Long Track 10" 30
    check "song A's seal opens, as its member has it" wait_for starred False 15
    check "the notification's seal opens for song A" wait_until 10 notification_is False
    "$app" do next >/dev/null
    check "song B is current" wait_for title "Long Track 11" 10
    check "song B's seal opens, as its member has it" wait_for starred False 10
    check "the notification's seal opens for song B" wait_until 10 notification_is False
    check "the fixture's profile is in use again, the group and the second account forgotten" forget_added

    # A list's seal follows the core: a row of the open album page, its song starred and unstarred.
    row_sealed_now() { ui | python3 -c "
import sys, xml.etree.ElementTree as ET
root = ET.fromstring(sys.stdin.read())
parent = {c: p for p in root.iter() for c in p}
node = next((n for n in root.iter('node') if n.get('text') == sys.argv[1]), None)
if node is None: sys.exit(2)
while node in parent and node.get('clickable') != 'true': node = parent[node]
print(any(n.get('content-desc') == 'Favorite' for n in node.iter('node')))" "$1"; }
    row_sealed() { [ "$(row_sealed_now "$1")" = "$2" ]; }
    check "song C unsealed on the server" set_seal $USER $PASS "$z" False
    "$app" open "album/$(mix_album)" >/dev/null
    check "the album page lists song C" scrolled_to 'text="Long Track 12"'
    check "song C's row has no seal" wait_until 5 row_sealed "Long Track 12" False
    "$app" do "star song:$z" >/dev/null
    check "starred, its row's seal shows on the open page" wait_until 10 row_sealed "Long Track 12" True
    check "and the server has it" wait_until 10 seal_is $USER $PASS "$z" True
    "$app" do "star song:$z" >/dev/null
    check "unstarred, its row's seal goes" wait_until 10 row_sealed "Long Track 12" False
    check "every seal is put back on the server" seals "${seals_before[@]}"
    seals_before=()
  fi
fi

if want group-rating; then section "a song rated from a group's song menu reaches its member's account"
  # A plugin's Subsonic call about a menu item goes to the member the item came from: the core's routing is
  # plugged.rs a_groups_rating_goes_to_the_songs_member; here the ratings plugin's stars in the player's
  # song menu, through the plugin host on the device, to the member's account on the server (#399).
  if [ "$NORI_E2E_SERVER" != local ]; then
    echo "  NOTE  only against the local server (NORI_E2E_SERVER=local), where it makes a second account"
  elif [ -z "$(plugin_package ratings)" ]; then
    echo "  NOTE  no ratings package in nori-plugins' dist: nothing to rate with"
  else
    user2="$USER-two"; pass2=nori-e2e; group=nori-e2e-ratings
    check "the second account exists" python3 "$here/with-resource.py" local-server python3 "$here/dev-user.py" "$user2"
    x=$(song_id "Long Track 10")
    # Account $1's (password $2) rating of song $3 on the server; rating_is: it reads $4.
    rating_of() { local USER="$1" PASS="$2"; api getSong "&id=$3" | python3 -c "import sys,json;print(json.load(sys.stdin)['subsonic-response']['song'].get('userRating',0))"; }
    rating_is() { [ "$(rating_of "$1" "$2" "$3")" = "$4" ]; }
    set_rating() { local USER="$1" PASS="$2"; api setRating "&id=$3&rating=$4" >/dev/null; rating_is "$@"; }
    rated_before=("$(rating_of $USER $PASS "$x")" "$(rating_of $user2 $pass2 "$x")")
    # Each account's rating of song A set to $1 and $2 on the server.
    ratings() { set_rating $USER $PASS "$x" "$1" && set_rating $user2 $pass2 "$x" "$2"; }
    check "song A unrated by either account on the server" ratings 0 0
    check "the ratings plugin installs from its file and turns on" test -n "$(plugin_from_file ratings)"
    added_profiles="$group $user2"
    "$app" login "$APP_URL|$user2|$pass2" >/dev/null
    check "the second account signs in" wait_for user "$user2" 30
    "$app" do "group $group|$USER|$user2" >/dev/null
    check "a group of the two accounts is in use" wait_until 20 group_open
    "$app" play "song:$x@$USER" >/dev/null
    check "the first member's song A is current" wait_for title "Long Track 10" 20
    paused_on
    "$app" open player >/dev/null
    tapnode content-desc More
    check "the song's menu has the ratings plugin's stars" wait_until 10 on_screen 'content-desc="Rating 4"'
    tapnode content-desc "Rating 4"
    check "four stars reach the song's member on the server" wait_until 15 rating_is $USER $PASS "$x" 4
    check "and the other member's account keeps its own" rating_is $user2 $pass2 "$x" 0
    adb exec-out screencap -p > "$here/../build/e2e/$ANDROID_SERIAL/group-rating.png"
    adb shell input keyevent 4
    check "the fixture's profile is in use again, the group and the second account forgotten" forget_added
    "$app" plugin reset >/dev/null
    ratings "${rated_before[@]}"
  fi
fi

if want group-headers; then section "a group's member behind a proxy that asks for a header, reached through its own clients"
  # Each member of a group has clients of its own over the one pool, with its headers, proxy and TLS, and a
  # request goes out through those of the member whose server it is for. Which member that is is Rust's
  # (transport.rs MemberHosts); here OkHttp's clients, media3's data sources for streams and downloads, and
  # the covers' transport choosing it. H sits behind a tools/header-proxy.py that lets only requests with
  # H's header through, P behind one that refuses any request carrying it; their logs, kept in
  # build/e2e/<serial>/, say what reached each.
  if [ "$NORI_E2E_SERVER" != local ]; then
    echo "  NOTE  only against the local server (NORI_E2E_SERVER=local), where it makes two accounts"
  else
    hu="$USER-head"; pu="$USER-plain"; hgroup=nori-e2e-headers; gate="X-Nori-Verify: secret"
    hlog="$here/../build/e2e/$ANDROID_SERIAL/group-headers-h.log"; plog="${hlog%-h.log}-p.log"
    mkdir -p "$(dirname "$hlog")"
    # A header proxy in front of the local Navidrome: its log $1, its port $2, then its options.
    header_proxy() {
      python3 "$here/header-proxy.py" "$2" http://localhost:4533 "$gate" ${3:+"$3"} > "$1" 2>&1 &
      header_proxies+=" $!"
      wait_until 10 curl -s -m 1 -o /dev/null "http://127.0.0.1:$2/rest/ping"
    }
    # Of log $1 from its line $2 on: a request to /rest/$3 (an ERE) went through, of song $4 if named; none
    # was refused. lines_of: how many lines it has now.
    passed() { awk -v from="$2" -v re="^OK [A-Z]+ /rest/($3)([.]view)?${4:+ id=$4}( |\$)" 'NR > from && $0 ~ re { found = 1 } END { exit !found }' "$1"; }
    refused_none() { awk -v from="$2" 'NR > from && /^REFUSED/ { refused = 1 } END { exit refused }' "$1"; }
    lines_of() { awk 'END { print NR }' "$1"; }
    hport=$(free_port)
    check "H's proxy is up" header_proxy "$hlog" "$hport"
    pport=$(free_port)
    check "P's proxy is up" header_proxy "$plog" "$pport" --refuse
    for who in "$hu" "$pu"; do
      check "account $who exists" python3 "$here/with-resource.py" local-server python3 "$here/dev-user.py" "$who"
    done
    added_profiles="$hgroup $hu $pu"
    # A song in the stream cache would need no request.
    "$app" set clearStreamCache true >/dev/null
    "$app" login "http://10.0.2.2:$pport|$pu|nori-e2e" >/dev/null
    check "P signs in" wait_for user "$pu" 30
    h0=$(lines_of "$hlog")
    "$app" do "signin http://10.0.2.2:$hport|$hu|nori-e2e|$gate" >/dev/null
    check "H signs in with its header" wait_for user "$hu" 30

    "$app" play "search:Far Song Two" >/dev/null
    check "alone, H's song found plays" wait_for title "Far Song Two" 20
    check "and advances" wait_for positionMs '>2000' 20
    check "its search went through with H's header" passed "$hlog" "$h0" search3
    check "and its stream" passed "$hlog" "$h0" stream
    check "nothing of H's alone was refused" refused_none "$hlog" "$h0"
    "$app" do pause >/dev/null

    hm=$(lines_of "$hlog"); pm=$(lines_of "$plog")
    "$app" do "group $hgroup|$hu|$pu" >/dev/null
    check "a group of H and P is in use" wait_until 20 group_open
    # Covers are kept by address, in memory and on disk: those H showed alone would need no request.
    adb shell am force-stop "$pkg"
    adb shell run-as "$pkg" rm -rf cache/art
    relaunch
    check "after a restart with no covers kept, the group is in use" wait_until 30 group_open
    "$app" play "search:Far Song Three" >/dev/null
    check "in the group, a search asks H's server with its header" wait_until 20 passed "$hlog" "$hm" search3
    check "and the song found plays" wait_for title "Far Song Three" 20
    hsong=$(song_id "Long Track 01")
    "$app" play "album:$(mix_album)@$hu" >/dev/null
    check "H's album is read from its server" wait_until 20 passed "$hlog" "$hm" getAlbum
    check "its first song is current" wait_for title "Long Track 01" 20
    check "and sounds" sounds 20
    check "and advances" wait_for positionMs '>3000' 20
    check "streamed from H's server" passed "$hlog" "$hm" stream "$hsong"
    check "a cover comes from H's server" wait_until 20 passed "$hlog" "$hm" getCoverArt
    check "H's server is told what plays" wait_until 20 passed "$hlog" "$hm" scrobble
    # Paused, so the album's second song is not the one current when P's is asked for.
    "$app" do pause >/dev/null
    was=$(seal_of "$hu" nori-e2e "$hsong"); flipped=$([ "$was" = True ] && echo False || echo True)
    "$app" do "star song:$hsong@$hu" >/dev/null
    check "a star of H's song reaches its server ($was -> $flipped)" wait_until 20 seal_is "$hu" nori-e2e "$hsong" "$flipped"
    "$app" do "star song:$hsong@$hu" >/dev/null
    check "and goes back" wait_until 20 seal_is "$hu" nori-e2e "$hsong" "$was"
    hdl=$(song_id "Pale Song"); before=$(field downloaded)
    "$app" do "download song:$hdl@$hu" >/dev/null
    check "a download of H's song finishes" wait_for downloaded ">$before" 60
    check "fetched from H's server" passed "$hlog" "$hm" "download|stream" "$hdl"
    "$app" do "undownload song:$hdl@$hu" >/dev/null
    wait_for downloaded "$before" 20 >/dev/null
    psong=$(song_id "Long Track 02")
    "$app" play "song:$psong@$pu" >/dev/null
    check "P's song is streamed from its server" wait_until 20 passed "$plog" "$pm" stream "$psong"
    check "and is current" wait_for title "Long Track 02" 20
    check "and advances" wait_for positionMs '>3000' 20
    check "nothing sent to P's server carried H's header" refused_none "$plog" "$pm"
    check "nothing of H's was refused since the group opened" refused_none "$hlog" "$hm"
    "$app" do pause >/dev/null
    check "the fixture's profile is in use again, the group, H and P forgotten" forget_added
    kill $header_proxies 2>/dev/null; header_proxies=""
  fi
fi

if want dac; then section "a USB DAC, faked"
  # A DAC cannot be plugged into an emulator, so the app is pointed at a mock one (ActionsViewModel,
  # "dac"). Which mode a DAC gets and why one cannot be fed is dac.rs; here what the platform does: offload
  # stands down when the device appears, and the track is opened in the DAC's own format.
  "$app" set autoMix off >/dev/null; "$app" set crossfadeSec 0 >/dev/null
  "$app" set headphoneSound OFF >/dev/null; "$app" set offload true >/dev/null; "$app" set eq false >/dev/null
  "$app" do "dac off" >/dev/null
  "$app" play "$PLAIN" >/dev/null; sounds 20
  check "offload is asked for on the phone's own output" wait_for offloadWanted True 10
  "$app" do "dac Mock DAC@44100/16,96000/24" >/dev/null
  check "offload stands down when a USB device appears" wait_for offloadWanted False 10
  check "the DAC is seen" wait_for dac "Mock DAC" 5
  check "audio keeps flowing to the DAC" bursts_continue
  "$app" set bitPerfect true >/dev/null; "$app" play "$PLAIN" >/dev/null; sounds 20
  check "bit-perfect engages on a mode the sink can write" wait_for bitPerfect True 10
  check "and says what the track was opened with" test -n "$(field dacTrack)"
  "$app" do "dac off" >/dev/null; "$app" set bitPerfect false >/dev/null
fi

if want device-sound; then section "a sound per output device"
  # The service switches the sound when the output changes, with no screen involved. A fake DAC stands in
  # for the device; "eq" in the state is the equalizer switch, which each device's sound sets. What a
  # device gets (flat, a profile, AutoEQ offered, applied or undone) is profiles.rs and device.rs; here the
  # platform's output events reaching it, both ways.
  dev="USB: Nori Check DAC"
  clean() {
    "$app" do "dac off" >/dev/null; "$app" set autoEqEnabled false >/dev/null
    "$app" set deleteProfile "nori check" >/dev/null; "$app" set forgetDevice "$dev" >/dev/null
  }
  clean   # a run that stopped half-way must not decide this one
  "$app" set eq false >/dev/null
  "$app" play "$PLAIN" >/dev/null; sounds 20
  "$app" set eq true >/dev/null; "$app" set saveProfile "nori check" >/dev/null; "$app" set eq false >/dev/null
  "$app" set deviceSound "$dev=profile:nori check" >/dev/null
  "$app" do "dac Nori Check DAC@44100/16" >/dev/null
  on_dev() { [ "$(fields output eq | tr '\n' '/')" = "$dev/True/" ]; }
  check "a device with a profile gets it on connect" wait_until 10 on_dev
  "$app" do "dac off" >/dev/null
  check "and the sound from before comes back without it" wait_for eq False 10
  clean   # nothing of the check stays in the device list or the profiles
fi

if want turn; then section "the app turned on its side and back"
  # The activity takes a turn itself (configChanges): the layout follows it only if the configuration the
  # app lays itself out by does. Started upright, then turned, as a phone is.
  "$app" open home >/dev/null
  check "the app is upright" wait_for wide False 10
  turned=1; adb shell settings put system accelerometer_rotation 0; adb shell settings put system user_rotation 1
  check "turned on its side, the app lays itself out across" wait_for wide True 10
  adb shell settings put system user_rotation 0; adb shell settings put system accelerometer_rotation 1; turned=0
  check "turned back, it is upright again" wait_for wide False 10
fi

if want sheets; then section "a sheet over the sideways player, the shade pulled down and put back"
  # The focused window decides whether the status bar shows. A sheet is a window of its own: unless it
  # asks for what the app asked for, the bar comes back over the sideways player, and goes and comes as
  # the shade takes the focus and gives it back, moving the sheet with the insets.
  status_bar_away() { adb shell dumpsys window | grep -m1 'InsetsSource.*type=statusBars' | grep -q 'visible=false'; }
  sheets_up() { [ "$(ui | grep -o 'text="Playing on"' | wc -l | tr -d ' ')" = "$1" ]; }
  sheet_at() { ui | grep -o 'text="Playing on"[^>]*bounds="[^"]*"' | grep -o 'bounds="[^"]*"'; }
  # Read a moment apart, as it slides in.
  sheet_still() { local at; at=$(sheet_at); sleep 0.3; [ -n "$at" ] && [ "$(sheet_at)" = "$at" ]; }
  "$app" set hideStatusBar SIDEWAYS >/dev/null; "$app" set remoteControl true >/dev/null
  "$app" play "$PLAIN" >/dev/null; sounds 20
  "$app" open player >/dev/null
  adb shell settings put system accelerometer_rotation 0; adb shell settings put system user_rotation 1
  check "the sideways player puts the status bar away" wait_until 10 status_bar_away
  "$app" open devices >/dev/null
  check "Playing on comes up" wait_until 10 on_screen 'text="Playing on"'
  wait_until 10 sheet_still; before=$(sheet_at)
  check "and leaves the status bar away" status_bar_away
  adb shell cmd statusbar expand-settings; wait_until 5 sheets_up 0
  adb shell cmd statusbar collapse
  check "Playing on is there once after the shade" wait_until 10 sheets_up 1
  check "the status bar is away again after the shade" wait_until 10 status_bar_away
  wait_until 10 sheet_still
  check "the sheet has not moved" test "$(sheet_at)" = "$before"
  adb shell input keyevent KEYCODE_BACK
  check "back closes the sheet" wait_until 10 off_screen 'text="Playing on"'
  adb shell settings put system user_rotation 0; adb shell settings put system accelerometer_rotation 1
  "$app" set remoteControl false >/dev/null
fi

if want search; then section "search: the keyboard's Search key, the kind chips and Back"
  search_since=$(device_now)
  # What the page holds and in what order is the core's, tested in Rust; the field's keyboard action,
  # the chips' taps and Back through the activity's dispatcher are Compose's.
  "$app" open search >/dev/null
  check "the search page opens" wait_for route search 10
  # The field's words are drawn over it, not its own: it is tapped where it is.
  read -r x1 y1 x2 y2 <<<"$(ui | grep -oE '<node [^>]*class="android.widget.EditText"[^>]*>' | head -1 | grep -oE 'bounds="[^"]*"' | grep -oE '[0-9]+' | tr '\n' ' ')"
  adb shell input tap $(((x1 + x2) / 2)) $(((y1 + y2) / 2))
  check "the field takes the keyboard" wait_until 10 field_focused
  # Both answers have the same heading. Wait for the song on that card before sending the next query.
  top_song() {
    ui | python3 -c '
import re, sys, xml.etree.ElementTree as ET
labels = (node.get("text") for node in ET.parse(sys.stdin).iter("node") if node.get("text"))
if "Top result" not in labels: sys.exit(1)
next(labels)  # kind
sys.exit(not re.fullmatch(sys.argv[1], next(labels)))' "$1" 2>/dev/null
  }
  fill_field "long track"
  check "the answer comes with a Long Track as its top result" wait_until 20 top_song 'Long Track \d\d'
  fill_field "lossless song"
  check "the newer answer replaces the old result" wait_until 20 top_song 'Lossless Song'
  fill_field "long track"
  check "the broader answer comes back" wait_until 20 top_song 'Long Track \d\d'
  check "the field accepts the keyboard's Search action" "$here/ui-dump.sh" --ime-enter
  keyboard_away() { adb shell dumpsys input_method | grep -q "mInputShown=false"; }
  check "the keyboard's Search key puts the keyboard away" wait_until 10 keyboard_away
  tapnode text "Albums"
  check "a kind picked shows that kind alone" wait_until 10 off_screen 'text="Top result"'
  check "with its albums" on_screen 'text="Long Album"'
  adb shell input keyevent KEYCODE_BACK
  check "Back goes to All" wait_until 10 on_screen 'text="Top result"'
  adb shell input keyevent KEYCODE_BACK
  check "Back again clears the search" wait_until 10 off_screen 'text="Top result"'
  check "and the query sent is a recent search" wait_until 10 on_screen 'text="Recent searches"'
  check "named as it was sent" on_screen 'text="long track"'
  check "search refreshes leave the app running" test "$(dropbox_since data_app_crash "$search_since")" = 0
  "$app" open home >/dev/null
fi

if want unopened; then section "a profile that does not open: the app stays up and opens it again"
  # That the core's open fails and opens again is Rust's; what is checked here is the app around it (the open
  # failing through open_fault_on): its start, the downloads, the playback service and the screen.
  home_back() { off_screen 'resource-id="profile-unopened"' && [ "$(field route)" = home ]; }
  service_up() { adb shell dumpsys activity services "$pkg" | grep -q 'PlaybackService'; }
  app_pid() { adb shell pidof "$pkg" | tr -d '\r'; }
  in_background() { off_screen "package=\"$pkg\""; }
  unopened_since=$(device_now)
  open_fault_on
  adb shell am force-stop "$pkg" >/dev/null 2>&1
  start_app
  check "the profile that did not open is shown" wait_until 20 unopened_shown
  unopened_pid=$(app_pid)
  # The start, the downloads' thread and the playback service have all asked for the profile by now.
  check "the playback service comes up meanwhile" wait_until 15 service_up
  check "the app still answers" wait_until 10 bash -c "'$app' state 2>/dev/null | grep -q '\"route\"'"
  check "in the same process ($unopened_pid)" test "$(app_pid)" = "$unopened_pid"
  open_fault_off
  check "the screen offers Try Again" tapnode text "Try Again"
  check "the profile opens on it, and Home shows" wait_until 20 home_back
  # Cleared while the app is in the background: back in front, it opens without a tap.
  open_fault_on
  adb shell am force-stop "$pkg" >/dev/null 2>&1
  start_app
  check "after a restart the profile again did not open" wait_until 20 unopened_shown
  unopened_pid=$(app_pid)
  adb shell input keyevent KEYCODE_HOME
  check "the app goes to the background" wait_until 10 in_background
  open_fault_off
  start_app
  check "back in front, the profile opens by itself" wait_until 20 home_back
  check "in the same process ($unopened_pid)" test "$(app_pid)" = "$unopened_pid"
  # The way out: the saved profiles under it, another opened on a tap, this one removed from its menu.
  if [ "$NORI_E2E_SERVER" != local ]; then
    echo "  NOTE  the way out only against the local server (NORI_E2E_SERVER=local), where it makes a second account"
  else
    gate_user="$USER-gate"
    check "the second account exists" python3 "$here/with-resource.py" local-server python3 "$here/dev-user.py" "$gate_user"
    added_profiles="$gate_user"
    "$app" login "$APP_URL|$gate_user|nori-e2e" >/dev/null
    check "a second profile signs in" wait_for user "$gate_user" 30
    open_fault_for "$gate_user"
    adb shell am force-stop "$pkg" >/dev/null 2>&1
    start_app
    check "the second profile does not open" wait_until 20 unopened_shown
    check "its gate lists the fixture's profile" wait_until 10 on_screen "text=\"$USER\""
    tapnode text "$USER"
    check "the fixture's profile opens on a tap" wait_for user "$USER" 30
    check "and Home shows, with no gate" wait_until 20 home_back
    "$app" do "use $gate_user" >/dev/null
    check "back on the second profile, the gate" wait_until 20 unopened_shown
    tapnode content-desc More
    tapnode text Remove
    check "Remove asks first" wait_until 10 on_screen 'text="What nori keeps for it on this device goes with it."'
    tapnode text Remove
    check "removed, the app goes on with the fixture's profile" wait_for user "$USER" 30
    check "and Home shows" wait_until 20 home_back
    added_profiles=""
    # The only profile saved doesn't open: removed, the app starts over at its welcome. The fixture's profile
    # signs in again after.
    open_fault_for "$USER"
    adb shell am force-stop "$pkg" >/dev/null 2>&1
    start_app
    check "the only profile does not open" wait_until 20 unopened_shown
    tapnode content-desc More
    tapnode text Remove
    tapnode text Remove
    # The welcome page has no test driver: the state read there is the player's alone, without loggedIn.
    check "removed, the first run's welcome" wait_until 20 on_screen 'text="Welcome to nori"'
    open_fault_off
    "$app" login "$APP_URL|$USER|$PASS" >/dev/null
    check "the fixture's profile signs in again" wait_for user "$USER" 30
  fi
  check "nothing crashed" test "$(dropbox_since data_app_crash "$unopened_since")" = 0
  check "nothing stopped answering" test "$(dropbox_since data_app_anr "$unopened_since")" = 0
fi

if want switch-queue; then section "each profile's queue kept across switches, a restart, Try Again and a removal"
  # The queue and its saving are the core's (crates/queue), one per profile's rows; here the playback service
  # around it: media3's items saved to the profile they were played on, let go of on a switch (quick ones,
  # one mid-song, the profile playing removed), each profile's own restored as it opens (at start, after a
  # switch, after Try Again), and a group opened again for a member change playing on.
  if [ "$NORI_E2E_SERVER" != local ]; then
    echo "  NOTE  only against the local server (NORI_E2E_SERVER=local), where it makes a second account"
  else
    user2="$USER-queue"; pass2=nori-e2e
    check "the second account exists" python3 "$here/with-resource.py" local-server python3 "$here/dev-user.py" "$user2"
    far_side=$(api search3 "&albumCount=1&songCount=0&artistCount=0&query=Far%20Side" | json '["searchResult3"]["album"][0]["id"]')
    check "B's album, Far Side, is found" test -n "$far_side"
    # The queue the player holds: its current song, length, place and the songs up next.
    queue_now() { fields title queue index upNext | tr '\n' '|'; }
    queue_is() { [ "$(queue_now)" = "$1" ]; }
    holds_queue() { [ "$(field queue)" -gt 0 ] 2>/dev/null; }
    # `never_within <s> <command...>`: the command does not succeed for that many seconds.
    never_within() { ! wait_until "$@"; }
    # The saved profile signed in as $1 put in use as the profile switcher does, with no server asked.
    use_profile() { "$app" do "use $1" >/dev/null; }
    # B in use with an empty player, for as long as a queue of A's would take to come.
    b_empty() { wait_for user "$user2" 30 && wait_for queue 0 20 && never_within 8 holds_queue; }
    # An album's songs only: no songs added as it runs out.
    remember_settings autoFill
    "$app" set autoFill off >/dev/null

    check "the fixture's profile (A) is in use" wait_for user "$USER" 10
    "$app" play "album:$(mix_album)" >/dev/null
    check "A plays the Long Album" wait_for playing True 20
    [ "$(field shuffle)" = False ] || "$app" do shuffle >/dev/null
    check "in the album's order" wait_for shuffle False 10
    "$app" do next >/dev/null
    check "A skips to its second song" wait_for title "Long Track 02" 10
    paused_on
    on_second() { [ "$(fields queue index | tr '\n' ' ')" = "12 1 " ]; }
    check "A's queue holds the twelve songs, on the second" wait_until 10 on_second
    queue_a=$(queue_now)

    added_profiles="$user2"
    "$app" login "$APP_URL|$user2|$pass2" >/dev/null
    check "a second account (B), with no queue saved, signs in" wait_for user "$user2" 30
    check "B's player is empty and stays so, without A's queue" b_empty
    use_profile "$USER"
    check "back on A, its queue is back" wait_until 30 queue_is "$queue_a"
    use_profile "$user2"
    check "on B again, still empty: A's queue was not saved to it" b_empty
    "$app" play "album:$far_side" >/dev/null
    check "B plays Far Side" wait_for playing True 20
    paused_on
    check "B's queue holds its three songs" wait_for queue 3 10
    queue_b=$(queue_now)
    check "B's queue is not A's" test "$queue_b" != "$queue_a"

    "$app" login "$APP_URL|$USER|$PASS" >/dev/null
    check "switched back to A" wait_for user "$USER" 30
    check "A's queue is back, on the same song" wait_until 30 queue_is "$queue_a"
    "$app" login "$APP_URL|$user2|$pass2" >/dev/null
    check "switched to B again" wait_for user "$user2" 30
    check "B's queue is back" wait_until 30 queue_is "$queue_b"

    adb shell am force-stop "$pkg"
    relaunch
    check "after a restart, B is in use" wait_for user "$user2" 30
    check "and its queue is in the player" wait_until 30 queue_is "$queue_b"

    open_fault_on
    adb shell am force-stop "$pkg"
    start_app
    check "started again, B does not open" wait_until 20 unopened_shown
    check "and the player holds no queue" wait_for queue 0 10
    open_fault_off
    check "the screen offers Try Again" tapnode text "Try Again"
    check "B opens on it, with its queue in the player" wait_until 30 queue_is "$queue_b"

    # Back and forth with no wait between: the last one's queue, never another's in it.
    use_profile "$USER"; use_profile "$user2"; use_profile "$USER"; use_profile "$user2"
    check "switched quickly back and forth, B is in use" wait_for user "$user2" 30
    check "with B's queue" wait_until 30 queue_is "$queue_b"
    use_profile "$USER"
    check "then on A, A's queue" wait_until 30 queue_is "$queue_a"

    # Played the moment B is switched to, from the app and from a controller (the car's browser): that
    # queue is B's, and A's stays A's.
    use_profile "$user2"; "$app" play "album:$(mix_album)" >/dev/null
    check "played as B was switched to, B holds that album" wait_for queue 12 20
    paused_on
    use_profile "$USER"
    check "A's queue is still A's" wait_until 30 queue_is "$queue_a"
    far_song=$(api getAlbum "&id=$far_side" | json '["album"]["song"][0]["id"]')
    far_title=$(api getAlbum "&id=$far_side" | json '["album"]["song"][0]["title"]')
    use_profile "$user2"; "$app" do "car play $far_song" >/dev/null
    check "played from the car as B was switched to, B plays Far Side's song" wait_for title "$far_title" 30
    paused_on
    queue_b=$(queue_now)
    use_profile "$USER"
    check "and A's queue is still A's" wait_until 30 queue_is "$queue_a"
    use_profile "$user2"
    check "B's is the car's" wait_until 30 queue_is "$queue_b"
    use_profile "$USER"
    check "back on A" wait_until 30 queue_is "$queue_a"

    # Switched mid-song: A's song stops with the switch, B's queue comes back without playing, and A's
    # place comes back with A. A few rounds: whether the queue restored inherited "playing" depended on
    # which of the switch and the engine's word that it stopped came first.
    plays_now() { [ "$(field playing)" = True ]; }
    for round in 1 2 3; do
      "$app" do resume >/dev/null
      check "A plays its second song (round $round)" wait_for playing True 20
      check "its place moving (round $round)" wait_for positionMs '>3000' 20
      left_at=$(field positionMs)
      use_profile "$user2"
      check "switched mid-song, B's queue is in the player (round $round)" wait_until 30 queue_is "$queue_b"
      check "and nothing plays, nor starts by itself (round $round)" never_within 8 plays_now
      use_profile "$USER"
      check "back on A, its queue is back (round $round)" wait_until 30 queue_is "$queue_a"
      check "at the place it was left (round $round)" wait_for positionMs ">$left_at" 10
    done

    # The profile playing removed: the first one left takes over, with its own queue.
    use_profile "$user2"
    check "on B, B's queue" wait_until 30 queue_is "$queue_b"
    "$app" do resume >/dev/null
    check "B plays" wait_for playing True 20
    "$app" forget "$user2" >/dev/null
    check "B removed as it plays, A takes over" wait_for user "$USER" 30
    check "with A's queue, none of B's songs" wait_until 30 queue_is "$queue_a"
    check "and nothing plays, nor starts by itself" never_within 8 plays_now

    # A member that is not the playing song's leaves the group in use: the group opens again as it plays.
    group=nori-e2e-queue; added_profiles="$group $user2"
    rewound() { [ "$(field positionMs)" -lt "$left_at" ] 2>/dev/null; }
    "$app" login "$APP_URL|$user2|$pass2" >/dev/null
    check "B signs in again" wait_for user "$user2" 30
    "$app" do "group $group|$USER|$user2" >/dev/null
    check "a group of A and B is in use" wait_until 20 group_open
    "$app" play "album:$far_side@$USER" >/dev/null
    check "the group plays A's Far Side" wait_for positionMs '>5000' 20
    queue_g=$(queue_now); left_at=$(field positionMs)
    "$app" forget "$user2" >/dev/null
    check "B leaves the group" wait_for members 1 20
    check "the song plays on, never back at its start" never_within 6 rewound
    check "its place moving on" wait_for positionMs ">$((left_at + 3000))" 10
    check "with the queue as it was" queue_is "$queue_g"
    check "the fixture's profile is in use again, the group forgotten" forget_added
  fi
fi

if want offline-launch; then section "the app started with no network answers at once, every time"
  # One start in about 25 stopped answering: the first frame came behind the profile's open on a busy phone.
  # Started cold this many times with no network, it never does. Opt-in: it takes minutes.
  launches=${NORI_OFFLINE_LAUNCHES:-30}
  home_shown() { [ "$(field route)" = home ]; }
  launch_since=$(device_now)
  offline
  for i in $(seq "$launches"); do
    adb shell am force-stop "$pkg" >/dev/null 2>&1
    adb shell am start -n "$pkg/dev.nori.music.app.MainActivity" >/dev/null 2>&1
    check "start $i shows Home" wait_until 30 home_shown || break
  done
  online
  check "no start stopped answering ($launches starts)" test "$(dropbox_since data_app_anr "$launch_since")" = 0
  check "and none crashed" test "$(dropbox_since data_app_crash "$launch_since")" = 0
fi

if want queue-panel; then section "the song playing, tapped in the queue"
  # Autofill (on by default) fills the queue as it starts; off, Clear below takes the one song enqueued.
  remember_settings autoFill
  "$app" set autoFill off >/dev/null
  "$app" set autoMix off >/dev/null
  "$app" play "$PLAIN" >/dev/null; "$app" do "enqueue $SONG" >/dev/null
  check "the song plays a few seconds" wait_for positionMs '>3000' 15
  "$app" do pause >/dev/null; check "paused" wait_for playing False 5
  # The position comes to rest a few ms after the pause shows.
  at=""
  position_settled() {
    local last=$at
    at=$(field positionMs) && [[ "$at" =~ ^[0-9]+$ ]] && [ "$at" = "$last" ]
  }
  check "the paused position settles" wait_until 5 position_settled
  "$app" open queue >/dev/null
  check "the queue opens" wait_until 10 on_screen 'content-desc="Shuffle"'
  check "it says Playing next once" test "$(ui | grep -oi 'text="Playing next"' | wc -l | tr -d ' ')" = 1
  queue_choices() {
    local pill=$1 choice="text=\"$2\"" setting=$3 value=$4
    tapnode text "$pill"
    if check "$pill offers its choices while off" wait_until 5 on_screen "$choice"; then
      adb shell input keyevent 4
      check "Back closes the $pill picker" wait_until 5 off_screen "$choice"
    fi
    check "$pill stays off without a choice" test "$(field "$setting")" = "$value"
  }
  queue_choices AutoMix DJ autoMix OFF
  queue_choices Autoplay "Add albums" autoFill off
  tapnode text "$(field title)"
  check "goes back to the player" wait_until 10 off_screen 'content-desc="Shuffle"'
  check "and stays where it was" test "$(field positionMs)" = "$at"
  # The playing row's bars are drawn by an island of their own that steps with the seek bar's (Islands.kt):
  # one that never joined the seek bar's steps stood still while the music played.
  "$app" do pause >/dev/null; check "plays again" wait_for playing True 5
  "$app" open queue >/dev/null
  check "the queue opens again" wait_until 10 on_screen 'content-desc="Shuffle"'
  shots="$here/../build/e2e/$ANDROID_SERIAL/queue"; mkdir -p "$shots"
  # The playing row's cover, left of its title (the first on screen; the player's own is below it), from two
  # screenshots taken one after the other: whether they differ.
  bars() {
    local tree
    tree=$(ui) || return 2
    adb exec-out screencap -p > "$shots/bars-a.png"; adb exec-out screencap -p > "$shots/bars-b.png"
    python3 - "$tree" "$(field title)" "$shots/bars-a.png" "$shots/bars-b.png" "$1" <<'PY'
import re, sys
from PIL import Image
tree, title, a, b, expected = sys.argv[1:]
m = re.search(r'text="' + re.escape(title) + r'"[^>]*?bounds="\[(\d+),(\d+)\]\[(\d+),(\d+)\]"', tree)
if not m: sys.exit(2)
l, t, r, bottom = map(int, m.groups())
box = (0, max(0, t - (bottom - t)), l, bottom + (bottom - t))
moved = Image.open(a).crop(box).tobytes() != Image.open(b).crop(box).tobytes()
sys.exit(moved != (expected == "moving"))
PY
  }
  check "the playing row's bars move while it plays" wait_until 5 bars moving
  "$app" do pause >/dev/null; check "paused again" wait_for playing False 5
  check "and stand still while paused" wait_until 5 bars still
  # The head's buttons end on two lines, whatever room each has around its drawing: + over Repeat, Clear over
  # Shuffle. The last column $1 draws in.
  glyph_end() {
    local tree; tree=$(ui) || return 1
    adb exec-out screencap -p > "$shots/edge.png"
    python3 - "$tree" "$1" "$shots/edge.png" <<'PY'
import re, sys
from PIL import Image
tree, label, shot = sys.argv[1:]
m = re.search(r'(?:text|content-desc)="' + re.escape(label) + r'"[^>]*?bounds="\[(\d+),(\d+)\]\[(\d+),(\d+)\]"', tree)
if not m: sys.exit(1)
box = tuple(map(int, m.groups()))
glyph = Image.open(shot).convert("L").crop(box)
width, shades = glyph.width, glyph.tobytes()
back = sorted(shades)[len(shades) // 2]
off = [abs(s - back) for s in shades]
print(box[0] + max(i % width for i, d in enumerate(off) if d > max(off) / 2))
PY
  }
  ends_level() { above=$(glyph_end "$1") && end=$(glyph_end "$2") && [ $((above - end)) -le "$3" ] && [ $((end - above)) -le "$3" ]; }
  for mode in all one off; do
    tapnode content-desc Repeat
    check "Repeat ($mode) ends where the plus above it does" wait_until 5 ends_level "Add to playlist" Repeat 1 || echo "     (the plus at $above, Repeat at $end)"
  done
  # A letter has a little room of its own after it.
  check "Shuffle ends where Clear above it does" wait_until 5 ends_level Clear Shuffle 3 || echo "     (Clear at $above, Shuffle at $end)"
  # Clear and its Undo: which songs go and where they come back are the core's (crates/queue undo.rs);
  # here, the session command the service carries out, and media3's list following the core's both ways.
  check "Clear is offered with a song after the one playing" wait_until 5 on_screen 'text="Clear"'
  playing_title=$(field title)
  adb exec-out screencap -p > "$shots/clear-before.png"
  tapnode text Clear
  check "the songs after the one playing go" wait_for queue 1 5
  stayed=$(field title)
  # The undo is offered for 5 s: Undo is pressed as soon as one reading of the screen shows it with Clear
  # gone, and that reading is checked after.
  cleared_tree=""
  cleared_shown() { cleared_tree=$(ui) && [[ "$cleared_tree" == *'text="Cleared 1 song"'* && "$cleared_tree" != *'text="Clear"'* ]]; }
  wait_until 5 cleared_shown
  adb exec-out screencap -p > "$shots/clear-after.png"
  tapnode text Undo
  check "the song playing stays" test "$stayed" = "$playing_title"
  check "the undo says what went" grep -q 'text="Cleared 1 song"' <<< "$cleared_tree"
  check "and Clear goes with them" bash -c '! grep -q "text=\"Clear\"" <<< "$1"' _ "$cleared_tree"
  check "Undo puts them back" wait_for queue 2 5
  check "after the song playing" test "$(field index) $(field title)" = "0 $playing_title"
  # A list scrolled so that "Playing next" is its first row, away from the song playing, stays where it was
  # put when the next song starts: a caption carried down to the new song took the list along with it.
  if [ "$NORI_E2E_SERVER" = local ]; then
    "$app" play "search:Long Track 01" >/dev/null
    check "a long queue's first song plays" wait_for title "Long Track 01" 10
    # Twice: a list at its end follows the song playing wherever it rests, so the swipes below wait for all of it.
    for n in 02 03 04 05 06 07 08 09 10 11 12 02 03 04 05 06 07 08 09 10 11 12; do "$app" do "enqueue search:Long Track $n" >/dev/null; done
    check "the rest of it is queued" wait_for queue 23 15
    "$app" open queue >/dev/null
    # The queue's panel, the node that holds the heading "Queue" (the player's own title, behind it, is
    # outside). rows: its rows on screen, top first, "caption" or a song's title, and its top. drag: where a
    # push of half a row starts and ends, in the middle of the list; fails until three songs are on screen.
    queue_panel() {
      ui | python3 -c '
import re, sys, xml.etree.ElementTree as ET
panel = next(n for n in ET.fromstring(sys.stdin.read()).iter() for c in n if c.get("text") == "Queue")
box = lambda n: list(map(int, re.findall(r"\d+", n.get("bounds"))))
rows = sorted((box(n)[1], "caption" if n.get("text").lower() == "playing next" else n.get("text"))
              for n in panel.iter() if re.fullmatch(r"(?i)playing next|Long Track \d\d", n.get("text", "")))
if sys.argv[1] == "rows":
    for t, s in rows: print(s, t)
else:
    l, t, r, b = box(panel)
    songs = [t for t, s in rows if s != "caption"]
    print((l + r) // 2, (t + b) // 2, (songs[2] - songs[1]) // 2)' "$1" 2>/dev/null
    }
    # The panel itself: Shuffle is on screen already from the queue opened above, before this list's panel is.
    panel_shown() { queue_panel drag >/dev/null; }
    check "its queue opens" wait_until 10 panel_shown
    # Up a little at a time, without a fling, until the caption's words are above where the song playing's
    # were as the list opened: by then nothing of that row is left in sight.
    first=$(queue_panel rows | head -1 | awk '{print $NF}')
    on_top() { local top; top=$(queue_panel rows | head -1); [ "${top%% *}" = caption ] && [ "${top##* }" -lt "$first" ]; }
    read -r x y step <<<"$(queue_panel drag)"
    # The finger stops before it lifts: a swipe let go while moving glides on a few pixels, and the
    # accessibility tree read below misses that last stretch.
    for _ in $(seq 12); do
      on_top && break
      moves=""; for i in 1 2 3 4 5 6 7 8; do moves="$moves input motionevent MOVE $x $((y + step - step * i / 8));"; done
      adb shell "input motionevent DOWN $x $((y + step)); $moves sleep 0.3; input motionevent UP $x $y"
    done
    check "the caption is the list's first row" on_top
    # The second song under it: still to come after the next song starts. Its place is read from the
    # accessibility tree, which keeps the rows where they were a frame or two before the drag ended until the
    # list's content changes, so it may lag by that much; a jump by the caption's height is far more.
    kept=$(queue_panel rows | sed -n 3p); kept_name=${kept% *}; kept_top=${kept##* }; slack=$((step / 3))
    stays() { local now; now=$(queue_panel rows | grep "^$kept_name " | head -1 | awk '{print $NF}'); [ -n "$now" ] && [ $((now - kept_top)) -le "$slack" ] && [ $((kept_top - now)) -le "$slack" ]; }
    was=$(field title); moved_on() { [ "$(field title)" != "$was" ]; }
    "$app" do next >/dev/null
    check "the next song starts" wait_until 10 moved_on
    check "the rows under the caption stay where they were" wait_until 5 stays
    # Scroll back into History. Neither shuffle toggle should move it back into Playing next.
    adb shell input swipe "$x" "$y" "$x" "$((y + 3 * step))" 150
    history_first() { queue_panel rows | head -1 | grep -q '^Long Track 01 '; }
    check "scrolled back to the start of History" wait_until 5 history_first
    tapnode content-desc Shuffle
    check "shuffle turns on" wait_for shuffle True 5
    current_first() { queue_panel rows | head -1 | grep -q "^$(field title) "; }
    check "shuffle keeps played songs in History" wait_until 5 history_first
    tapnode content-desc Shuffle
    check "shuffle turns off again" wait_for shuffle False 5
    check "the queue still shows the start of History" wait_until 5 history_first
    tapnode text "Long Track 03"
    check "a song picked in the queue plays" wait_for title "Long Track 03" 5
    check "the song picked comes to the top" wait_until 5 current_first
    for mode in True False; do
      tapnode content-desc Shuffle
      check "shuffle changes to $mode" wait_for shuffle "$mode" 5
      check "the playing song stays at the top" wait_until 5 current_first
    done
  else
    echo "  NOTE  the caption at the list's top needs the local server's long album"
  fi
  # Autofill stays off till here: on, it adds to the long queue above.
  restore_settings
fi

# The terminal client on this computer as the account's other device (the local server): started on the
# silent output, found, and handed the music by this phone, which then shows it playing. Sets peer, data,
# name, door and peer_id, and the sync server's sync_pid, sync_port and url_port.
peer_playing() {
  peer="nori-e2e-peer-$ANDROID_SERIAL"; data="$here/../build/e2e/$ANDROID_SERIAL/peer"
  tmux kill-session -t "$peer" 2>/dev/null; rm -rf "$data"; mkdir -p "$data"
  # Remote control reaches only paired devices: the peer is paired with this phone through a sync server
  # on this computer, and its profile, this computer's server, syncs to the phone, which opens it
  # through adb reverse.
  local cli; cli=$(sync_cli) || return 1
  paired=$(python3 "$here/pair-peer.py" "$cli" "$data" http://localhost:4533 "$USER" "$PASS") || { check "the peer pairs with this phone" false; return 1; }
  read -r sync_pid sync_port url_port <<<"$paired"
  forward_port "$sync_port"; forward_port "$url_port"
  "$app" login "http://localhost:4533|$USER|$PASS" >/dev/null
  check "this phone opens the peer's profile" wait_for server http://localhost:4533 30 || return 1
  # Seed the peer's setting before startup; no screen navigation or stale selection.
  python3 - "$data/nori.db" <<'PY'
import sqlite3, sys
with sqlite3.connect(sys.argv[1]) as db:
  db.execute("CREATE TABLE IF NOT EXISTS settings(key TEXT PRIMARY KEY, value TEXT NOT NULL) WITHOUT ROWID")
  db.executemany("INSERT OR REPLACE INTO settings VALUES(?, ?)", [
      ("remoteControl", '{"b":true}'), ("crossfadeSec", '{"i":4}'),
  ])
  # Midway, so a volume key the peer misses, up or down, would show on it.
  db.execute("CREATE TABLE IF NOT EXISTS app_kv(key TEXT PRIMARY KEY, value TEXT NOT NULL) WITHOUT ROWID")
  db.execute("INSERT OR REPLACE INTO app_kv VALUES('tui.volume', '0.5')")
PY
  host_peer "$peer" "$data" --no-images --no-mpris || return 1
  check "the CLI peer starts on its profile" wait_until 15 bash -c "tmux capture-pane -p -t $peer | grep -q 'Listen now'" || return 1
  check "the CLI peer plays to the silent output" wait_until 10 peer_silent "$data" || return 1
  # Its door as mDNS has it; the emulator hears no multicast from here, so the app is handed it.
  resolved=$(python3 "$here/mdns-door.py" "$data/nori.db") || { check "the CLI peer announces its door" false; return 1; }
  name=$(printf '%s' "$resolved" | python3 -c 'import json,sys; print(json.load(sys.stdin)["name"])')
  door=$(printf '%s' "$resolved" | python3 -c 'import json,sys; print(json.load(sys.stdin)["door"])')
  peer_id=$(printf '%s' "$door" | python3 -c 'import sys; print(dict(p.split("=",1) for p in sys.stdin.read().split("|",2)[2].split(";"))["id"])')
  echo "     the peer's door: $door"
  "$app" set remoteControl true >/dev/null
  "$app" play "album:$(mix_album)" >/dev/null; sounds 20
  # Midway, so a volume key the peer misses, up or down, would show on it.
  phone_volume() { adb shell cmd media_session volume --stream 3 --get 2>/dev/null | grep -oE 'volume is [0-9]+' | grep -oE '[0-9]+'; }
  adb shell cmd audio set-volume 3 8 >/dev/null
  check "the transfer starts with the album's first song" wait_for title "Long Track 01" 10
  "$app" open player >/dev/null; "$app" remote watch on >/dev/null
  "$app" remote found "$door" >/dev/null
  check "the peer is listed" wait_until 15 bash -c "'$app' remote devices | grep -Fq '$name'" || return 1
  "$app" remote watch off >/dev/null
  "$app" remote pick "$peer_id" >/dev/null
  check "the player shows the peer playing" wait_for playingOn "$name" 15 || return 1
  check "the media session is the peer's: remote, playing its song" wait_until 10 remote_session
}
# The peer's sync server and ports gone, and this phone's own profile open again, however the section ended.
peer_unpaired() {
  [ -n "${sync_pid:-}" ] || return 0
  kill "$sync_pid" 2>/dev/null
  unforward_port "$sync_port"; unforward_port "$url_port"
  sync_pid=
  "$app" login "$APP_URL|$USER|$PASS" >/dev/null
  check "this phone's own profile opens again" wait_for server "$APP_URL" 30
}
# This app's media session as the system has it: its state, volume type and song.
session_block() { adb shell dumpsys media_session | awk -v p="package=$pkg" '$1 == p { on = 1; next } on && /^ *package=/ { exit } on'; }
remote_session() { local b; b=$(session_block); [[ "$b" == *"volumeType=REMOTE"* && "$b" == *"state=PLAYING("* && "$b" == *"description=$(field title)"* ]]; }
# Android's output switcher off the screen, if it is there. A press while it still opens is lost.
output_switcher() { adb shell dumpsys window windows | grep -q 'Window{.*MediaOutputDialog'; }
no_output_switcher() { ! output_switcher; }
close_output_switcher() {
  for _ in 1 2 3; do
    output_switcher || return 0
    adb shell input keyevent KEYCODE_BACK
    wait_until 3 no_output_switcher && return 0
  done
}
# The peer's play button: ▶ while paused, ⏸ while playing.
peer_shows() { tmux capture-pane -p -t "$peer" | grep -q "$1"; }

# The self-hosted sync server of the neighbouring nori-sync checkout (NORI_SYNC_ROOT names another), built,
# on a free port of this computer that the phone reaches at the same address (adb reverse): a code or an
# invite carries its server, which both sides reach as one. Its address is $sync_address, its data in $1;
# sync_cleanup stops it. Returns 2 without a nori-sync checkout.
sync_server_open() {
  sync_root="${NORI_SYNC_ROOT:-$(dirname "$(dirname "$(git -C "$here" rev-parse --path-format=absolute --git-common-dir)")")/nori-sync}"
  [ -f "$sync_root/PROTOCOL.md" ] || { echo "  NOTE  needs a nori-sync checkout (NORI_SYNC_ROOT)"; return 2; }
  python3 "$here/with-resource.py" build bash -c "cd '$sync_root' && cargo build -j4 --release -p nori-sync-server" >/dev/null 2>&1 || return 1
  sync_data="$1"
  sync_port=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])')
  sync_address="http://127.0.0.1:$sync_port"
  forward_port "$sync_port"
  check "the sync server starts" sync_server_start
}
sync_server_up() { curl -sf "$sync_address/" 2>/dev/null | grep -qx 'nori-sync v3'; }
sync_server_start() {
  NORI_SYNC_BIND=127.0.0.1 NORI_SYNC_PORT=$sync_port NORI_SYNC_DATA="$sync_data" NORI_SYNC_ROOMS_PER_MINUTE=1000 \
    "$sync_root/target/release/nori-sync-server" >/dev/null 2>&1 & sync_server=$!
  wait_until 30 sync_server_up
}

sync_checks() {
  section "pairing and profile sync: Your devices, Pair a device, against a sync server on this computer"
  # Pairing, the merge and what each refusal is are the core's (crates/sync tests). Here: the screens
  # driving it through the app's own sockets, both ways round, with nori-cli --sync as the other device.
  local cli work address opened
  cli=$(sync_cli) || return 1; work="$here/../build/e2e/$ANDROID_SERIAL/sync"
  rm -rf "$work"; mkdir -p "$work"
  sync_server_open "$work/server"; opened=$?
  [ "$opened" != 2 ] || return 0
  [ "$opened" = 0 ] || return 1
  address=$sync_address
  # The other device: one nori-cli --sync at a time on fds 7 (to it) and 8 (from it), its answers read a
  # line each, "told" lines aside. Named pipes: the Mac's bash 3.2 has no coproc.
  peer_start() {
    peer_stop
    rm -f "$work/to-peer" "$work/from-peer"; mkfifo "$work/to-peer" "$work/from-peer"
    "$cli" --sync --data "$work/$1" --name "$1" < "$work/to-peer" > "$work/from-peer" 2>>"$work/peer.err" & sync_peer=$!
    exec 7> "$work/to-peer" 8< "$work/from-peer"
    peer "server $address" >/dev/null
  }
  peer() {
    local line
    printf '%s\n' "$*" >&7
    while IFS= read -r -t 20 line <&8; do
      if [[ "$line" == "told "* ]]; then printf '%s\n' "$line" >> "$work/told"; else printf '%s\n' "$line"; return 0; fi
    done
    return 1
  }
  peer_says() { [[ "$(peer "$1")" =~ $2 ]]; }
  mac_lists() { peer devices | grep -o ':o[nf]' | wc -l | tr -d ' '; }
  peer_told() { grep -q -- "$1" "$work/told" 2>/dev/null; }
  peer_stop() { if [ -n "${sync_peer:-}" ]; then printf 'quit\n' >&7 2>/dev/null; exec 7>&- 8<&-; wait "$sync_peer" 2>/dev/null; sync_peer=; fi; }
  app_profiles() { "$app" sync profiles; }
  app_has() { [[ ",$(app_profiles | sed 's/^profiles //')," == *",$1,"* ]]; }
  devices_page() { "$app" open home >/dev/null; "$app" open settings/your-devices >/dev/null; wait_until 10 on_screen 'text="Your devices"'; }
  # The editor of saved profile $1, from the Profiles page: its More button is its place in the list.
  edit_profile() {
    local at; at=$(app_profiles | sed 's/^profiles //' | tr ',' '\n' | grep -nx -- "$1" | cut -d: -f1)
    "$app" open settings/servers >/dev/null
    wait_until 10 on_screen "text=\"$1\"" && tapnode content-desc More "$at" && tapnode text "${2:-Edit}"
  }
  tap_or_scroll() {
    tapnode_now text "$1" && return 0
    local size w h; size=$(adb shell wm size | grep -oE '[0-9]+x[0-9]+' | tail -1); w=${size%x*}; h=${size#*x}
    adb shell input swipe $((w / 2)) $((h * 3 / 4)) $((w / 2)) $((h * 3 / 8)) 300
    return 1
  }
  sync_off() { # sync_off <profile> <Keep there|Remove there>
    edit_profile "$1" && wait_until 15 tap_or_scroll Advanced && wait_until 15 tap_or_scroll "Sync this profile" &&
      wait_until 10 on_screen "Stop syncing $1?" && tapnode text "$2" && adb shell input keyevent KEYCODE_BACK ||
      { adb exec-out screencap -p > "$work/sync-off-$1.png"; return 1; }
  }

  # A new phone pairs from the welcome, before any profile: the Mac's profile comes, and the app opens on
  # it. It is the suite's own account, which signing in again keeps.
  adb shell pm clear "$pkg" >/dev/null
  grant_prompts
  "$app" launch >/dev/null
  check "a new phone's welcome offers Pair a device" wait_until 30 on_screen 'text="Pair a device"'
  "$app" sync server "$address" >/dev/null
  tapnode text "Pair a device"
  welcome_code() { "$app" sync pairing | grep -q 'pairing Code'; }
  check "and shows its code at once" wait_until 20 welcome_code
  check "with how long it works" wait_until 10 on_screen 'Scan or type this on your other device'
  peer_start Mac
  peer "add Welcome $APP_URL $USER $PASS" >/dev/null
  peer "take $("$app" sync pairing | cut -d' ' -f3)" >/dev/null
  check "the Mac asks to confirm" wait_until 20 peer_says pairing Confirm
  peer "confirm" >/dev/null
  check "the phone asks to join the Mac's devices" wait_until 20 on_screen 'Join Mac’s devices?'
  tapnode text Join
  check "the phone is paired from the welcome" wait_until 30 app_has Welcome
  check "and opens the profile that came" wait_for loggedIn True 30
  peer_stop
  "$app" login "$APP_URL|$USER|$PASS" >/dev/null
  wait_for server "$APP_URL" 30 >/dev/null

  sync_forget
  devices_page
  check "a device in no group says what pairing is for" wait_until 10 on_screen 'Share profiles and control playback'
  tapnode text "Your own server"; wait_until 5 field_focused; fill_field "$address"
  adb shell input keyevent KEYCODE_ENTER
  devices_page
  check "the sync server address is kept" wait_until 10 on_screen "text=\"$address\""

  # The phone has the profiles: it takes the new device's pasted link; both confirm with the same three words.
  peer_start iPad
  local shown link words w
  peer_code() { shown=$(peer pairing); [[ "$shown" == "pairing Code "* ]]; }
  peer code >/dev/null
  wait_until 20 peer_code
  link=$(cut -d' ' -f3 <<< "$shown")
  check "the other device shows a code" test -n "$link" || return 1
  tapnode text "Pair a device"
  check "a device in no group shows its code at once" wait_until 15 on_screen 'Scan or type this on your other device'
  adb shell pm grant "$pkg" android.permission.CAMERA
  tapnode text "Another device"
  tapnode content-desc "Type or paste a code"; wait_until 5 field_focused
  if on_screen 'text="Scan a code"'; then
    tapnode text "Scan a code"
    check "the scanner returns without leaving the page" wait_until 10 on_screen 'Point at the code on your other device'
    tapnode content-desc "Type or paste a code"; wait_until 5 field_focused
  fi
  fill_field "$link"
  # Done takes the link (Pair is under the keyboard).
  adb shell input keyevent KEYCODE_ENTER
  # Once in a dozen runs the screen stayed on "Reaching the sync server…" here: what the core and the
  # other device say then tells a screen that missed a change from a pairing that stopped.
  check "the confirmation names the new device and its profiles" wait_until 20 on_screen 'Give iPad your sign-ins for' ||
    echo "     (the core's pairing: $("$app" sync pairing | cut -c1-60); the other device's: $(peer pairing | cut -c1-40))"
  peer_join() { shown=$(peer pairing); [[ "$shown" == "pairing Join "* ]]; }
  check "the new device asks to join" wait_until 20 peer_join
  words=$(cut -d' ' -f3-5 <<< "$shown")
  for w in $words; do check "both show the word $w" on_screen "$w"; done
  check "the first pairing asks about the encrypted copy" on_screen 'Keep an encrypted copy'
  tapnode text Pair
  check "the phone waits for the new device's yes" wait_until 10 on_screen 'Waiting for iPad to confirm'
  peer join >/dev/null
  check "the phone says the new device was paired" wait_until 15 on_screen 'New device paired: iPad'
  check "the new device is paired" wait_until 20 peer_says pairing '^pairing Paired'
  check "it has this phone's profiles" wait_until 20 peer_says profiles '^profiles .+'
  check "the group keeps an encrypted copy" wait_until 10 bash -c "'$app' sync keeps | grep -q true"
  devices_page
  check "Your devices lists it" wait_until 15 on_screen 'text="iPad"'

  # The phone as the new device: it shows its code, which the Mac takes, and leaves the iPad's group.
  peer_start Mac
  peer "add Home http://home.example u p" >/dev/null
  tapnode text "Pair a device"
  tapnode text "This device"
  check "the phone shows its code" wait_until 20 bash -c "'$app' sync pairing | grep -q 'pairing Code'"
  link=$("$app" sync pairing | cut -d' ' -f3)
  peer "take $link" >/dev/null
  check "the Mac asks to confirm" wait_until 20 peer_says pairing Confirm
  peer "confirm keep" >/dev/null
  check "the phone asks to join the Mac's devices, with the words" wait_until 20 on_screen 'Join Mac’s devices?'
  tapnode text Join
  check "the phone is paired" wait_until 20 on_screen 'text="Paired"'
  check "Your devices lists the Mac" wait_until 20 on_screen 'text="Mac"'
  # The code was used: taken again, it says so before asking anything.
  peer "take $link" >/dev/null
  check "a used code is refused before any question" wait_until 20 peer_says pairing 'Refused.*Gone'
  peer cancel >/dev/null
  check "and not the iPad it left" off_screen 'text="iPad"'
  check "the phone has the Mac's profile" wait_until 20 app_has Home
  peer "add Spare http://spare.example u p" >/dev/null
  check "a profile added on the Mac reaches the phone" wait_until 20 app_has Spare

  # Removing a profile that syncs removes it everywhere.
  edit_profile Spare Remove
  check "removing says it goes from every device" wait_until 10 on_screen 'removed from all your devices'
  tapnode text Remove
  removed_there() { ! peer_says profiles 'Spare'; }
  check "the profile removed on the phone goes from the Mac" wait_until 20 removed_there

  # Sync this profile off, keeping it on the other devices: what they change no longer reaches the phone.
  check "Sync this profile off asks about the other devices" sync_off Home "Keep there"
  peer "rename Home Den" >/dev/null
  peer "add Probe http://probe.example u p" >/dev/null
  check "what still syncs reaches the phone" wait_until 20 app_has Probe
  check "the Mac keeps the profile" peer_says profiles 'Den'
  check "and its change stays there" bash -c "! '$app' sync profiles | grep -q Den"
  # And removing it there.
  check "Sync this profile off, removing it elsewhere" sync_off Probe "Remove there"
  gone_there() { ! peer_says profiles 'Probe'; }
  check "the Mac removes it" wait_until 20 gone_there
  check "the phone keeps it" app_has Probe

  # The server stopped and back: the page says where sync stands.
  # The line goes on with where the group lives ("Connected · 127.0.0.1"): its start is matched.
  devices_page
  check "connected" wait_until 20 on_screen 'text="Connected'
  kill "$sync_server"; wait "$sync_server" 2>/dev/null
  check "the server stopped, the page says offline" wait_until 30 on_screen 'text="Offline'
  check "the sync server starts again" sync_server_start
  check "and connected again" wait_until 60 on_screen 'text="Connected'

  # Only a device that is connected hears another leave, and the Mac tries the server again at its own pace.
  check "the Mac is connected again too" wait_until 60 peer_says devices ':online'

  # Reset pairing.
  tapnode text "Unpair this device"
  check "Unpair this device says the others keep their data" wait_until 10 on_screen 'Nothing is deleted'
  tapnode text Unpair
  heard_left() { peer devices >/dev/null; peer_told DeviceLeft; }
  check "the Mac hears the phone left" wait_until 20 heard_left
  check "Your devices lists no other device" wait_until 20 off_screen 'text="Mac"'

  # Again with no encrypted copy, the Mac closed and the server out of reach, and the app killed before it
  # could tell anyone: what is left to say outlives the process in the app database.
  "$app" sync code >/dev/null
  check "the phone shows a code again" wait_until 20 bash -c "'$app' sync pairing | grep -q 'pairing Code'"
  peer "take $("$app" sync pairing | cut -d' ' -f3)" >/dev/null
  check "the Mac asks to confirm again" wait_until 20 peer_says pairing Confirm
  peer "confirm keep" >/dev/null
  phone_asks() { "$app" sync pairing | grep -q 'pairing Join'; }
  check "the phone asks to join again" wait_until 20 phone_asks
  "$app" sync join >/dev/null
  check "the two are paired again" wait_until 20 bash -c "'$app' sync devices | grep -q 'Mac:online'"
  check "and the Mac lists the phone" wait_until 20 peer_says devices ':online'
  peer "keep-copy off" >/dev/null
  check "the group keeps no copy" wait_until 20 bash -c "'$app' sync keeps | grep -q false"
  peer_stop
  kill "$sync_server"; wait "$sync_server" 2>/dev/null
  "$app" sync reset >/dev/null
  check "the phone leaves with nobody in reach" wait_until 10 bash -c "! '$app' sync devices | grep -q Mac"
  adb shell am force-stop "$pkg"
  check "the sync server is back" sync_server_start
  : > "$work/told"
  peer_start Mac
  # Its list also has the phone that sync_forget wiped above, which never said it left.
  local listed; listed=$(mac_lists)
  "$app" launch >/dev/null
  mac_dropped() { [ "$(mac_lists)" = $((listed - 1)) ]; }
  check "the phone opened again, the Mac drops it from its $listed devices" wait_until 60 mac_dropped
  check "and tells its user" wait_until 10 peer_told DeviceLeft
}
# This phone in no group, as one that never paired: the group and the sync server address leave the app
# database while the app is stopped, so nothing of it is open or being written.
sync_forget() {
  adb shell am force-stop "$pkg"
  adb shell "run-as $pkg sqlite3 files/nori.db \"DELETE FROM app_kv WHERE key IN ('syncGroup', 'syncPartings'); DELETE FROM settings WHERE key='syncServer';\""
  app_up >/dev/null
}
sync_cleanup() {
  peer_stop 2>/dev/null
  [ -z "${sync_server:-}" ] || { kill "$sync_server" 2>/dev/null; wait "$sync_server" 2>/dev/null; }
  [ -z "${sync_port:-}" ] || unforward_port "$sync_port"
  sync_forget
  local p; for p in Home Den Spare Probe; do "$app" sync drop "$p" >/dev/null; done
  sync_server=; sync_port=
}
if want sync; then
  failures_before=$fail
  sync_checks || { [ "$fail" -gt "$failures_before" ] || check "sync setup succeeds" false; }
  sync_cleanup
fi

remote_checks() {
  section "playing on another device: the terminal client on this computer"
  # Who plays, the queue, the place, the volume and a transfer's order are the core's (crates/core
  # tests/remote.rs), as are a volume key's step (Mirror::volume_key) and what a Bluetooth press does
  # (Mirror::system_press). Here: the media session handed to the other device (a remote session: its
  # song, the notification's seal, the volume keys in front and behind moving its volume through Android's
  # panel), the system's output switcher naming it and bringing the music back, this phone's own output
  # let go while it plays there, and the music coming back.
  if [ "$NORI_E2E_SERVER" != local ]; then
    echo "  NOTE  needs the local server: the terminal client signs in to it as the other device"
  else
    peer_playing || return 1
    check "this phone's output is let go" silent 10
    check "the peer's engine is playing before the phone closes" wait_until 10 bash -c "'$app' remote devices | grep -Fq '$name (nearby): playing'" || return 1
    adb shell am force-stop "$pkg"
    "$app" launch >/dev/null
    "$app" open player >/dev/null
    remote_started() {
      local listed; listed=$("$app" remote devices) || return 1
      [[ "$listed" == none || "$listed" == *": playing "* || "$listed" == *": paused "* ]]
    }
    check "the foreground starts its remote controller" wait_until 10 remote_started || return 1
    "$app" remote found "$door" >/dev/null
    check "reopening follows the peer without the device picker" wait_for playingOn "$name" 15 || return 1
    check "the remote media session returns after reopening" wait_until 10 remote_session
    check "reopening does not play the saved queue on this phone" silent 10
    # The volume keys reach the peer through the remote session (its volume provider), in front and from
    # the home screen; this phone's music volume stays. Android's volume panel names the peer.
    shots="$here/../build/e2e/$ANDROID_SERIAL/remote"; mkdir -p "$shots"
    peer_volume() { tmux capture-pane -p -t "$peer" | perl -CS -Mutf8 -ne 'if (/Volume (━*)/) { $n = length $1 } END { print $n // "" }'; }
    phone=$(phone_volume)
    before=$(peer_volume)
    check "the peer shows its volume" test -n "$before"
    adb shell input keyevent KEYCODE_VOLUME_UP; adb shell input keyevent KEYCODE_VOLUME_UP
    adb exec-out screencap -p > "$shots/volume-keys.png"   # the remote slider the keys move
    louder() { [ "$(peer_volume)" -gt "$before" ]; }
    check "the volume keys in front turn the peer up (from $before)" wait_until 10 louder
    check "and leave this phone's volume ($phone)" test "$(phone_volume)" = "$phone"
    # Android's full volume panel names the device its media plays on (the routing session, RemoteRoute).
    adb shell am start -a android.settings.panel.action.VOLUME >/dev/null
    panel_names() { [[ "$(ui | grep -F "text=\"$1\"")" == *'package="com.android'* ]]; }
    check "Android's volume panel names the peer" wait_until 10 panel_names "$name"
    adb exec-out screencap -p > "$shots/volume-panel.png"
    adb shell input keyevent KEYCODE_BACK
    adb shell input keyevent KEYCODE_HOME
    before=$(peer_volume)
    adb shell input keyevent KEYCODE_VOLUME_DOWN; adb shell input keyevent KEYCODE_VOLUME_DOWN
    quieter() { [ "$(peer_volume)" -lt "$before" ]; }
    check "the volume keys from the home screen turn the peer down (from $before)" wait_until 10 quieter
    check "and leave this phone's volume ($phone)" test "$(phone_volume)" = "$phone"
    adb shell cmd statusbar expand-notifications; song_in_shade() { on_screen "$(field title)"; }
    check "the notification shows the peer's song" wait_until 10 song_in_shade
    adb exec-out screencap -p > "$shots/notification.png"
    adb shell cmd statusbar collapse
    "$app" launch >/dev/null; "$app" open player >/dev/null
    # A media key from this phone reaches the peer (RemoteDevicePlayer.mediaButton); one from the Bluetooth
    # stack would not (Mirror::system_press), which needs a real headset to send.
    adb shell cmd media_session dispatch pause >/dev/null
    check "a media key on this phone pauses the peer" wait_until 10 peer_shows '▶'
    adb shell cmd media_session dispatch play >/dev/null
    check "and plays it again" wait_until 10 peer_shows '⏸'
    for track in 02 03 04; do
      "$app" do next >/dev/null
      check "the remote queue reaches song $track" wait_for title "Long Track $track" 10
    done
    check "remote skips keep this phone silent" silent 10
    # Songs of one album in order never mix: shuffled, the next one does.
    "$app" do shuffle >/dev/null
    "$app" do "seek $(( $(field durationMs) - 4000 ))" >/dev/null
    check "remote playback reports the host's active mix" wait_for displayMixing True 10
    check "the controlling phone shows Mixing" wait_until 5 on_screen 'text="MIXING"'
    check "the controlling phone keeps its own output silent during the mix" wait_for mixing False 5
    "$app" play "search:Long Track 04" >/dev/null
    check "a new remote play clears the mix indicator" wait_for displayMixing False 10
    check "the peer returns to the selected song" wait_for title "Long Track 04" 10
    check "the media session follows the peer's song" wait_until 10 remote_session
    # Autoplay and AutoMix over the peer's queue are the peer's settings, shown and set from here.
    peer_has() { python3 -c 'import sqlite3, sys; print(sqlite3.connect(sys.argv[1]).execute("SELECT value FROM settings WHERE key = ?", sys.argv[2:]).fetchone())' "$data/nori.db" "$1" | grep -q "$2"; }
    own=$(field autoMix)
    "$app" open queue >/dev/null
    check "the peer's queue offers AutoMix" wait_until 10 on_screen 'text="AutoMix"'
    adb exec-out screencap -p > "$shots/queue.png"
    tapnode text AutoMix
    check "with its choices" wait_until 5 on_screen 'text="DJ"'
    tapnode text DJ
    check "AutoMix picked here is the peer's" wait_until 10 peer_has autoMix '"i":2' # DJ, as it is stored.
    check "and this phone keeps its own ($own)" test "$(field autoMix)" = "$own"
    # The notification's seal stands for the peer's song: its star is the one the peer's queue holds.
    was=$(field starred); flip=$([ "$was" = True ] && echo False || echo True)
    "$app" do "notification favourite" >/dev/null
    check "the notification's seal stars the peer's song ($was -> $flip)" wait_for starred "$flip" 10
    check "the notification's seal redraws for the peer's song" wait_until 10 notification_is "$flip"
    "$app" do "notification favourite" >/dev/null; wait_for starred "$was" 10 >/dev/null   # put it back
    adb shell am broadcast -a com.android.systemui.action.LAUNCH_MEDIA_OUTPUT_DIALOG -p com.android.systemui --es package_name "$pkg" >/dev/null
    check "the system's output switcher opens" wait_until 10 on_screen 'package="com.android.systemui"'
    check "it lists the peer" wait_until 10 on_screen "text=\"$name\""
    check "and this phone" wait_until 10 on_screen 'text="This phone"'
    adb exec-out screencap -p > "$shots/output-switcher.png"
    check "the switcher's \"This phone\" can be picked" tapnode text "This phone"
    check "it brings the music back here" wait_for playingOn "" 15
    check "with the peer's latest song" wait_for title "Long Track 04" 10
    close_output_switcher
    check "and it sounds here" sounds 15
    # And the other way round: the peer shows this phone playing, and sets its AutoMix from the queue.
    tmux send-keys -t "$peer" Q
    check "the peer's queue is this phone's" wait_until 10 peer_shows 'e AutoMix' && check "and it plays there" wait_until 10 peer_shows 'Playing on'
    tmux send-keys -t "$peer" e
    check "the peer offers its AutoMix" wait_until 5 peer_shows '│ Smooth'
    tmux send-keys -t "$peer" Down; sleep 0.3; tmux send-keys -t "$peer" Enter
    check "AutoMix picked on the peer is this phone's" wait_for autoMix SMOOTH 10
    "$app" set autoMix "$own" >/dev/null
    tmux send-keys -t "$peer" Escape
    check "the media session is this phone's again" wait_until 10 bash -c "adb shell dumpsys media_session | awk -v p='package=$pkg' '\$1 == p { on = 1 } on && /volumeType=/ { print; exit }' | grep -q volumeType=LOCAL"
    adb shell am broadcast -a com.android.systemui.action.LAUNCH_MEDIA_OUTPUT_DIALOG -p com.android.systemui --es package_name "$pkg" >/dev/null
    check "the output switcher opens again" wait_until 10 on_screen 'text="This phone"'
    check "without the peer" bash -c "! '$here/ui-dump.sh' | grep -Fq 'text=\"$name\"'"
    close_output_switcher
    # The peer's door again: the emulator hears no mDNS, and the app forgot it while away.
    "$app" remote watch on >/dev/null; "$app" remote found "$door" >/dev/null
    check "the peer is listed again" wait_until 15 bash -c "'$app' remote devices | grep -Fq '$name'"
    "$app" remote watch off >/dev/null
    "$app" remote pick "$peer_id" >/dev/null
    check "the app's device sheet hands it to the peer again" wait_for playingOn "$name" 15
    "$app" remote pick here >/dev/null
    check "\"This phone\" brings it back" wait_for playingOn "" 15
    check "with the peer's latest song again" wait_for title "Long Track 04" 10
    check "and it sounds here again" sounds 15
    # Its own player pauses; its screen follows the music here, as a device that handed it on does.
    check "the peer paused" wait_until 10 bash -c "'$app' remote devices | grep -Eq '$name( \(nearby\))?: paused'"
    "$app" remote pick "$peer_id" >/dev/null
    check "the phone can hand playback back to the peer" wait_for playingOn "$name" 10
    check "the phone releases its output again" silent 10
    check "the peer is playing before it closes" wait_until 10 bash -c "'$app' remote devices | grep -Fq '$name (nearby): playing'"
    tmux kill-session -t "$peer"
    "$app" remote pick here >/dev/null
    # The phone waits 3 seconds for the peer's queue (FORESEEN_US in crates/core/src/remote.rs).
    check "a closed peer releases the phone controls" wait_for playingOn "" 5
    "$app" play "$PLAIN" >/dev/null
    check "local playback works after the peer closes" sounds 10
    "$app" set remoteControl false >/dev/null
  fi
}
if want remote; then
  failures_before=$fail
  remote_checks || { [ "$fail" -gt "$failures_before" ] || check "remote setup succeeds" false; }
  "$app" remote pick here >/dev/null
  "$app" set remoteControl false >/dev/null
  [ -z "${peer:-}" ] || tmux kill-session -t "$peer" 2>/dev/null
  peer_unpaired
fi

# Another app on this phone playing, and this phone's app closed, while it shows the peer playing. Which
# controls of the media session reach the peer is the core's (Mirror::system_press); here: what Android
# sends the session when another app plays, the audio focus, and the service ending with the task.
remote_closed_checks() {
  section "showing another device: another app playing here, the app closed"
  if [ "$NORI_E2E_SERVER" != local ]; then
    echo "  NOTE  needs the local server: the terminal client signs in to it as the other device"
    return 0
  fi
  peer_playing || return 1
  check "the peer plays" wait_until 10 peer_shows '⏸' || return 1
  shots="$here/../build/e2e/$ANDROID_SERIAL/remote-closed"; mkdir -p "$shots"
  # A song in another app on this phone (AOSP's Music, as YouTube would), with nori in the background.
  adb shell input keyevent KEYCODE_HOME
  other_song=/sdcard/Music/nori-e2e-other-app.wav
  adb shell "[ -f $other_song ]" || {
    ffmpeg -loglevel error -y -f lavfi -i "sine=frequency=440:duration=120" "$shots/other-app.wav" && adb push "$shots/other-app.wav" "$other_song" >/dev/null
  }
  adb shell am broadcast -a android.intent.action.MEDIA_SCANNER_SCAN_FILE -d "file://$other_song" >/dev/null
  other_uri() { adb shell content query --uri content://media/external/audio/media --projection _id:_data | sed -n "s#.*_id=\([0-9]*\), _data=.*nori-e2e-other-app.wav#content://media/external/audio/media/\1#p" | head -1; }
  other_found() { [ -n "$(other_uri)" ]; }
  wait_until 10 other_found
  other_plays() { adb shell dumpsys audio | grep -A8 "Audio Focus stack entries" | grep -q "pack: com.android.music"; }
  adb shell am start -a android.intent.action.VIEW -d "$(other_uri)" -t audio/wav -n com.android.music/.AudioPreview >/dev/null
  check "another app plays on this phone" wait_until 10 other_plays
  adb exec-out screencap -p > "$shots/other-app.png"
  peer_paused() { peer_shows '▶'; }
  peer_plays_on() { ! wait_until 5 peer_paused; }
  check "the peer plays on" peer_plays_on
  check "nori holds no audio focus here" bash -c '! adb shell dumpsys audio | grep -A8 "Audio Focus stack entries" | grep -q "pack: $1"' _ "$pkg"
  check "the phone still shows the peer" test "$(field playingOn)" = "$name"
  adb shell am force-stop com.android.music
  # Closing the app (its task removed) while only another device plays: the service ends, and with it the
  # media session and this phone's remote presence (its mDNS name); the peer plays on.
  "$app" launch >/dev/null
  check "the phone shows the peer again" wait_for playingOn "$name" 15
  # As a swipe in Recents does: the app's task removed (its root task, which is the task itself here).
  app_task() { adb shell am stack list | sed -n "s#.*taskId=\([0-9]*\): $pkg/.*#\1#p" | head -1; }
  task_gone() { [ -z "$(app_task)" ]; }
  close_app() { local task; task=$(app_task); [ -n "$task" ] && adb shell am stack remove "$task" && wait_until 10 task_gone; }
  check "the phone is advertised while the app shows" wait_until 10 advertised
  check "the app closes" close_app
  service_gone() { ! service_runs; }
  session_gone() { ! adb shell dumpsys media_session | grep -q "package=$pkg"; }
  unadvertised() { ! advertised; }
  check "the service ends" wait_until 10 service_gone
  check "with no media session left" wait_until 10 session_gone
  check "and no longer advertised" wait_until 10 unadvertised
  check "the peer plays on" peer_shows '⏸'
  # Android may end the process once nothing runs in it; reopened, the app learns the peer's door again
  # (the emulator hears no mDNS).
  adb shell am force-stop "$pkg"
  "$app" launch >/dev/null
  "$app" remote watch on >/dev/null; "$app" remote found "$door" >/dev/null
  check "reopened, the phone shows the peer" wait_for playingOn "$name" 15
  "$app" remote watch off >/dev/null
  # Closed while this phone plays: the music goes on.
  "$app" remote pick here >/dev/null
  check "the music comes back here" wait_for playingOn "" 15
  check "and sounds" sounds 15
  check "the app closes while it plays" close_app
  check "the music plays on" bursts_continue
  check "the service with it" service_runs
  "$app" launch >/dev/null
  "$app" do pause >/dev/null
}
if want remote-closed; then
  failures_before=$fail
  remote_closed_checks || { [ "$fail" -gt "$failures_before" ] || check "remote setup succeeds" false; }
  if [ "$NORI_E2E_SERVER" = local ]; then
    adb shell am force-stop com.android.music
    "$app" launch >/dev/null
    "$app" remote pick here >/dev/null
    "$app" set remoteControl false >/dev/null
    [ -z "${peer:-}" ] || tmux kill-session -t "$peer" 2>/dev/null
    peer_unpaired
  fi
fi

# The jam's other devices: nori-cli --sync peers on this computer, each in $jam_dir/<name>, its commands
# appended to <name>.in and its answers to <name>.log (several at once: the Mac's bash 3.2 has no coproc).
jam_peer_start() { # jam_peer_start <name>
  : > "$jam_dir/$1.in"; : > "$jam_dir/$1.log"
  ( tail -f "$jam_dir/$1.in" | "$jam_cli" --sync --data "$jam_dir/$1" --name "$1" >> "$jam_dir/$1.log" 2>> "$jam_dir/$1.err" ) &
  jam_peers="${jam_peers:-} $!"
  jam_peer "$1" "server $sync_address" >/dev/null
}
jam_peer() { # jam_peer <name> <command...>: its answer
  local log="$jam_dir/$1.log" n
  n=$(grep -cv '^told ' "$log")
  printf '%s\n' "${*:2}" >> "$jam_dir/$1.in"
  jam_answered() { [ "$(grep -cv '^told ' "$log")" -gt "$n" ]; }
  wait_until 20 jam_answered || return 1
  grep -v '^told ' "$log" | sed -n "$((n + 1))p"
}
jam_peer_says() { [[ "$(jam_peer "$1" "$2")" =~ $3 ]]; } # jam_peer_says <name> <command> <regex>
jam_peers_stop() {
  local p; for p in ${jam_peers:-}; do pkill -P "$p" 2>/dev/null; kill "$p" 2>/dev/null; done
  jam_peers=
}

jam_checks() {
  section "a jam hosted here: started from the devices sheet, guests ask, the host decides by tapping"
  # The jam's roles, requests, who added what, that a provider's song is not looked up before it is
  # accepted, and the door's per-guest keys are the core's (crates/core tests/remote.rs). Here: the jam in
  # the player, its queue and the devices sheet, the invite's link, requests arriving live and decided by
  # tapping, and the accepted song playing, on the self-hosted sync server on this computer
  # (sync_server_open) with two guests on this Mac (nori-cli --sync).
  if [ "$NORI_E2E_SERVER" != local ]; then
    echo "  NOTE  needs the local server"
    return 0
  fi
  local opened
  jam_cli=$(sync_cli) || return 1
  jam_dir="$here/../build/e2e/$ANDROID_SERIAL/jam"; rm -rf "$jam_dir"; mkdir -p "$jam_dir"
  sync_server_open "$jam_dir/server"; opened=$?
  [ "$opened" != 2 ] || return 0
  [ "$opened" = 0 ] || return 1
  check "the sync server serves its invite page" bash -c "curl -fsS '$sync_address/jam' | grep -q 'Open in nori'" || return 1
  "$app" sync server "$sync_address" >/dev/null
  start_jam() {
    tapnode text "Start a Jam" || return 1
    wait_until 10 on_screen 'text="Who can join"' || return 1
    # The button that starts it: the last "Start a Jam", once it shows under the choices' explanation (the
    # sheet's title, also "Start a Jam", scrolls away first).
    start_button() {
      local tree; tree=$(ui)
      [[ "${tree#*Guests stream from your server}" == *'text="Start a Jam"'* ]] || return 1
      tapnode_now text "Start a Jam" "$(grep -o 'text="Start a Jam"' <<< "$tree" | wc -l | tr -d ' ')"
    }
    for _ in 1 2 3 4; do start_button && break; swiped; done
    wait_until 10 on_screen 'text="Your Jam"'
  }
  end_jam() { tapnode text "Your Jam" && scrolled_to 'text="End the Jam"' && tapnode text "End the Jam"; }
  lib_song=$(song_id "Far Song Two"); first=$(song_id "Long Track 04")
  "$app" set remoteControl true >/dev/null
  "$app" play "song:$first" >/dev/null; sounds 20
  "$app" open devices >/dev/null
  check "the devices sheet offers to start a jam" wait_until 10 on_screen 'text="Start a Jam"' || return 1
  check "starting the jam expands the existing devices sheet" start_jam || return 1
  check "the devices sheet shows the hosted jam" wait_until 10 on_screen 'text="Your Jam"' || return 1
  check "nobody listens yet" on_screen 'text="No one yet"'
  check "the devices sheet offers the invite" wait_until 10 on_screen 'text="Invite"'
  tapnode text Invite
  wait_until 10 on_screen 'text="Invite to your Jam"'
  # A wide screen shows the code first; Copy link below it.
  check "Invite shows the code and Copy link" scrolled_to 'text="Copy link"'
  # The link itself is on no screen: it is a secret, and too long to read.
  "$app" remote link >/dev/null
  link=$(adb shell run-as "$pkg" cat cache/nori-jam)
  check "the invite is the sync server's" bash -c '[[ "$1" == "$2/jam#s="* ]]' _ "$link" "$sync_address"
  adb shell input keyevent KEYCODE_BACK
  check "back returns from the invite to the room drawer" wait_until 10 on_screen 'text="Your Jam"'
  check "the invite content is replaced" wait_until 10 off_screen 'text="Copy link"'
  adb shell input keyevent KEYCODE_BACK
  if on_screen 'content-desc="Close sheet"'; then tapnode content-desc "Close sheet"; fi
  # Its own invite opened here is refused: this phone stays the host, on its own profile.
  check "the invite reaches nori" open_invite "$link" app || return 1
  check "its own invite is refused" wait_until 10 on_screen 'text="That’s your own Jam"' || return 1
  check "and it still hosts" bash -c "'$app' remote view | grep -q 'hosting=true'"
  check "on its own profile" wait_for server "$APP_URL" 5
  "$app" open devices >/dev/null
  tapnode text "Your Jam"
  check "the jam's page replaces the drawer" wait_until 10 on_screen 'text="Who can join"'
  # Remote songs are octo-fiesta's; this profile is Navidrome's. The switch would sit between these two.
  no_remote_songs() { local tree; tree=$(ui); [[ "$tree" == *"Let guests listen along"*"Show to people nearby"* && "$tree" != *"Allow remote songs"* ]]; }
  check "they offer no remote songs on navidrome" no_remote_songs
  adb shell input keyevent KEYCODE_BACK
  check "back returns from the jam to the room drawer" wait_until 10 off_screen 'text="Who can join"'
  adb shell input keyevent KEYCODE_BACK
  "$app" open queue >/dev/null
  jam_peer_start Gus; jam_peer_start Dee
  check "Gus joins with the link" jam_peer_says Gus "jam join $link" '^jam joined' || return 1
  check "and sees the host's queue" wait_until 20 jam_peer_says Gus "jam view" 'queue=[^ ]'
  jam_peer Gus "jam ask $lib_song Far Song Two" >/dev/null
  check "Gus's request comes in by itself" wait_until 20 on_screen 'text="Asked by Gus"' || return 1
  # A provider's song Dee asks for is refused without remote songs (only its id and words travel, nothing
  # streams it); Dee's library song after it comes in alone.
  jam_peer Dee "jam join $link" >/dev/null
  wait_until 20 jam_peer_says Dee "jam view" 'queue=[^ ]'
  jam_peer Dee "jam ask ext-e2e-refused Refused provider request" >/dev/null
  jam_peer Dee "jam ask $(song_id "Far Song One") Far Song One" >/dev/null
  # A small screen folds the two over the queue into one line; the jam's page has both.
  tapnode content-desc More
  check "and Dee's under it" wait_until 20 on_screen 'text="Asked by Dee"' || return 1
  adb shell input keyevent KEYCODE_BACK
  check "the provider's song never comes in" bash -c "! '$app' remote view | grep -q 'Refused provider request'"
  "$app" open devices >/dev/null
  # Who asks comes before how many joined; the jam's page lists both.
  check "the devices sheet says who asks" wait_until 10 on_screen 'text="Gus asked for “Far Song Two”"'
  # On a small screen the second is below the fold.
  lists_both() { scrolled_to 'text="Gus"' && scrolled_to 'text="Dee"'; }
  tapnode text "Your Jam"
  check "and its page lists both" lists_both
  adb shell input keyevent KEYCODE_BACK
  adb shell input keyevent KEYCODE_BACK
  check "the devices sheet closes before deciding requests" wait_until 10 off_screen 'content-desc="Close sheet"'
  tapnode content-desc More
  check "Dee's Decline button can be tapped" tapnode content-desc Decline 2 || return 1
  check "Decline takes Dee's request away" wait_until 10 off_screen 'text="Asked by Dee"'
  adb shell input keyevent KEYCODE_BACK
  tapnode content-desc Accept
  queued() { [[ "$(field upNext)" == *"$lib_song"* ]]; }
  check "Accept queues Gus's song" wait_until 15 queued
  check "nothing of the provider's was queued" bash -c "! '$app' state | grep -q 'ext-'"
  check "its row says Gus added it" wait_until 10 on_screen 'content-desc="Added by Gus"'
  check "Gus sees it in the host's queue, by him" wait_until 15 jam_peer_says Gus "jam view" 'Far Song Two by Gus'
  tapnode text "Far Song Two"
  check "and it plays" wait_for title "Far Song Two" 15
  "$app" open devices >/dev/null
  end_jam
  adb shell input keyevent KEYCODE_BACK
  check "End Jam ends it for the guests" wait_until 15 jam_peer_says Gus "jam view" '^jam none'
  check "and here" wait_until 10 bash -c "'$app' remote view | grep -q 'no jam'"
  jam_peers_stop
  # Its own invite to the jam it ended changes nothing, and a new one starts at once.
  check "the ended invite reaches nori" open_invite "$link" app || return 1
  check "its ended jam's invite says so" wait_until 10 on_screen 'text="This Jam has ended"'
  check "on its own profile, in no jam" bash -c "'$app' remote view | grep -q 'no jam'"
  check "no jam under the song" off_screen 'text="Jam · '
  "$app" open devices >/dev/null
  check "the devices sheet offers a jam again" wait_until 10 on_screen 'text="Start a Jam"'
  check "restarting the jam expands the existing devices sheet" start_jam || return 1
  check "and it starts at once" wait_until 5 on_screen 'text="Your Jam"'
  end_jam
  adb shell input keyevent KEYCODE_BACK
  check "and ends" wait_until 10 bash -c "'$app' remote view | grep -q 'no jam'"

  # This phone a guest of a jam hosted on this computer (nori-cli --sync) on another profile, of the
  # fixture Navidrome as this computer reaches it, while its own profile is the home server's.
  echo "  -- a guest of a jam on another server"
  forward_port 4533; jam_reversed=4533
  host_jam() { # host_jam <name>: a jam hosted on this computer by peer <name>, playing two songs; its link in $link
    jam_peer_start "$1"
    jam_peer "$1" "set autoFill OFF" >/dev/null
    jam_peer "$1" "add Home http://localhost:4533 admin admin" >/dev/null
    jam_peer "$1" open >/dev/null
    jam_peer "$1" "play Long Track 04" >/dev/null
    jam_peer "$1" "enqueue Long Track 05" >/dev/null
    link=$(jam_peer "$1" "jam host" | sed -n 's/^jam link //p')
    [ -n "$link" ]
  }
  # The host's peer, named as the jam shows it.
  jam_host="Mac Host"
  check "the host's jam opens" host_jam "$jam_host" || return 1
  # The invite is the sync server's page: the browser opens it, and the page hands the invite to the app.
  check "the guest invite reaches nori" open_invite "$link" || return 1
  check "the invite opens the player on the host's jam" wait_until 20 on_screen 'text="Mac Host’s Jam"' || return 1
  check "playing what the host plays" wait_for title "Long Track 04" 15
  check "the jam button says so" wait_until 10 on_screen 'content-desc="Jam · Mac Host · Not playing here"'
  no_controls() { off_screen 'content-desc="Next"' && off_screen 'content-desc="Shuffle"' && off_screen 'content-desc="Remove"'; }
  check "a guest has no shared transport" no_controls
  noris() { adb shell dumpsys activity activities | grep -c "Hist .*$pkg/.*MainActivity"; }
  check "the invite went to the nori already open" test "$(noris)" = 1
  check "watching is clearly marked" wait_until 10 on_screen 'content-desc="Unmute Jam on this device"'
  check "the host's clock advances while watching" wait_for advancing True 10
  # A guest has no library of its own: it browses the host's, without the host account's playlists. Asked
  # for while the player still opens, the page stays under it.
  library_opens() { "$app" open library >/dev/null; wait_until 3 on_screen 'text="Albums"'; }
  check "its Library lists the host's albums" wait_until 10 library_opens
  check "without the account's playlists" off_screen 'text="Playlists"'
  far=$(api search3 "&songCount=1&albumCount=0&artistCount=0&query=Far%20Song%20Two" | python3 -c 'import sys,json; print(json.load(sys.stdin)["subsonic-response"]["searchResult3"]["song"][0]["albumId"])')
  "$app" open "album/$far" >/dev/null
  scrolled_to 'text="Far Song Two"'
  tapnode text "Far Song Two"
  check "a tap asks the host, and the row says so" wait_until 10 on_screen 'text="Asked"'
  check "the host has the request" wait_until 20 jam_peer_says "$jam_host" "jam view" 'pending=Far Song Two from '
  jam_peer "$jam_host" "jam accept" >/dev/null
  check "the host takes it" wait_until 20 jam_peer_says "$jam_host" "jam view" 'queue=.*Far Song Two by '
  check "and the row lets go" wait_until 10 off_screen 'text="Asked"'
  "$app" open queue >/dev/null
  # The song taken is the queue's last row, which a small screen keeps under the player: the panel is pushed up.
  asked_row() {
    local size; size=$(adb shell wm size | grep -oE '[0-9]+x[0-9]+' | tail -1)
    for _ in 1 2 3 4; do wait_until 3 on_screen 'content-desc="Added by ' && return 0
      adb shell input swipe $((${size%x*} / 2)) $((${size#*x} * 2 / 5)) $((${size%x*} / 2)) $((${size#*x} / 4)) 800; done
    return 1
  }
  check "the host's queue says it was asked for here" asked_row
  watch_from_now
  tapnode content-desc "Unmute Jam on this device"
  check "Unmuting plays the host's music on this phone" sounds 30
  check "the guest follows before it starts" wait_until 10 grep -q 'following: Start' "$watching"
  check "the guest timeline never seeks back to the song's start" bash -c '! grep -Eq "rust player: to song [0-9]+ at 0 ms" "$1"' _ "$watching"
  tapnode content-desc "Pause on this device"
  check "a guest can disconnect their own audio" silent 10
  check "the host plays through the local pause" jam_peer_says "$jam_host" now ' playing '
  tapnode content-desc "Rejoin live Jam"
  check "the guest can rejoin" sounds 15
  # Listening along is playback as any other: the service in the foreground, its notification the
  # jam's song with whose jam it is, on through the background and the screen off (the deep buffer's
  # bursts keep coming).
  jam_notified() { adb shell dumpsys notification --noredact | grep -A40 'pkg=dev.nori.music' | grep -q 'android.subText=String (Jam · Mac Host)'; }
  check "the notification says whose jam it is" wait_until 10 jam_notified
  in_foreground() { adb shell dumpsys activity services dev.nori.music | grep -q 'isForeground=true'; }
  adb shell input keyevent 3
  check "the screen goes off" screen_off
  check "in the background, screen off, the service stays in the foreground" in_foreground
  check "and the music goes on" bursts_continue
  check "and on" bursts_continue
  "$app" wake >/dev/null
  "$app" launch >/dev/null
  check "back in the app, the jam plays here" wait_for playing True 10
  # A plain guest's pause holds its own listening (the host plays on); play joins the jam where it is then.
  "$app" do pause >/dev/null
  check "a guest's pause is its own" silent 10
  check "the player says the jam plays on" wait_until 10 on_screen 'text="Paused here · Jam still playing"'
  check "and the host plays on" jam_peer_says "$jam_host" now ' playing '
  "$app" do resume >/dev/null
  check "play joins the jam again" sounds 15
  check "the strip says the jam again" wait_until 10 off_screen 'text="Paused here · Jam still playing"'
  tapnode text Leave
  check "leaving returns to the home server" wait_for server "$APP_URL" 20
  check "and its music stops at once" silent 5
  "$app" open queue >/dev/null
  own_player() { local tree; tree=$(ui); [[ "$tree" == *'content-desc="Next"'* && "$tree" != *'text="Leave"'* && "$tree" != *'Jam on this device"'* ]]; }
  check "the player is the phone's own again" wait_until 10 own_player
  check "the host saw it leave" wait_until 15 jam_peer_says "$jam_host" "jam view" 'members=Mac Host:Host pending='
  jam_peer "$jam_host" "jam end" >/dev/null
  jam_peers_stop

  # An admin's controls are the host's: its pause pauses the jam (and so here), its play and skip too.
  echo "  -- an admin of a jam on another server"
  check "the host's jam opens" host_jam "$jam_host" || return 1
  check "the admin invite reaches nori" open_invite "$link" || return 1
  check "the invite opens the player on the host's jam" wait_until 20 on_screen 'content-desc="Unmute Jam on this device"'
  check "the phone is in the host's jam" wait_until 20 jam_peer_says "$jam_host" "jam view" 'members=Mac Host:Host,'
  jam_peer "$jam_host" "jam admins on" >/dev/null
  check "the admin transport appears" wait_until 10 on_screen 'content-desc="Next"'
  tapnode content-desc "Unmute Jam on this device"
  check "Unmuting plays the host's music" sounds 30
  check "an admin skips" wait_until 10 on_screen 'content-desc="Next"'
  "$app" do pause >/dev/null
  check "an admin's pause is the host's" wait_until 15 jam_peer_says "$jam_host" now ' paused Long Track 04'
  check "and pauses here with it" silent 15
  "$app" do resume >/dev/null
  check "its play is the host's" wait_until 15 jam_peer_says "$jam_host" now ' playing Long Track 04'
  check "and plays here with it" sounds 15
  "$app" do next >/dev/null
  check "its skip is the host's" wait_until 15 jam_peer_says "$jam_host" now ' playing Long Track 05'
  check "and here it plays the host's next song" wait_for title "Long Track 05" 20
  "$app" open "album/$far" >/dev/null
  scrolled_to 'text="Far Song Two"'
  tapnode text "Far Song Two"
  check "an admin's song tap directly plays on the host" wait_until 15 jam_peer_says "$jam_host" now ' playing Far Song Two'
  check "the admin sees the new song" wait_for title "Far Song Two" 15
  check "the admin's tap sends no approval request" jam_peer_says "$jam_host" "jam view" 'pending= '
  "$app" open queue >/dev/null
  queue_before=$(field queue)
  "$app" do "enqueue search:Long Track 04" >/dev/null
  check "an admin's queue addition goes straight to the host" wait_until 15 jam_peer_says "$jam_host" "jam view" 'queue=.*Long Track 04'
  check "the admin sees the updated queue" wait_for queue "$((queue_before + 1))" 15
  check "the admin sees the queue confirmation" wait_until 5 on_screen 'text="Added to queue"'
  tapnode text Leave
  check "leaving returns to the home server" wait_for server "$APP_URL" 20
  jam_peer "$jam_host" "jam end" >/dev/null
  jam_peers_stop

  "$app" play "$LYRICS_SONG" >/dev/null
  check "a song played after leaving plays here" sounds 20
  check "it is the one picked" wait_for title "${LYRICS_SONG#search:}" 10
  "$app" do pause >/dev/null

  # A guest whose jam ends goes home by itself when the host ends it.
  check "the host's jam opens" host_jam "$jam_host" || return 1
  check "the invite reaches nori" open_invite "$link" || return 1
  check "a guest again" wait_until 20 bash -c "'$app' remote view | grep -q 'Mac Host:HOST'"
  jam_peer "$jam_host" "jam end" >/dev/null
  check "the host ending the jam takes the guest home" wait_for server "$APP_URL" 15
  check "and says who ended it" wait_until 5 on_screen 'text="Mac Host ended the Jam"'
  jam_peers_stop
}
if want jam; then
  failures_before=$fail
  jam_checks || { [ "$fail" -gt "$failures_before" ] || check "Jam setup succeeds" false; }
  jam_peers_stop
  [ -z "${jam_reversed:-}" ] || unforward_port "$jam_reversed"
  jam_reversed=
  [ -z "${sync_server:-}" ] || sync_cleanup
  "$app" set remoteControl false >/dev/null
  forget_added
fi

if want first-sign-in; then section "the first sign-in: this phone is another device's choice at once, and its first queue refills"
  if [ "$NORI_E2E_SERVER" != local ]; then
    echo "  NOTE  needs the local server: it clears the app's data and signs the fixture in afresh"
  else
    # The app's data cleared, as a fresh install has it, and signed in on screen: the playback service starts
    # and the phone is announced (remote control is on by default) without the app being opened again.
    adb shell am force-stop "$pkg"
    data_cleared() { [ "$(adb shell pm clear "$pkg" | tr -d '\r')" = Success ]; }
    check "the app's data is cleared" data_cleared
    fixture_logged_in=0
    grant_prompts
    "$app" wake >/dev/null; "$app" launch >/dev/null
    check "the app opens signed out" wait_until 20 on_screen 'text="Welcome to nori"'
    service_stopped() { ! service_runs; }
    check "with no playback service" service_stopped
    check "the sign-in succeeds" app_up
    check "the playback service starts" wait_until 10 service_runs
    check "the phone is announced to the account's devices" wait_until 10 advertised
    # The first song of a fresh install's first queue: autofill's songs join it, as on a used install.
    "$app" set autoFill songs >/dev/null
    "$app" play "$SONG" >/dev/null
    check "the first song plays" sounds 20
    check "autofill adds songs after it" wait_for queue ">1" 20
    was=$(field title)
    "$app" do next >/dev/null
    check "next moves to another song" wait_for title "!$was" 15
  fi
fi

restore_settings
feature_finished=1
finish
