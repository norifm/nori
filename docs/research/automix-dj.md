# AutoMix: a DJ planner and a better Smooth (November 2026)

The plan for rebuilding AutoMix's planner, its analysis inputs and the mixer's effects. Research behind it:
`automix-software.md` (open-source code, products, DJ practice; BitChord read in full) and `automix-papers.md`
(20 papers, 31 rules). "A" is the outgoing song, "B" the incoming one.

## 1. What is wrong today (measured)

On the owner's phone (0.9.0, rock and alternative, DJ style), 20 of 26 transitions in a morning were plain fades and
none had an effect; the echo of the old drop cut went with #148. The lab (§6) on 107 of the owner's songs and 40
popular ones, every ordered pair:

| | Smooth | DJ |
|---|---|---|
| plain fades | 92 % | 38 % (before the echo-out: 83 %) |
| beat-matched | 7.5 % | 17 % |
| why not matched | tempo gap 47 %, no reliable grid 42 % | same |

- **End grids fail on steady music.** Of the song ends whose constant grid failed, about half have beats Beat This!
  tracks at 95–100 % regularity with no drift when it reads the 30 s *before* the song's closing breakdown. The end
  grid was measured over the last 40 s of music, coda and feedback included.
- **One constant grid per end** cannot say where an end drifts, speeds up, turns beatless or holds a clean loop.
- **Unmatched pairs have one answer, a fade.** 21–41 % tempo gaps are common in rock; nothing but a fade (or now an
  echo-out, which flams against B's other tempo when the two overlap) handles them.
- **Smooth's fades are "underwater":** a low-pass from 18 kHz to 500 Hz over the whole fade, the sound Apple dropped
  in iOS 27.
- **Length is capped by fixed numbers**, not by what the two ends allow.

## 2. Principles from the research

- Placement matters most: never cut, echo or brake inside a sung phrase; never put an effect on a fade-out; B lands
  on a phrase start (DJustify: ratings 2.0 → 5.0 when fixed; Bittner).
- Tempo: fold octaves; split a change between both songs, slowing weighed 1.31× speeding (Ishizaki); glide, at most
  about 1 % a beat; listeners object from about ±10 % a song. Beyond what that covers, do not overlap two grooves:
  overlap only where one side is beatless, hold B's drums back until A leaves so only its notes ride under A's band
  (Mosaikbox: muting B's drums where the rhythms differ raised ratings from 3.08 to 3.46), or hand over with a move
  whose shared audio has no beat of A's under B's.
- One bass at a time, swapped on a downbeat (instant or one bar); B's highs before the bass; B rises early, A holds
  until the swap; flat summed energy; mids only dip, on a timbre clash or two voices.
- Length comes from the material: locked instrumental blends run long (8–32 bars, more over loops), anything with a
  voice on both sides 4 bars or a handover.
- Variety comes from which sections meet, and from a Markov rule against repeating a marked move; never a random
  shuffle; the same pair always gets the same plan.

[Kim et al.](https://program.ismir2020.net/static/final_papers/352.pdf)
found peaks in transition length at multiples of 32 beats in dance mixes.
That supports keeping a phrase boundary when correcting a level jump.
[Research on learned DJ transitions](https://www.sony.com/en/SonyInfo/technology/publications/automatic-dj-transitions-with-differentiable-audio-effects-and-generative-adversarial-networks/)
evaluated faders and EQ together in listening tests. Check their combined
effect in rendered audio. A smooth fader can still expose a sudden kick
when the bass filter opens.

## 3. Analysis: each end as a beat map with bar profiles

Each song keeps, for its first and last minute (A's before its closing breakdown):
- **beats and downbeats** (Beat This! where it is sure, the classical tracker otherwise), not one constant grid;
- per bar: loudness, low band (the kick), onset strength (is there a beat), voice level;
- derived, in the planner: steady runs and their local tempo, clean loopable bars (instrumental, steady level, on
  the grid), beatless stretches, the kick at the join, energy at the join.

For a quick bass swap, use the incoming song's low-frequency power
at the swap, even if its opening sounded different. Version 35 stores
the percentage below 150 Hz every 200 ms for the first minute. The
analyzer uses the spectra it already computed for beat tracking. This
adds at most 300 bytes to a row. If the channels cancel in mono or
the measurement is missing, use the original estimate. Stereo levels
still determine how loud the phrase is.

The constant end grid stays as the summary the planner already reads, measured before the closing breakdown.

## 4. The mixer and engine

New per transition (all allocation-free once configured, all off unless a plan asks):
- **filters on B**: low-pass and high-pass sweeps on the incoming deck ("filter in", the filter melt);
- **Drum separation** uses median filters (Fitzgerald 2010) to soften B's hits when both beats would be audible
  for at least a second. The engine buffers 4,096 incoming frames at 44.1 kHz so the filtered and original
  samples stay in phase throughout the 30 ms crossfade. The hold ends before B's first detected vocal to
  preserve consonants. On an M4 Pro, the release mixer benchmark took 40 ms for a 12 s stereo transition
  with a 10 s hold at 44.1 kHz. A plain fade took 2.5 ms.
- **mid dip** on both decks (a peaking cut shaped over the overlap) for Smooth's three-band blend and voice clashes;
- **echo** repeats a filtered slice of the outgoing song. When the slice ends before the first repeat, the
  taps alternate between left and right. Their sum stays the same when played in mono.
- **reverb** leaves a longer tail over sparse openings. Over a kick or a voice the tail decays in about a bar.
  Both effects recede as the incoming signal rises. The feedback keeps running so the tail can return in a pause.
- **brake** (tape stop): A read at a speed falling to zero over 2–8 beats, pitch falling with it;
- **tempo ramp over loops**: A's and B's loops played while one master tempo moves both, so gaps of 10–40 % can be
  crossed with both grooves locked (BitChord's loop mix; split per Ishizaki so neither song strays past half the gap).

An ending that has already faded can leave a quiet pickup exposed.
When the singers have room, the incoming fader, filter and bass can
open together within the first bar. A beatless coda can start with the
decay of a much louder chord. Start the mix under the chord if there is
room and the last line has finished.

A track's average loudness can hide a big change at the cue. Compare
adjacent seconds of the two decks together, following each deck's
playback speed and fader. Ease a sudden entrance back to full level
over the next few seconds. Leave room for a final hit from the outgoing
track and for a second accent in the intro. When a band comes in
several bars after a quiet pickup, keep the pickup at its own level.
Lower the incoming fader just before the attack and bring it back up
while the band plays. If a loud entrance falls on the last beat,
the gain can keep returning to normal for up to 2.8 seconds after
the overlap. The engine applies that change once as it queues the
audio. A partial write cannot apply it twice.

A short tempo lock can land so late in a fade that there is no
audible beat left to trade. Check the level on both sides of the
outgoing cue against the opening beat before accepting the lock.
For a free fade in the pause between two notes, a better cue can be
the note just before the pause. Check for a final word first, keep
the outgoing endpoint and measure the level again at the new cue.

When the previous song has already faded, compare the planned
entrance with short ramps that rise in decibels. Include the next
accent in the comparison. If a quick opening clears the first word,
keep the attack and try a smaller gain adjustment instead. A quiet
count-in before a loud chord needs the opposite move. Raise it only
until the first block that could contain the chord. Leave timed
lyrics and tempo changes out of that estimate.

If the next song is very quiet and the mix is too short to let the
last chord ring out, start lowering the outgoing fader earlier. Limit
either move over a vocal. A different case is a quiet instrumental
pickup followed by a full band. Keep the last chord clear through the
pickup. Wait to hand over the bass until both decks have something
to play, and avoid dipping the midrange on a solo instrument.

If either recording might drop out, the mixer can feed both decks to
one high-passed reverb. It measures each deck separately so phase
cancellation cannot open the return. When both phrases have level
measurements, the quieter one usually sets the reference. The mixer can carry
more of a sustained chord through a rest. As the handoff approaches,
the ceiling on that extra power falls by 6 dB per second toward the
incoming level. That lets the tail settle before a quiet entrance.
If the band comes in much louder than the preceding phrase, hold
more of the chord as the beat approaches. Limit that support to the
level the mixer actually heard. A filter sweep that starts between
notes can feed the previous chord to the reverb while the incoming
cue, filters and bass swap keep their timing. Check for a second rest
after an isolated pickup before releasing the return. When a wash
would start just as a chord stops, set the end first. Then start
feeding the reverb up to a second earlier so the room has a chord
to sustain through the pause. If the wash has time to decay completely,
bring the return down to a quieter opening's level by the end of the
accent. Waiting until the handoff can bury the first words in reverb.

Without both measurements, the return opens below 70% of the recent
RMS. In either case it closes quickly on a new attack.

A short reverb accent can die away before the first word if an intro
starts far below the level of its first bar. Check the first three
seconds for the rise and allow the decay to cover the pickup.
On longer blends, look for four consecutive quiet seconds on both
decks. Preserve more of the low mids and let the reflections last
longer through that break. A single offbeat keeps the usual decay.

A rest can span the last mixed frame. If the music comes back soon,
close the send on time and let the existing reflections decay for up
to 2.4 seconds. The returning band ducks the room. No more audio is
read from the old song. A seek, a new queue entry or an output format
change clears the room. A stop with no answer keeps the original fade.

A peak can fall between PCM samples. After the mixer rounds its
loudest crests, the engine estimates three intermediate samples
per frame with a windowed sinc filter. It borrows up to 32 frames
from queued mix buffers before the first write. Both channels follow
one gain envelope, even when the peak is in one channel. Partial
writes reuse the processed samples. Only the release continues on
the solo deck. This covers analyzed mono and stereo mixes before
any effects or volume changes in the output chain.

To check a handoff, render the same pair in both styles at the same
volume settings. Measure stereo power in one-second windows centered
every 250 ms throughout the overlap. Compare the quietest window with
the quieter of the two seconds immediately before and the two seconds
immediately after the overlap. Also compare adjacent one-second windows
through two seconds after the mix. A tail can hide a dip but leave an
abrupt change where it ends. Check the original tracks by ear as well.
A rest in the recording can be intentional.

For a second check, align both renders on the same outgoing samples and
compare adjacent 400 ms windows using the [EBU momentary loudness meter](https://tech.ebu.ch/files/live/sites/tech/files/shared/tech/tech3341.pdf).
Include the entire release and the next few seconds. Check whether a
smaller change at the handoff came at the expense of the next accent.
The one-second power comparison and its 10 dB listening flag are local
diagnostics. Neither measures listener preference.

Check the peak separately with an independent oversampler, following
the reconstruction principle in [ITU-R BS.1770-5, Annex 2](https://www.itu.int/dms_pubrec/itu-r/rec/bs/R-REC-BS.1770-5-202311-I%21%21PDF-E.pdf#page=20).
Keep the neighboring audio in the input to the filter. Score the
frames that actually went through the mixer and check the surrounding
audio separately. A nominal time in milliseconds can include dry
samples at either edge.

Even when the beats line up, the two bass notes can cancel. The mixer measures how closely the low
frequencies move together. Identical notes share gain and independent notes share power. If the notes
move in opposite directions, the mixer spends less time near equal gain, keeping the swap on its beat.
The regression test uses inverted 50 Hz notes and checks every 100 ms window at 10 ms intervals.

## 5. The planner

A pure function, as now: candidates of every technique the pair allows, each scored, the best kept.

| family | technique | needs | style |
|---|---|---|---|
| blend | beat-matched (drop, intro end, phrase landings; double drop; loops; riser) | both grids, gap within the split limit | both (DJ longer) |
| blend | loop tempo ramp | steady grids, clean loops on both, keys not clashing | DJ |
| blend | beatless blend (intro under outro at any tempo) | a beatless end carrying the overlap | both |
| blend | three-band natural fade (bass handed over, mid dip, highs crossed) | nothing | Smooth's fallback |
| handover | B's pickup under A's last phrase, then B's first hit or exposed word at its own tempo | a gap in the vocals, no competing beat | DJ |
| handover | filter melt | A's beat | Smooth |
| handover | echo out; filter out | A's beat, an unsung last beat (echo) | DJ |
| handover | reverb wash | energy at A's exit, an energy drop | DJ |
| segue | loudness segue (one-sided, ≤ 6 s), end to end after a cold ending | loudness ends | both |

Score: landing and exit placement, skipped music, voices together, beats together that are not locked, energy cliff
at B's entry, dead air, key roughness over the overlap, length worth (DJ values long locked blends), and a variety
penalty from the previous transition's technique (passed in the settings).

**Tempos far apart.** [Measurements of 1,557 DJ mixes](https://arxiv.org/abs/2008.10267) and
[aligned track pairs in Raveform](https://mir-aidj.github.io/raveform/) give a useful reference for how far
a DJ moves each song. In a long blend, protect the tempo the listener already hears. The next song takes
the first 8 % of the change and can move by up to 12 % to meet the current song. The current one can
slow down by 8 % or speed up by 4 % over many bars. To follow individual beats in a live recording,
the DJ preset allows corrections up to 14 % from the recorded tempo. A custom limit also applies to
these corrections. With pitch preservation off, the limit is at most 2 %.

When the songs keep their own tempos, a guitar pickup can play over the old beat. A pulsing synth can
clash with it even when the drum estimate is quiet. Check the level changes across the pickup and time a
short snare fill by its first stroke. On a cold stop the new singer can answer immediately. On a sustained
chord the next hit can arrive a beat before the chord ends. Move both the cue and its playback delay back
by the same amount to open the fader before the attack.

If a band slows to a stop, use the last four clear attacks to predict the next downbeat. A bar of
the new song at its own speed can lead into a kick on that beat. Check the cue against the timed
words and the 15-second skip limit. Without enough clear beats, leave the original handoff in place.

Judge the result with both faders moving. A new line under the old singer can be inaudible even when its
cue is intact. The drum and vocal levels tell the planner when the voice can come forward. Two bars of
the old backing can carry the change of bass, but keeping two whole bands up masks the new song.

A locked build can repeat one instrumental hit in eighths *before* the drop. The planner reads
the hit through the final tempo curve and turns the repeats down by the downbeat. It uses the same
decoder and leaves the queue alone.

## 6. How it is checked

- Unit tests per technique and gate (`plan.rs`), mixer tests per effect (`mixer.rs`, `no_alloc`).
- The synthetic harness (`eval.rs`) gains DJustify's failure counts: mid-phrase exits, effect tails over B's voice,
  dead air, energy cliffs, unlocked beats overlapping.
- The lab: analyses real songs (classical and Beat This!), plans every pair in both styles, tallies techniques and
  failure counts, and renders transitions through the simulated player for listening.
- The lab's audit renders shuffled runs through the engine and checks the audio itself: holes, dropouts, bumps over
  both songs, clicks, overs and the limiter's extra work, squeezed plans, plain fade-ins, and beats against final0.
  It found, besides beat drift: rides over a dying fade-out (an effect needs its bars alive on average), handovers
  onto a fading-in head (the head now starts under the outgoing song), a near-silent opening entered at its start
  (opening bars under the audible level are skipped like silence), an echo-out whose next song rose over a bar after
  a one-beat fall (it now rises as the outgoing falls), and brakes and reverb washes running past a song's end (the
  engine squeezed them). Check with volume leveling both on and off. Leveling can turn down a loud master
  and the output limiter can also change the peaks after the mix.
