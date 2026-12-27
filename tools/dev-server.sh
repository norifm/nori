#!/usr/bin/env bash
# Local Navidrome with generated, tagged test music. Emulator reaches it at http://10.0.2.2:4533
# First login (admin/admin) is created automatically through the API.
#
# One server for the checkout and every worktree beside it: the music lives in the main checkout's .dev/,
# the database in the volume nori-dev-data, and a Navidrome already answering on 4533 (whatever its
# container is called) is used as it is. Docker or Podman, whichever is installed.
#
# On its first run it generates Alpha Waves, Beta Band and Gamma Ray Trio, each with the albums First Light
# and Second Wind: four tones of 43-112 s, every third one FLAC. The web checks (web/check/fixtures.mjs)
# play Alpha Waves' Second Wind, and go from Alpha Waves' First Light into Beta Band's Second Wind for
# their transitions. Besides them it seeds what the e2e checks need (tools/e2e-lib.sh, local mode):
#   Nori E2E / Long Album       twelve songs of 80-135 s, every third one FLAC (the bridge, album pages);
#                               05 and 06 with timed lyrics (the web's lyrics checks and screenshots)
#   Nori E2E Two / Far Side     three songs of 150-190 s off another album (crossfades are not gapless
#                               album joins), "Far Song One" the one transcoded to Opus in the checks;
#                               the web's playlist edits and a jam guest's request
#   Nori Codecs / Lossless      one Apple Lossless song of 20 s (no browser decodes ALAC: the web client's
#                               Rust decoders)
#   Taylor Swift / Midnights (Deluxe)  one generated song, an album Apple has a moving cover for under
#                               a near name: what web/check/plugins.mjs plays
#   Pale Ink / Paper Sleeve     one song under a near-white cover: the status bar's icons over a pale page
#                               (tools/feature-e2e.sh status-bar); "Pale Song" one of admin's favorites
#                               (the web's Favorites filter)
#   Nori Beats / Floor 1 to 4   songs with a beat, an album each, which AutoMix mixes (web/check/beats.mjs):
#                               what a jam's guest hears of a mix (web/check/jam-sync.mjs). Needs Node.
#   Nori Bench 1000 (playlist)  a thousand songs, for opening a long page (tools/open-bench.sh) and the
#                               web's playlist filter
set -euo pipefail
common=$(git -C "$(dirname "$0")" rev-parse --path-format=absolute --git-common-dir 2>/dev/null || true)
if [ -n "$common" ] && [ "$(basename "$common")" = .git ]; then top=$(dirname "$common"); else top="$(cd "$(dirname "$0")/.." && pwd)"; fi
root="${NORI_DEV_ROOT:-$top/.dev}"
music="$root/music"
# Files being written, outside the library the server scans and on its disk.
parts="$root/parts"
mkdir -p "$music" "$parts"
engine=$(command -v docker || command -v podman || true)
# Up to four ffmpeg jobs at once; a fifth waits for the oldest (bash 3.2 on macOS has no `wait -n`).
jobs_pids=()
run_job() {
  if [ "${#jobs_pids[@]}" -ge 4 ]; then
    wait "${jobs_pids[0]}"
    jobs_pids=("${jobs_pids[@]:1}")
  fi
  "$@" &
  jobs_pids+=("$!")
}
wait_jobs() {
  local pid
  for pid in "${jobs_pids[@]+"${jobs_pids[@]}"}"; do
    wait "$pid"
  done
  jobs_pids=()
}
# ffmpeg's output written beside the library and renamed into it, so a file there is whole, even from a
# job that outlives a run cut short; a file already there is kept.
encode() { # encode <file> <ffmpeg options>
  local f="$1"; shift
  [ -e "$f" ] && return 0
  run_job encode_now "$f" "$@"
}
encode_now() {
  local f="$1" name="${1#"$music/"}"; shift
  local part="$parts/${name//\//%}"
  ffmpeg -loglevel error -y "$@" "$part" && mv "$part" "$f"
}

