#!/usr/bin/env bash
# Audio, end to end, where only a device can say: the AudioTrack playing, paused and resumed from media
# keys, the background and a screen that is off; offload taken up and given back; the equalizer's in-place
# resize of the track; AutoMix measuring songs out of the media3 cache; a seek surviving a force stop; a
# transcode whose stated length the bytes never reach. How music is mixed, sped up, skipped, sought and
# planned is Rust's and tested there (cargo test; docs/developers/testing.md lists what moved where).
#   tools/audio-e2e.sh [--only <section>,...] [--list] [song-ref] [other-song-ref]
#   NORI_E2E_SERVER=local for tools/dev-server.sh
source "$(dirname "$0")/e2e-lib.sh"
SECTIONS="play transport empty coldkey processing crossfade eq tuning automix restart container-seek transcode errors"
list_sections
song=${1:-$SONG}
other=${2:-$OTHER}
whole_run_log
echo "== audio end to end against $([ "$NORI_E2E_SERVER" = local ] && echo "the local server" || echo "the real server")"
local_server_up
adb shell am force-stop "$pkg" >/dev/null 2>&1
app_up >/dev/null || { echo "the app did not come up"; exit 1; }
remember_settings offload autoMix eq
plain_sound
playing_now() { [ "$(field playing)" = True ] && playing_audio || { "$app" play "$song" >/dev/null; sounds 20; }; }

if want play; then section play
  "$app" play "$song" >/dev/null
  check "plays a song" sounds 20
  check "and the bursts keep coming over a whole buffer" bursts_continue
fi

if want container-seek && [ "$NORI_E2E_SERVER" = local ]; then section "M4A seeking through Android's source"
  "$app" play 'search:Lossless Song' >/dev/null
  check "the M4A fixture plays" sounds 20
  check "the M4A fixture is selected" wait_for title 'Lossless Song' 10
  "$app" do pause >/dev/null
  check "M4A pauses" silent 10
  "$app" do 'seek 10000' >/dev/null
  m4a_sought() { local at; at=$(field positionMs); [ "${at:-0}" -ge 9500 ] && [ "${at:-0}" -le 10500 ]; }
  check "the paused M4A seek sticks" wait_until 10 m4a_sought
  "$app" do resume >/dev/null
  check "the sought M4A plays through the AudioTrack" sounds 10
  check "M4A continues beyond the seek" wait_for positionMs '>11500' 10
  check "the sought M4A stays selected" test "$(field title)" = 'Lossless Song'
  # The fixture is 20 s long: the sections after it play the suite's own song.
  "$app" play "$song" >/dev/null; sounds 20
fi

if want transport; then section "transport from outside the app"
  playing_now
  media_key pause; check "media key pause stops the track" silent 10
  media_key play; check "media key resume" sounds 10
  adb shell input keyevent KEYCODE_HOME
  media_key pause; silent 10
  # A real wait, the one thing measured here: the app in the background, paused long enough for the
  # system to treat it as idle (the service drops to the background, the track is stopped and kept).
  sleep 20
  media_key play
  check "resume after 20 s paused in the background" sounds 10
  check "and the bursts keep coming" bursts_continue
  check "the screen goes off" screen_off
  media_key pause; check "media key pause with the screen off" silent 10
  media_key play; check "and resume with the screen off" sounds 10
  check "the bursts keep coming with the screen off" bursts_continue
  adb shell input keyevent KEYCODE_WAKEUP; adb shell wm dismiss-keyguard >/dev/null 2>&1
  app_up >/dev/null   # back in the foreground: the settings below need the app's own hooks
fi

if want empty; then section "play on an empty queue"
  engine_lock() {
    local power state=free
    power=$(adb shell dumpsys power) && [[ "$power" == *"Wake Locks:"* ]] || return 1
    if grep -E '^ *PARTIAL_WAKE_LOCK +.*nori:engine' <<< "$power" >/dev/null; then state=held; fi
    [ "$state" = "$1" ]
  }
  # A remote can send Play with no queue. Keep the player alive throughout and use PCM
  # so the lock must be held again as soon as the replacement queue plays.
  offload=$(field offload | tr 'TF' 'tf')
  "$app" set offload false >/dev/null
  playing_now
  check "the first queue holds the CPU lock" wait_until 10 engine_lock held
  "$app" do pause >/dev/null
  check "the player pauses" wait_for playing False 10
  check "pause releases the CPU lock" wait_until 10 engine_lock free
  "$app" do clearqueue >/dev/null
  check "the queue is empty" wait_for queue 0 10
  watch_from_now
  "$app" do remoteplay >/dev/null
  check "remote Play reached the empty player" waitfor_log "rust player: play asked for" 10
  check "the empty player leaves the CPU free" engine_lock free
  "$app" play "$song" >/dev/null
  check "a replacement queue plays" sounds 20
  check "playback holds the CPU lock" wait_until 10 engine_lock held
  "$app" do clearqueue >/dev/null
  check "the replacement queue is empty" wait_for queue 0 10
  check "clearing during playback releases the CPU lock" wait_until 10 engine_lock free
  "$app" set offload "$offload" >/dev/null
