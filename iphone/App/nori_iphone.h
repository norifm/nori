// The iPhone app's bridging header: the library's C interface (iphone/App/nori_ios.h) and the typed
// phone bridge (crates/ios/src/phone). Keep in step with them by hand.

#ifndef NORI_IPHONE_H
#define NORI_IPHONE_H

#include "nori_ios.h"
#include "NoriAudio.h"

/// Consumes and answers `ask` (crates/ios/src/phone/mod.rs's `Ask`) over the app's data in `data_dir`, as an
/// owned result: {value}, {error, detail} with a NORI_LOGIN_ code, or {refused, detail}. Blocks.
NoriValue *nori_ios_phone(const char *data_dir, NoriValue *ask);
/// The same for an ask without fields, by name alone.
NoriValue *nori_ios_phone_named(const char *data_dir, const char *name);

/// Looks for `kind` on the local network while `on` is 1, for the plugins.
typedef void (*NoriBrowseServicesFn)(const char *kind, int32_t on);
void nori_ios_on_services(NoriBrowseServicesFn browse);

/// What the player's page is drawn with (crates/ios/src/phone/player.rs). Read the shared stage once
/// for timings, curves and gradient stops. The result is owned.
NoriValue *nori_ios_stage(void);
/// A page's table of colors: `nori_ios_dress_len` ARGB numbers in the order of crates/look/src/dress.rs, for a
/// page without a cover. A cover's comes with its page colors (`table` of `nori_ios_cover_look`).
uint32_t nori_ios_dress_len(void);
void nori_ios_dress(const NoriPalette *palette, uint32_t *out);
/// The 4x5 color matrix that tints a sleeve's blurred foot on a white, cream or black page; 0 for none.
int32_t nori_ios_band_matrix(const uint32_t *table, float *out);
/// The songs a skip either way goes to, owned: {before, after, restarts}.
NoriValue *nori_ios_beside(void);

/// The lyrics shown a step sooner (1) or later (-1), or back as the check timed them (0).
void nori_ios_lyrics_nudge(int32_t dir);

/// A size as every client writes it, "489 KB", "9.2 MB", with `point` between its digits. To free.
char *nori_ios_size(int64_t bytes, const char *point);

/// What the limiter (0) or the compressor (1) takes off now, in dB.
float nori_ios_meter(int32_t compressor);

/// A seek bar's pace: where the bar and its times are, gliding over a jump, and when to look again.
typedef struct SeekPace SeekPace;
typedef struct NoriPaceStep {
    float bar, fade;
    int64_t at_s, left_s, was_at_s, was_left_s;
    int32_t wait_ms;  // 0 the next frame, else ms; -1 not until something changes
} NoriPaceStep;
SeekPace *nori_ios_pace(int32_t reduced, float density);
/// `how`: 0 a step, 1 straight to the song's place, 2 held at `bar`.
void nori_ios_pace_step(SeekPace *pace, int32_t how, int64_t position_ms, int64_t duration_ms, float dt_s, float width_px, float rate, float bar, NoriPaceStep *out);
void nori_ios_pace_free(SeekPace *pace);

/// The AutoMix transition, owned: {page, mix} from the core's MixScreen, NULL when gone.
/// Reads cached measurements off the main thread.
NoriValue *nori_ios_mix_screen(void);
/// While a transition is heard: 1, the list index of the song it leaves and that song's place.
int32_t nori_ios_mix_clock(int32_t *from, int64_t *ms);
/// Seeks to `position` (0..1) of the picture between two queue entries. The list index it went to, -1 once they
/// no longer mix here.
int32_t nori_ios_mix_seek(uint64_t from_seq, uint64_t to_seq, float position);

#define NORI_REPORT_PLUGINS 33  // flag 1: what they put on Home changed too
#define NORI_REPORT_PLUGIN_NOTICE 34
#define NORI_REPORT_SIGN_IN 35
#define NORI_REPORT_CAST 36
#define NORI_REPORT_SETTINGS 37
#define NORI_REPORT_RULES 38
#define NORI_REPORT_PICTURED 39
#define NORI_REPORT_WORKING 40
#define NORI_REPORT_SYNCING 41
#define NORI_REPORT_SIGN_IN_CODE 42
#define NORI_REPORT_JAM_CALLED 43

#endif