seeded=0
# Marked seeded only once every job has made its file.
if [ ! -f "$music/.seeded" ]; then
  n=0
  for artist in "Alpha Waves" "Beta Band" "Gamma Ray Trio"; do
    for album in "First Light" "Second Wind"; do
      d="$music/$artist/$album"; mkdir -p "$d"
      encode "$d/cover.jpg" -f lavfi -i "color=c=0x$(printf '%02x%02x%02x' $((n*40%256)) $((n*90%256)) $((n*150%256))):s=600x600" -frames:v 1
      for t in 1 2 3 4; do
        n=$((n+1)); ext=mp3; [ $((n%3)) = 0 ] && ext=flac
        encode "$d/0$t - Track $t.$ext" -f lavfi -i "sine=frequency=$((200+n*25)):duration=$((40+n*3))" \
          -metadata title="Track $t of $album" -metadata artist="$artist" -metadata album_artist="$artist" \
          -metadata album="$album" -metadata track="$t" -metadata date="$((2000+n))" -metadata genre="Test"
      done
    done
  done
  wait_jobs
  touch "$music/.seeded"; seeded=1
fi

# Something like music for the e2e checks: a chord that moves, a beat, a little noise - so AutoMix has
# something to measure, and a transcode is not all silence.
song() { # song <file> <title> <artist> <album> <track> <seconds> <seed> [codec]
  local f="$1" s="$7" codec=()
  [ -n "${8:-}" ] && codec=(-c:a "$8")
  encode "$f" -f lavfi -i "sine=frequency=$((110+s*7)):duration=$6" -f lavfi -i "sine=frequency=$((330+s*11)):duration=$6" \
    -f lavfi -i "anoisesrc=d=$6:c=pink:a=0.05" \
    -filter_complex "[0][1][2]amix=inputs=3,volume=2,apulsator=hz=2:amount=0.6[a]" -map "[a]" -ac 2 -ar 44100 \
    -metadata title="$2" -metadata artist="$3" -metadata album_artist="$3" -metadata album="$4" \
    -metadata track="$5" -metadata date="${YEAR:-2024}" -metadata genre="Test" ${codec[@]+"${codec[@]}"}
}
d="$music/Nori E2E/Long Album"
if [ ! -f "$d/.done" ]; then
  mkdir -p "$d"
  encode "$d/cover.jpg" -f lavfi -i "color=c=0x406080:s=600x600" -frames:v 1
  for t in $(seq 1 12); do
    ext=mp3; [ $((t%3)) = 0 ] && ext=flac
    song "$d/$(printf %02d "$t") - Long Track $(printf %02d "$t").$ext" "Long Track $(printf %02d "$t")" "Nori E2E" "Long Album" "$t" $((75 + t*5)) "$t"
  done
  wait_jobs
  touch "$d/.done"; seeded=1
fi
d="$music/Nori E2E Two/Far Side"
if [ ! -f "$d/.done" ]; then
  mkdir -p "$d"
  encode "$d/cover.jpg" -f lavfi -i "color=c=0x806040:s=600x600" -frames:v 1
  song "$d/01 - Far Song One.mp3" "Far Song One" "Nori E2E Two" "Far Side" 1 190 21
  song "$d/02 - Far Song Two.mp3" "Far Song Two" "Nori E2E Two" "Far Side" 2 170 22
  song "$d/03 - Far Song Three.flac" "Far Song Three" "Nori E2E Two" "Far Side" 3 150 23
  wait_jobs
  touch "$d/.done"; seeded=1
fi
d="$music/Nori Codecs/Lossless"
if [ ! -f "$d/.done" ]; then
  mkdir -p "$d"
  encode "$d/cover.jpg" -f lavfi -i "color=c=0x608040:s=600x600" -frames:v 1
  song "$d/01 - Lossless Song.m4a" "Lossless Song" "Nori Codecs" "Lossless" 1 20 31 alac
  wait_jobs
  touch "$d/.done"; seeded=1
fi

d="$music/Taylor Swift/Midnights (Deluxe)"
if [ ! -f "$d/.done" ]; then
  mkdir -p "$d"
  encode "$d/cover.jpg" -f lavfi -i "color=c=0x304050:s=600x600" -frames:v 1
  YEAR=2022 song "$d/01 - Generated Song.mp3" "Generated Song" "Taylor Swift" "Midnights (Deluxe)" 1 60 41
  wait_jobs
  touch "$d/.done"; seeded=1
fi
d="$music/Pale Ink/Paper Sleeve"
if [ ! -f "$d/.done" ]; then
  mkdir -p "$d"
  encode "$d/cover.jpg" -f lavfi -i "color=c=0xf4f1ea:s=600x600" -frames:v 1
  song "$d/01 - Pale Song.mp3" "Pale Song" "Pale Ink" "Paper Sleeve" 1 30 51
  wait_jobs
  touch "$d/.done"; seeded=1