fi

if want coldkey; then section "a play key with nori not running"
  # media3's receiver starts the service as a foreground service, which only playing brings into the
  # foreground: with nothing saved to play the press must start nothing (MediaButtons).
  # A key pressed while the system still routes it to the stopped app's window or session is lost.
  let_go() { ! adb shell dumpsys window | grep -q "mCurrentFocus=.*$pkg/" && ! adb shell dumpsys media_session | grep -q "Media button session is $pkg/"; }
  playing_now
  "$app" do pause >/dev/null; wait_for playing False 10 >/dev/null
  adb shell am force-stop "$pkg" >/dev/null 2>&1; wait_until 10 let_go
  media_key play
  check "resumes the saved queue" sounds 20
  app_up >/dev/null
  "$app" do clearqueue >/dev/null
  check "the emptied queue is saved" wait_until 15 bash -c "'$app' queuesaved 2>/dev/null | grep -qx false"
  adb shell am force-stop "$pkg" >/dev/null 2>&1; wait_until 10 let_go
  adb logcat -c
  media_key play
  declined() { adb logcat -d -s MediaButtonReceiver:I | grep -q "does not start the media button event target service"; }
  check "with nothing saved it is declined" wait_until 10 declined
  # A running service is a ServiceRecord; SystemUI's binding from before the force stop stays listed, dead.
  check "and starts no service" bash -c "! adb shell dumpsys activity services '$pkg' | grep -q 'ServiceRecord{.*PlaybackService'"
  app_up >/dev/null
  "$app" play "$song" >/dev/null; sounds 20
fi

if want processing; then section "offload and the equalizer switched while it plays"
  # The limiter, mono and AutoMix switched under the music are the engine's (engine.rs
  # the_limiter_and_mono_..., automix_switched_on_while_playing_...); here only what reaches the platform.
  playing_now
  for setting in "eq true" "eq false" "offload false" "offload true"; do
    "$app" set $setting >/dev/null
    case "$setting" in
      "eq true") wait_for dspActive True 10 >/dev/null ;;
      "offload false") wait_for offloadWanted False 10 >/dev/null ;;
      "offload true") wait_for offloadWanted True 10 >/dev/null ;;
    esac
    check "still playing after $setting" sounds 10
  done
fi

if want crossfade; then section "a crossfade on the device"
  # Where the mix is planned, held and heard, and how the bar walks through it, is checked sample for
  # sample in crates/player/tests/pipeline/crossfade.rs and crates/engine/tests; here only that a real
  # track plays a mix through without stopping.
  "$app" set crossfadeSec 8 >/dev/null
  "$app" play "$song" >/dev/null; sounds 20
  "$app" do "playnext $other" >/dev/null
  wait_for durationMs ">30000" 10 >/dev/null
  leaving=$(field title); dur=$(field durationMs)
  # 30 s before the end: a song with a long outro plans its mix up to about 20 s early, and a seek past
  # the planned start rightly goes straight on to the next song, with no mix to see.
  "$app" do "seek $((dur - 30000))" >/dev/null
  check "the mix is heard as the song ends" wait_for mixing True 45
  check "the next song plays out of it" wait_for title "!$leaving" 30
  check "with the track sounding throughout" sounds 5
  "$app" set crossfadeSec 0 >/dev/null
fi

if want eq; then section "the equalizer leaves without stopping the track"
  playing_now
  "$app" set eq true >/dev/null; wait_for dspActive True 10 >/dev/null
  "$app" set eq false >/dev/null
  check "still playing after the EQ leaves" sounds 5
fi

if want tuning; then section "the buffer is shallow only while a sound page is tuned, in place"
  # A change made on a sound page (the equalizer, the sound settings) trades the deep buffer for one heard
  # at once, given back as the page or the app goes (the service's tuning, from the activity's controller).
  # The AudioTrack is resized in place by crates/android track.rs, which only a device has; what it plays
  # is tested there on a simulated track.
  playing_now
  "$app" open home >/dev/null
  watch_from_now
  "$app" set eq true >/dev/null
  check "a change elsewhere is made in place" waitfor_log "the change is heard after [0-9]+ ms" 10
  check "and keeps the deep buffer" never "shallow [0-9]+ ms"
  "$app" open equalizer >/dev/null
  "$app" set limiter true >/dev/null
  check "tuned, the shallow buffer, in place" waitfor_log "shallow [0-9]+ ms.*topped up at" 15
  adb shell input keyevent KEYCODE_HOME
  check "out of sight, the deep buffer is back, in place" waitfor_log "deep again in place" 15
  check "still playing out of sight" sounds 5
  check "the track was never reopened for it" never "rust AudioTrack: .*(160|80) ms"
  "$app" launch >/dev/null
  "$app" open settings/sound >/dev/null
  watch_from_now
  "$app" set limiter false >/dev/null
  check "tuned on the sound settings, the shallow buffer" waitfor_log "shallow [0-9]+ ms.*topped up at" 15
  "$app" open home >/dev/null
  check "off them, the deep buffer is back" waitfor_log "deep again in place" 15
  "$app" set eq false >/dev/null
  check "still playing" sounds 5