fi
d="$music/Nori Beats"
if [ ! -f "$d/.done" ] && command -v node >/dev/null; then
  mkdir -p "$d"
  node "$(dirname "$0")/../web/check/beats.mjs" "$d"
  touch "$d/.done"; seeded=1
fi

# Timed, original words for deterministic lyrics checks, including an upcoming song.
for track in 05 06; do
  lyrics="$music/Nori E2E/Long Album/$track - Long Track $track.lrc"
  if [ ! -f "$lyrics" ]; then
    cat > "$parts/$track.lrc" <<EOF
[00:01.00]Nori fixture $track line one
[00:05.00]Nori fixture $track line two
[00:10.00]Nori fixture $track line three
[00:15.00]Nori fixture $track line four
EOF
    mv "$parts/$track.lrc" "$lyrics"
    seeded=1
  fi
done

if curl -sf -m 2 localhost:4533/ping >/dev/null; then
  echo "navidrome: already running on 4533"
else
  [ -n "$engine" ] || { echo "neither docker nor podman is installed" >&2; exit 1; }
  "$engine" rm -f nori-navidrome >/dev/null 2>&1 || true
  # The database in a volume of its own, not a folder shared from the host: SQLite on Docker Desktop's file
  # sharing (a Mac) dies of a bus error mid-scan and leaves the database corrupt (tools/bgtest does the same).
  # The volume is written as the image's own user.
  "$engine" run -d --name nori-navidrome -p 4533:4533 \
    -e ND_SCANNER_SCHEDULE=@every\ 1m -e ND_LOGLEVEL=info \
    -v "$music:/music:ro" -v nori-dev-data:/data docker.io/deluan/navidrome:latest >/dev/null
  for _ in $(seq 30); do curl -sf localhost:4533/ping >/dev/null && break; sleep 1; done
  seeded=1
fi
curl -sf -X POST localhost:4533/auth/createAdmin -H 'content-type: application/json' \
  -d '{"username":"admin","password":"admin"}' >/dev/null || true
# New songs are scanned now rather than at the next minute's scan, and waited for.
a="u=admin&p=admin&v=1.16.1&c=dev&f=json"
if [ "$seeded" = 1 ] || ! curl -s "localhost:4533/rest/search3?$a&query=Long%20Track%2012&songCount=1" | grep -q '"song"'; then
  curl -s "localhost:4533/rest/startScan?$a" >/dev/null || true
  for _ in $(seq 120); do
    curl -s "localhost:4533/rest/search3?$a&query=Far%20Song%20Three&songCount=1" | grep -q '"song"' &&
      ! curl -s "localhost:4533/rest/getScanStatus?$a" | grep -q '"scanning":true' && break
    sleep 1
  done
fi
# A playlist of a thousand songs, for opening and scrolling a long page (tools/open-bench.sh): every song
# the server has, in turn, over again when there are fewer than a thousand. Made once.
big="Nori Bench 1000"
if ! curl -s "localhost:4533/rest/getPlaylists?$a" | grep -q "\"name\":\"$big\""; then
  ids=$(curl -s "localhost:4533/rest/search3?$a&query=&songCount=1000&artistCount=0&albumCount=0" |
    python3 -c 'import sys, json
songs = json.load(sys.stdin)["subsonic-response"].get("searchResult3", {}).get("song", [])
print("&".join("songId=" + songs[i % len(songs)]["id"] for i in range(1000)) if songs else "")')
  [ -n "$ids" ] && curl -s -X POST "localhost:4533/rest/createPlaylist" --data "$a&name=${big// /%20}&$ids" >/dev/null &&
    echo "navidrome: made the playlist \"$big\""
fi
# Pale Song a favorite of admin's, for the songs list's Favorites filter (web/check/check.mjs): starred
# again on every run, should a check have taken it off.
pale=$(curl -s "localhost:4533/rest/search3?$a&query=Pale%20Song&songCount=1&artistCount=0&albumCount=0" |
  python3 -c 'import sys, json; print(next((s["id"] for s in json.load(sys.stdin)["subsonic-response"].get("searchResult3", {}).get("song", []) if s["title"] == "Pale Song"), ""))')
[ -n "$pale" ] && curl -s "localhost:4533/rest/star?$a&id=$pale" >/dev/null
echo "navidrome: http://localhost:4533  (admin/admin)"