fi

if want automix; then section "AutoMix measures the songs coming up on the device"
  # Lyrics can trigger analysis before AutoMix is on. Check the stored result for the next song.
  album=$(mix_album)
  first=$(api getAlbum "&id=$album" | python3 -c "import json,sys; print(json.load(sys.stdin)['subsonic-response']['album']['song'][0]['id'])")
  "$app" play "album:$album" >/dev/null
  check "the album starts on its first song" wait_for songId "$first" 20
  check "the album plays" sounds 20
  "$app" set autoMix smooth >/dev/null
  check "AutoMix is on" wait_for autoMix SMOOTH 10
  measured() { [ "$("$app" measured "$1")" = true ]; }
  if check "another song is queued" wait_for upNext "!" 10; then
    check "the next song has an analysis" wait_until 120 measured "${WAITED%% *}"
  fi
  "$app" set autoMix off >/dev/null
fi

if want restart; then section "seek after a restart"
  # Pause, kill, reopen, seek while paused, play: the seek has to win over the restored position. The
  # queue is restored from the core's saved copy by a new service, shuffled, repeating and marked as it was
  # (what is saved is the core's, playlist.rs shuffle_repeat_and_marks_are_saved_with_the_queue); the seek
  # logic itself is controls.rs a_seek_while_paused_sticks_and_play_resumes_from_it.
  "$app" play "album:$(mix_album)" >/dev/null; sounds 20
  "$app" do shuffle >/dev/null; wait_for shuffle True 10 >/dev/null
  "$app" do repeat >/dev/null; wait_for repeat ALL 10 >/dev/null
  "$app" do "playnext $song" >/dev/null; wait_until 10 bash -c "'$app' state | grep -q '\"upNextQueued\":\"1'"
  next=$(field upNext); queued=$(field upNextQueued)
  "$app" do "seek 10000" >/dev/null; wait_for positionMs ">9000" 10 >/dev/null
  "$app" do pause >/dev/null; wait_for playing False 10 >/dev/null
  adb shell am force-stop "$pkg" >/dev/null 2>&1
  app_up >/dev/null
  # Cold boot: wait for the queue to be back before touching it.
  wait_for title "!" 60 >/dev/null
  check "shuffle is still on after a restart" wait_for shuffle True 10
  check "in the same order" test "$(field upNext)" = "$next"
  check "the song added by hand still marked" test "$(field upNextQueued)" = "$queued"
  check "and repeat too" wait_for repeat ALL 10
  "$app" do "seek 30000" >/dev/null
  wait_for positionMs ">27000" 10 >/dev/null; b=$WAITED
  check "a seek while paused after a restart sticks ($b)" test "${b:-0}" -ge 27000 -a "${b:-0}" -le 33000
  "$app" do resume >/dev/null
  check "play resumes from the seek" wait_for positionMs ">30500" 10
  check "and sounds" sounds 10
  "$app" do shuffle >/dev/null; wait_for shuffle False 10 >/dev/null
  "$app" do repeat >/dev/null; "$app" do repeat >/dev/null; wait_for repeat OFF 10 >/dev/null
fi

if want transcode; then section "a transcode stated longer than it is"
  if [ -z "$TRANSCODED" ]; then
    echo "  NOTE  only against the local server (NORI_E2E_SERVER=local), whose proxy overstates transcodes"
  else
    # tools/lying-proxy.py claims a quarter more bytes than the Opus transcode has and answers 416 past
    # the real end: the song has to play to its real end and the queue go on, with no error.
    "$app" set wifiQuality opus:128 >/dev/null
    "$app" set clearStreamCache true >/dev/null
    "$app" play "$TRANSCODED" >/dev/null
    check "the transcoded song plays" sounds 20
    "$app" do "enqueue $other" >/dev/null
    wait_for durationMs ">30000" 10 >/dev/null
    leaving=$(field title); dur=$(field durationMs)
    "$app" do "seek $((dur - 8000))" >/dev/null
    check "it plays past its real end into the next song" wait_for title "!$leaving" 30
    check "which sounds" sounds 10
    check "with no error" test -z "$(field error)"
    "$app" set wifiQuality raw >/dev/null
  fi
fi

if want errors; then section errors
  # The player's error events (RustPlayer.kt), over the whole run.
  errs=$(run_errors)
  check "no playback errors in the log ($errs)" test "$errs" -eq 0
fi
restore_settings
finish
