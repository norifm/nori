// The C ABI of libnori_ios.a (crates/ios/src/lib.rs, crates/ios/src/session.rs). Imported into Swift
// through iphone/App/nori_iphone.h. Keep the two in step by hand.

#ifndef NORI_IOS_H
#define NORI_IOS_H

#include <stddef.h>
#include <stdbool.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/// Gives the library the app bundle's version before opening a session.
void nori_ios_set_version(const char *version);

/// Frees a string this library handed out.
void nori_ios_free(char *s);

/// A borrowed view of a Rust answer. Free an owned result once with nori_ios_value_free.
/// Never free a page callback's answer or any child. Every view expires with its answer.
typedef struct NoriValue NoriValue;
typedef struct NoriLogin NoriLogin;
typedef struct { const uint8_t *bytes; size_t len; } NoriText;
typedef struct { const NoriValue *node; size_t count; } NoriChildren;
#define NORI_VALUE_NULL 0
#define NORI_VALUE_BOOL 1
#define NORI_VALUE_SIGNED 2
#define NORI_VALUE_UNSIGNED 3
#define NORI_VALUE_REAL 4
#define NORI_VALUE_STRING 5
#define NORI_VALUE_ARRAY 6
#define NORI_VALUE_OBJECT 7
typedef struct {
    int32_t kind;
    union {
        bool boolean;
        int64_t integer;
        uint64_t natural;
        double real;
        NoriText text;
        NoriChildren children;
    } data;
} NoriField;
/// Start an input with NULL parent. Transfer the owned root to one consuming call
/// or free it on failure. Each non-const NoriValue argument consumes one root,
/// except the parent here. A child is borrowed until its parent changes. Text is
/// copied during insertion. For collections only the count is used.
NoriValue *nori_ios_input(NoriValue *parent, NoriText key, NoriField field);
NoriField nori_ios_value(const NoriValue *value);
/// Synchronous, in order, one level only. An array's key is empty. False stops the visit.
typedef bool (*NoriVisit)(void *context, NoriText key, NoriField field);
bool nori_ios_children(const NoriValue *node, void *context, NoriVisit visit);
void nori_ios_value_free(NoriValue *value);

/// One session report. `id`, `text` and `fields` are valid only for the duration of the callback.
/// `kind`: 1 state, 2 song, 3 looped, 4 position, 5 error, 6 output, 7 buffering, 8 stopped,
/// 9 note, 10 reachable, 11 lyrics, 12 search, 13 title, 14 mixing, 15 bridge, 16 placed, 17 awake,
/// 18 remote (the devices, the one playing or the jam changed), 19 volume (another device set it: `ms`
/// thousandths), 20 jam joined, 21 jam left (`nori_ios_jam_join`, `nori_ios_jam_leave`; `index` 1: the jam
/// ended, `text` its host's name if known), 22 output curve, 23 favorites (the hearts changed:
/// `nori_ios_starred` reads them again).
/// `state`: 0 idle, 1 playing, 2 paused, 3 ended.
typedef struct NoriReport {
    int32_t kind;
    int32_t state;
    int32_t index;
    int64_t ms;
    uint64_t jumps;
    int32_t flag;
    const char *id;
    const char *text;
    const NoriValue *fields;
} NoriReport;

/// `NoriReport.kind`, as crates/ios/src/session.rs's `REPORT_` constants say what each carries.
#define NORI_REPORT_STATE 1
#define NORI_REPORT_SONG 2
#define NORI_REPORT_LOOPED 3
#define NORI_REPORT_POSITION 4
#define NORI_REPORT_ERROR 5
#define NORI_REPORT_OUTPUT 6
#define NORI_REPORT_BUFFERING 7
#define NORI_REPORT_STOPPED 8
#define NORI_REPORT_NOTE 9
#define NORI_REPORT_REACHABLE 10
#define NORI_REPORT_LYRICS 11
#define NORI_REPORT_TITLE 13
#define NORI_REPORT_MIXING 14
#define NORI_REPORT_BRIDGE 15
#define NORI_REPORT_PLACED 16
#define NORI_REPORT_AWAKE 17
#define NORI_REPORT_REMOTE 18
#define NORI_REPORT_VOLUME 19
#define NORI_REPORT_JAM_JOINED 20
#define NORI_REPORT_JAM_LEFT 21
#define NORI_REPORT_CURVE 22
#define NORI_REPORT_STARRED 23
#define NORI_REPORT_WAITING 24
/// Downloaded songs offered an analysis: count of them, about ms minutes; flag bit 1 when an update changed
/// the analysis (else AutoMix was turned on), bit 2 when it uses a lot of battery. nori_ios_analyse_downloads
/// is the yes.
#define NORI_REPORT_ANALYSIS_OFFER 26
/// The support service answered: flag NORI_SUPPORT_*, text the page to open or why not, index 1 when a
/// monthly payment runs in another currency.
#define NORI_REPORT_SUPPORT 27
/// Sync told the app something: flag NORI_SYNC_CHANGED (read nori_ios_sync_state again),
/// NORI_SYNC_PROFILES (the saved profiles changed; count 1 when the one in use did: nori_ios_reopen) or
/// NORI_SYNC_EVENT (fields is {kind, name, refused}, kind the SyncEvent by name, to word).
#define NORI_REPORT_SYNC 31
#define NORI_SYNC_CHANGED 0
#define NORI_SYNC_PROFILES 1
#define NORI_SYNC_EVENT 2
#define NORI_SUPPORT_FAILED 0
#define NORI_SUPPORT_GIVEN 1
#define NORI_SUPPORT_REFRESHED 2
#define NORI_SUPPORT_PAGE 3
/// The monthly payment stopped (index: the months it paid for) or was kept going (index 0).
#define NORI_SUPPORT_MONTHLY 4
/// The mix planned out of the song changed: read what plays again.
#define NORI_REPORT_MIX_OUT 28
/// Imported playlists synced by themselves: the playlists, and one shown, are read again.
#define NORI_REPORT_IMPORTED 29
/// A download asks first: count songs of about ms bytes, text the bytes free (empty: not known), flag's bit 0
/// set when they fit. Bit 1: it goes over mobile data, which alone asks with a count of 0.
/// Pass the request number in id to nori_ios_download_answer.
#define NORI_REPORT_DOWNLOAD_ASK 30

typedef void (*NoriReportFn)(const NoriReport *report);

/// Where reports go, delivered on a thread the library owns. NULL clears it. The callback may call
/// the controls below.
void nori_ios_on_report(NoriReportFn cb);

/// Opens saved server `server_id` (empty: the active one) and the playback session. NULL on success;
/// otherwise an owned result, `{kind, said}`: why, as far as the core names it (`storage`,
/// `repairing`, `noProvider`, else `other`), and what went wrong in English. A failure leaves no session open.
NoriValue *nori_ios_open(const char *data_dir, const char *server_id);
/// Keeps the core's log in `dir`/nori.log, local times at `utc_offset_min`.
void nori_ios_keep_log(const char *dir, int32_t utc_offset_min);

/// Plays queue index `index` from `ms`, on the device playing. The jump number, or 0 when nothing is
/// open or another device plays.
uint64_t nori_ios_play_at(int32_t index, int64_t ms);

/// These act on the device playing: this one, or the one it mirrors.
void nori_ios_toggle(void);
void nori_ios_next(void);
void nori_ios_previous(void);
void nori_ios_seek(int64_t ms);
/// A media key (the lock screen, Control Center, a headset): 0 play, 1 pause, 2 play or pause, 3 next,
/// 4 previous.
void nori_ios_media_key(int32_t key);

/// The next repeat mode after the one shown: off, all, one.
void nori_ios_cycle_repeat(void);

/// Sets AutoMix or autofill of the queue shown, on the device playing it.
void nori_ios_queue_setting(const char *name, const char *value);

/// `on` is 0 or 1.
void nori_ios_shuffle(int32_t on);

void nori_ios_remove(int32_t index);
void nori_ios_clear_upcoming(void);
/// Puts back what the last clear took out.
void nori_ios_put_back_cleared(void);
/* Takes back the queue played before this one, by the id the queue's head gave it. */
void nori_ios_restore_queue(int64_t id);
/* Lets go of that queue; `back` other than 0 undoes that. */
void nori_ios_dismiss_queue(int64_t id, int32_t back);

/// Puts back a removed song, `id` its `key` (a song's source and id as one text). NUL-terminated.
void nori_ios_put_back(const char *id);
/// How long the undo of a removed song is offered, ms.
int64_t nori_ios_undo_ms(void);

void nori_ios_move(int32_t from, int32_t to);

/// Saves the queue now (the app left the foreground). Does not push it.
void nori_ios_background(void);
/// The app entered the foreground: restores discovery and the remote player clock.
void nori_ios_foreground(void);
/// Update network cost and retry dropped connections when online.
void nori_ios_network_changed(bool online, bool metered);

/// Drops decoded covers.
void nori_ios_memory_warning(void);

/// Closes the open session and opens the active saved server in its place: as nori_ios_open answers. Reopens take turns.
NoriValue *nori_ios_reopen(const char *data_dir);

/// Starts pairing and profile sync over the database under data_dir: nothing runs unless this iPhone is paired
/// with sync on. NULL on success; otherwise an error to free with nori_ios_free.
char *nori_ios_sync_open(const char *data_dir);
/// Where sync stands, as an owned result: {state, refused, retryMs, devices: [{name, online, lastMs}], nearby:
/// [{name, link}], pairing, paired, on, server, opens, gives, keepsCopy, offers: [{a, b}], synced: [id]};
/// opens is the side a pairing screen opens on ("Show" or "Take"), gives whether the iPhone has profiles.
NoriValue *nori_ios_sync_state(void);
/// The pairing screen opened (1) or closed: while open, nearby lists the devices waiting to be paired that
/// have a server account of this iPhone's.
void nori_ios_sync_look(int32_t on);
/// Takes the code of a device listed nearby; its words are checked as for a link.
void nori_ios_sync_take_nearby(const char *link);
/// Join a Jam opened (1) or closed: while open, nearbyJams in the state lists the jams shown nearby.
void nori_ios_sync_jam_look(int32_t on);
/// The nearby way of pairing and nearby jams over the app's Bonjour, service 0 a device waiting to be
/// paired, 1 a jam: announce(service, name, port, borrowed txt) while the code or the jam shows, name NULL
/// withdraws it; browse(service, on) while a pairing screen or Join a Jam looks. Found consumes hosts (IPv4 addresses) and TXT (string fields).
typedef void (*NoriNearbyAnnounceFn)(int32_t service, const char *name, uint16_t port, const NoriValue *txt);
typedef void (*NoriNearbyBrowseFn)(int32_t service, int32_t on);
void nori_ios_sync_on_nearby(NoriNearbyAnnounceFn announce, NoriNearbyBrowseFn browse);
void nori_ios_sync_nearby_found(int32_t service, const char *name, NoriValue *hosts, uint16_t port, NoriValue *txt);
void nori_ios_sync_nearby_lost(int32_t service, const char *name);
/// Whether to ask, once after the update that made devices pair, to pair this iPhone; 0 when not. Not on the main thread.
int32_t nori_ios_moved_notice(void);
/// The user answered that.
void nori_ios_moved_seen(void);
/// Shows a code to pair this iPhone into a group; NORI_REPORT_SYNC follows with it.
void nori_ios_sync_code(void);
/// Takes another device's pasted code: NULL when it reads, otherwise why not, to free.
char *nori_ios_sync_take(const char *link);
/// Yes to joining the group whose device took this iPhone's code.
void nori_ios_sync_join(void);
void nori_ios_sync_merge_groups(const char *words);
void nori_ios_sync_use_other(const char *id);
/// Confirms the pairing asked; keep non-zero keeps a copy on the server at a group's first pairing.
void nori_ios_sync_confirm(int32_t keep);
void nori_ios_sync_cancel(void);
/// Reset pairing: this iPhone leaves its group for one of its own.
int32_t nori_ios_sync_remove_device(const char *id);
/// Calls device id of the group, this iPhone too, name on every device; blank, by its own name again. 0 when not in the group.
int32_t nori_ios_sync_rename_device(const char *id, const char *name);
void nori_ios_sync_reset(void);
/// Turns the group's kept copy on (1) or off.
void nori_ios_sync_keep_copy(int32_t on);
/// Use a sync server on (1) or off: off, nothing connects.
void nori_ios_sync_on(int32_t on);
/// The sync server's address, as typed; blank for nori's. 0 when it is no address, and then nothing changed.
int32_t nori_ios_sync_server(const char *address);
/// That server's auth key, as typed; blank forgets it. 0 when it is no whole key, and then nothing changed.
int32_t nori_ios_sync_auth_key(const char *key);
/// Makes saved profiles a and b one on every device; the one in use stays.
void nori_ios_sync_merge(const char *a, const char *b);
/// Saved profiles a and b are not one.
void nori_ios_sync_keep_apart(const char *a, const char *b);
/// The name of the device that unpaired this iPhone, to free; NULL once the notice is closed or it paired again.
char *nori_ios_sync_unpaired_by(void);
/// The user closed the notice that another device unpaired this iPhone.
void nori_ios_sync_unpaired_seen(void);
/// Sync this profile on (1) or off for saved server id; off with elsewhere 1, the other devices remove it too.
void nori_ios_profile_sync(const char *data_dir, const char *id, int32_t on, int32_t elsewhere);

/// The profiles page's rows, top to bottom, as an owned result: [{id, label, name, url, active, kind, waits, icon,
/// letter, picture, own, drops, group, syncOff}]; an empty label: call it by its kind. `icon` one of
/// nori_ios_profile_icons' ids or "picture", `letter` the letter its circle shows (empty for none),
/// `picture` a cover id its circle shows instead (null for none), `own` whether it keeps a picked
/// picture, `drops` what dropping it on another row does by that row's id ("into" its group, "group" the
/// two), `group` the group a member is under (empty for none), each group's members right after it.
/// `syncOff` that Sync this profile is off.
NoriValue *nori_ios_servers(const char *data_dir);
/// The icons a profile's circle can show, in the picker's order, as an owned result: ["letter", ...].
NoriValue *nori_ios_profile_icons(void);
/// Server `id`'s circle shows `icon`, one of nori_ios_profile_icons' ids.
void nori_ios_set_server_icon(const char *data_dir, const char *id, const char *icon);
/// Server `id`'s circle shows the picture in the file at `path`, made square and kept: 0 when kept, else
/// why not: 1 too large, 2 no picture nori reads, 3 not saved.
int32_t nori_ios_profile_picture(const char *data_dir, const char *id, const char *path);
/// Makes a group called `name`, no members yet: its id to free, NULL when it could not be kept.
char *nori_ios_new_group(const char *data_dir, const char *name);
/// Saved profiles `onto` and `id`, in no group, as a new group called `name` in `onto`'s place, as a row's
/// `drops` offer it. 1 when the profile open must open again (nori_ios_reopen).
int32_t nori_ios_group_profiles(const char *data_dir, const char *onto, const char *id, const char *name);
/// Where saved profile `id` can move, as an owned result: [{group, before, label, empties, emptied}]: a group's
/// id, or empty for no group; `before` the row it goes in front of, empty for the end; `empties` the
/// labels of the groups that move leaves without members, null for none; `emptied` their ids, given back
/// to nori_ios_place_profile.
NoriValue *nori_ios_profile_places(const char *data_dir, const char *id);
/// Placement at a zero-based index within the member's role, as an owned result, or NULL for no move.
NoriValue *nori_ios_group_member_place(const char *data_dir, const char *group, const char *member, uint32_t index);
/// Where saved profile `id`, held on the page with the folders `folded` shut (ids one per line), is let go
/// with `above` of the other rows over it (its own members not counted), `under` 1 once under the whole
/// list, as an owned result: {group, before, label, empties, emptied, at}, `at` how many of the other rows are
/// over it there; NULL where it stays.
NoriValue *nori_ios_profile_slot(const char *data_dir, const char *id, const char *folded, uint32_t above, int32_t under);
/// Moves saved profile `id` into group `group` (empty for none) in front of `before` (empty for the end),
/// once the groups it empties are `agreed` (ids one per line, from `emptied`), removing them. 1 when the
/// profile open must open again (nori_ios_reopen), -1 when the move couldn't be saved (nothing moved), 0
/// otherwise.
int32_t nori_ios_place_profile(const char *data_dir, const char *id, const char *group, const char *before, const char *agreed);
/// Saved profile `id` as the login form has it, for its Edit, as an owned result; NULL for one not saved.
NoriValue *nori_ios_profile_form(const char *data_dir, const char *id);
/// Group `id`'s items show the member each comes from (`on`), or not.
void nori_ios_sources_shown(const char *data_dir, const char *id, bool on);
/// Set a member's playback role. 1 reopens the active group, -1 signals a failed save.
int32_t nori_ios_group_playback_only(const char *data_dir, const char *group, const char *member, bool on);
/// The profiles playback-only profile `id`, in no group, can play for, the one in use first, as an owned result:
/// [id].
NoriValue *nori_ios_playback_targets(const char *data_dir, const char *id);
/// Has playback-only profile `id` play for `target`, called `name` here. 1 when the profile open must open
/// again (nori_ios_reopen), 2 when it plays on, 0 when nothing changed, -1 when it couldn't be saved.
int32_t nori_ios_playback_paired(const char *data_dir, const char *id, const char *target, const char *name);
/// The saved profiles that can be added to group `group`, as an owned result: [id].
NoriValue *nori_ios_group_candidates(const char *data_dir, const char *group);
/// Renames saved server `id`; blank, it is called after its provider again.
void nori_ios_rename_server(const char *data_dir, const char *id, const char *name);
/// Server `id`'s scrobbling accounts as an owned result: [{id, kind, user, host, on}], `kind` "listenbrainz",
/// "librefm" or "lastfm", `host` empty for the kind's own service.
NoriValue *nori_ios_scrobblers(const char *data_dir, const char *id);
/// Whether server `id` is told what plays itself, first in its scrobbling list: 1 on, 0 off, -1 where
/// its rules have it take none.
int32_t nori_ios_scrobble_itself(const char *data_dir, const char *id);
/// Server `id` told what plays itself (non-zero), or not.
void nori_ios_switch_scrobble_itself(const char *data_dir, const char *id, int32_t on);
/// Server `id`'s scrobbling account `account` on (non-zero) or off.
void nori_ios_switch_scrobbler(const char *data_dir, const char *id, const char *account, int32_t on);
/// Server `id` without its scrobbling account `account`.
void nori_ios_remove_scrobbler(const char *data_dir, const char *id, const char *account);
/// The kinds of scrobbling account a profile can add, in order, as an owned result:
/// [{kind, signIn: "form"|"browser", help, fields: [{id, required, advanced}]}].
NoriValue *nori_ios_scrobbler_kinds(void);
/// A token to allow on the service's page for the account `form` describes (as nori_ios_add_scrobbler
/// takes it), as an owned result: {token, page}. Blocks on the network. NULL when there is none, a
/// NORI_LOGIN_ code in `code` and `detail` as nori_ios_login's.
NoriValue *nori_ios_scrobbler_approval(NoriValue *form, int32_t *code, char **detail);
/// Signs in to the scrobbling account `form` describes, {kind, fields: {id: typed}, approved} by
/// the ids nori_ios_scrobbler_kinds gives, `approved` the token allowed on the service's page where it
/// signs in there, and keeps it in server `id`. Blocks on the network. A NORI_LOGIN_ code; `detail` as
/// nori_ios_login's.
int32_t nori_ios_add_scrobbler(const char *data_dir, const char *id, NoriValue *form, char **detail);
/// Makes server `id` the active one: 1, or 0 for an unknown id. Takes effect at nori_ios_reopen.
int32_t nori_ios_pick_server(const char *data_dir, const char *id);
/// Forgets server `id`: 1 when the server in use opens again (nori_ios_reopen): another is in use now, or
/// the group in use lost it as a member; -1 when it couldn't be saved (nothing changed).
int32_t nori_ios_remove_server(const char *data_dir, const char *id);

/// How long the search waits after a keystroke before asking the server, ms.
int32_t nori_ios_search_delay_ms(void);

/// The system volume moved (0 to 1): the other devices see it.
void nori_ios_volume(float fraction);

/// Sets the volume (0 to 1) of the device playing: another device's while the music plays there.
void nori_ios_set_volume(float fraction);

/// Remote control's mDNS. `announce`: this device's door (`name`, `port`, borrowed TXT record
/// of strings), or withdrawn (`name` NULL). `browse`: look for other doors while `on` is 1.
typedef void (*NoriAnnounceFn)(const char *name, uint16_t port, const NoriValue *txt);
typedef void (*NoriBrowseFn)(int32_t on);
void nori_ios_on_bonjour(NoriAnnounceFn announce, NoriBrowseFn browse);
/// A door found at `port`. Consumes hosts (IPv4 addresses) and TXT (string fields).
void nori_ios_lan_found(const char *service, NoriValue *hosts, uint16_t port, NoriValue *txt);
void nori_ios_lan_lost(const char *service);
/// The devices list is in sight (1) or not (0).
void nori_ios_remote_watch(int32_t on);
/// What the library waits for before it can be read: 0 nothing, 1 the device with its files, 2 the jam's
/// host to let this guest in, 3 a profile to be added (a visitor's, who plays what a shared link carries).
int32_t nori_ios_library_waits(void);
/// Ordered output rows, their data and keys, as an owned result. Consumes `previous`, the array of keys it
/// answered last: pass them back while the sheet stays open.
NoriValue *nori_ios_remote_devices(NoriValue *previous, int32_t expanded);
/// Moves the music to device `id`, or here (empty).
void nori_ios_remote_pick(const char *id);
/// Leaves the device controlled here playing; this iPhone has its own queue again.
void nori_ios_remote_disconnect(const char *id);
/// Controls device `id`, which goes on with what it plays.
void nori_ios_remote_connect(const char *id);
/// Pick a speaker another device reaches, by its stable plugin and target IDs.
void nori_ios_remote_cast_on(const char *plugin, const char *id);
/// Playback failure kinds (`NORI_REPORT_ERROR` index).
#define NORI_PLAYBACK_OUTPUT 1
#define NORI_PLAYBACK_NETWORK 2
#define NORI_PLAYBACK_SOURCE 3
#define NORI_PLAYBACK_AUDIO 4
#define NORI_PLAYBACK_MISSING 5
#define NORI_PLAYBACK_OTHER 6
#define NORI_PLAYBACK_SIGN_IN 7
#define NORI_PLAYBACK_BLOCKED 8

/// Per-song download failure kinds.
#define NORI_DOWNLOAD_AUTHENTICATION 1
#define NORI_DOWNLOAD_FORBIDDEN 2
#define NORI_DOWNLOAD_NOT_FOUND 3
#define NORI_DOWNLOAD_NETWORK 4
#define NORI_DOWNLOAD_TIMEOUT 5
#define NORI_DOWNLOAD_STORAGE 6
#define NORI_DOWNLOAD_HTTP 7
#define NORI_DOWNLOAD_OTHER 8

/// Note report codes (`flag`; `index` is the count where there is one).
#define NORI_NOTE_QUEUED_NEXT 1
#define NORI_NOTE_QUEUED_LAST 2
#define NORI_NOTE_NOTHING_TO_PLAY 3
/// A jam guest's pick went to the host: the detail is the song's title.
#define NORI_NOTE_ASKED 17
#define NORI_NOTE_SONGS_FAILED 4
#define NORI_NOTE_NOTHING_TO_PUT_BACK 5
#define NORI_NOTE_DOWNLOADING 6
#define NORI_NOTE_DOWNLOAD_FAILED 7
#define NORI_NOTE_STAR_FAILED 10
#define NORI_NOTE_INDEXING 11
#define NORI_NOTE_INDEXED 12
#define NORI_NOTE_INDEX_STOPPED 13
#define NORI_NOTE_DONE 14
#define NORI_NOTE_CURVE_FAILED 16

/// Pages for `nori_ios_read`. `arg`: an item's `ref` for album/artist/playlist (its id, with where it is
/// kept when that is not the profile's own source), the id for a mix, the name for a genre, the
/// query for search, NORI_ALBUMS_FAVORITES for the favorite albums; empty otherwise. A list answers `more`
/// while pages may follow (`nori_ios_read_more`).
#define NORI_PAGE_HOME 1
#define NORI_PAGE_ALBUMS 2
#define NORI_PAGE_ARTISTS 3
#define NORI_PAGE_PLAYLISTS 4
#define NORI_PAGE_SONGS 5
#define NORI_PAGE_GENRES 6
#define NORI_PAGE_DOWNLOADS 7
#define NORI_PAGE_ALBUM 8
#define NORI_PAGE_ARTIST 9
#define NORI_PAGE_PLAYLIST 10
#define NORI_PAGE_GENRE 11
#define NORI_PAGE_QUEUE 12
#define NORI_PAGE_SEARCH 13
#define NORI_PAGE_STARRED 14
#define NORI_PAGE_MIX 15
#define NORI_PAGE_SMARTS 16
#define NORI_PAGE_SMART 17
#define NORI_PAGE_DOWNLOADED_ALBUM 18
/// A Home row in full: `arg` its shelf's key.
#define NORI_PAGE_HOME_ROW 19
/// This iPhone's listening history, newest first, a page at a time.
#define NORI_PAGE_HISTORY 20
/// The listening stats: `arg` empty for the ones the page opens on, else `period\nsource\nsync` by the
/// core's names (the answer's `periods` and `sources`), `sync` 1 to ask the server account's new plays first.
#define NORI_PAGE_STATS 21
#define NORI_PAGE_DOWNLOADED_ARTIST 22
#define NORI_PAGE_DOWNLOADED_PLAYLIST 23
/// Library > All: a section per shelf, its head and then a `more` row, the section's page kind as `page`.
/// `arg`: the shuffle's seed as a decimal number, one per opening of the page.
#define NORI_PAGE_LIBRARY 24
#define NORI_PAGE_FOLDERS 25
#define NORI_PAGE_FOLDER 26
#define NORI_PAGE_RADIO 27
/// A shelf on Home, whole, its songs first: its arg Home's list and the shelf's first row in it ("12 40").
#define NORI_PAGE_SHELF 31
/// The decades with songs, and one (`arg` its first year): the iPhone's.
#define NORI_PAGE_DECADES 28
#define NORI_PAGE_DECADE 29
/// What downloads, waits, failed and finished lately, each section with how many `more` it has: the iPhone's.
#define NORI_PAGE_DOWNLOADING 30
/// NORI_PAGE_ALBUMS' `arg` for the favorite albums only, in the order chosen, all on one page.
#define NORI_ALBUMS_FAVORITES "favorites"

/// A page answer: `page` is borrowed for the call only. Comes on a library thread, the stored copy first.
/// An answer with songs carries `list`, the handle of its songs as kept: the list doors take it, so a
/// tap finds the song of the answer shown, never a later one's. A page past the first adds to its list.
typedef void (*NoriPageFn)(uint64_t token, const NoriValue *page);
void nori_ios_on_page(NoriPageFn cb);
void nori_ios_read(uint64_t token, int32_t kind, const char *arg);
/// Reads Home with one of its filters. Consumes the source, id and label fields.
void nori_ios_filtered_home(uint64_t token, NoriValue *filter);
/// The list read with `token` (`kind`, its `arg` without an offset) nears its end: its next page comes to
/// the page callback, unless one is on its way or the last is in. A page that failed is read again.
void nori_ios_read_more(uint64_t token, int32_t kind, const char *arg);

/// Taps on a page's songs, by the `list` of the answer shown.
void nori_ios_play_list(uint64_t list, int32_t index, int32_t shuffle);
/// `index` -1 for the whole list.
void nori_ios_enqueue_list(uint64_t list, int32_t index, int32_t next);
void nori_ios_download_list(uint64_t list, int32_t index);
/// The download marks (a row's `dl`) as they are now of `count` songs of list `list` from `from`, into `out`; how
/// many it wrote. `page` 1: the list is a page with a head, which marks no row once all of it is here.
int32_t nori_ios_list_marks(uint64_t list, int32_t page, int32_t from, int32_t count, uint8_t *out);
/// Runs a download entry on list `list`: the songs downloaded, or removed for act 2.
int32_t nori_ios_download_act(uint64_t list, int32_t act);
/// What page `kind` (NORI_PAGE_*) shows while its first answer comes, owned result: {after, pass, ease, parts:
/// [{p, a}]}, times in ms; p 0 head, 1 shelf, 2 grid, 3 rows; a 0 square, 1 round, 2 number, 3 words alone.
/// Null for a page with no sketch.
NoriValue *nori_ios_sketch(int32_t kind);
int32_t nori_ios_show_playlist_note(const char *id, const char *comment);
/// A page's list head (page kind as NORI_PAGE_*; `flag` a mix drawn again, or a playlist imported from a link;
/// `id` the page's ref), owned result: [{a, act, n}], a 0 download (act and n as the entries), 1 everything by
/// the artist, 2 add to queue, 3 new mix, 4 edit, 5 the artist's instant mix, 6 sync the imported playlist.
NoriValue *nori_ios_page_actions(uint64_t list, int32_t kind, int32_t flag, const char *id);
/// Forgets what this iPhone played; 1 when it did.
int32_t nori_ios_history_clear(void);
/// Draws mix `id` again. Blocks.
void nori_ios_mix_refresh(const char *id);
/// Plays the library shuffled: whole random albums (1) or random songs. Blocks; owned action result.
NoriValue *nori_ios_shuffle_library(int32_t albums);
/// Plays random songs of those the Songs page's filter keeps; as nori_ios_shuffle_library.
NoriValue *nori_ios_shuffle_listed(void);
/// Saves list `list` as a playlist named after `title` (the mix's name); the name it took, to free, or
/// NULL. Blocks.
NoriValue *nori_ios_save_list(uint64_t list, const char *title);
/// The queue left on the server to offer on Home, owned result: {song, index, count, app}, NULL for none.
/// Blocks.
NoriValue *nori_ios_queue_offer(void);
/// nori_ios_queue_offer as the server last answered, without asking it: at once.
NoriValue *nori_ios_queue_offer_kept(void);
/// 1 while the offer still stands against what plays; one that does not is let go.
int32_t nori_ios_queue_offer_stands(void);
/// The offer taken (1: it plays where it was left) or turned down; not offered again.
void nori_ios_queue_offer_done(int32_t take);

/// Album (8), artist (9) or playlist (10) by id, fetched first.
void nori_ios_play_collection(int32_t kind, const char *id, int32_t shuffle);
/// An artist's instant mix (its ref), fetched first.
void nori_ios_play_artist_mix(const char *id);
void nori_ios_enqueue_collection(int32_t kind, const char *id, int32_t next);
/// A collection card's download entries and playlist editability. Blocks.
NoriValue *nori_ios_collection_menu(int32_t kind, const char *id);
NoriValue *nori_ios_collection_download_act(int32_t kind, const char *id, int32_t act);

/// Song 1, album 2, artist 3, by its item's `ref`.
void nori_ios_star(int32_t kind, const char *id, int32_t on);

/// Shows or reorders Home's rows.
void nori_ios_home_row_set(const char *name, int32_t on);
void nori_ios_home_row_move(int32_t from, int32_t to);


/// Whether a song (1), album (2) or artist (3) shows starred (1), its record saying `listed`.
int32_t nori_ios_starred(int32_t kind, const char *id, int32_t listed);

/// What plays now, owned. NULL when nothing is open. `mix` names the local AutoMix plan
/// {from, to, index, live, start, length} by queue sequences and outgoing index, or null.
NoriValue *nori_ios_now(void);

/// A decoded cover: straight RGBA, `len` bytes, valid until `owner` is given to nori_ios_cover_release.
/// Delivered on a loader thread without a copy, or at once on the caller's thread from memory. A failed
/// request has zero dimensions and a null owner. `stand_in`: the picture the core picks to show while the
/// cover's own comes, which comes after it.
typedef void (*NoriCoverFn)(uint64_t token, uint32_t width, uint32_t height, const uint8_t *rgba, size_t len, void *owner, bool stand_in);
void nori_ios_cover_release(void *owner);
void nori_ios_on_cover(NoriCoverFn cb);
void nori_ios_cover(uint64_t token, const char *id, uint32_t px);
void nori_ios_cover_cancel(uint64_t token);
/// The covers the first run's AutoMix question plays: how many, and cover `index` decoded `px` square to the
/// cover callback with `token` (none for an index past them).
uint32_t nori_ios_setup_covers(void);
void nori_ios_setup_cover(uint64_t token, uint32_t index, uint32_t px);

/// The lyrics view opened on a song (its `key`) and closed; a lyrics report (its `id` the song's key)
/// says what it shows changed, then read it as an owned result.
void nori_ios_lyrics(const char *song);
void nori_ios_lyrics_closed(void);
NoriValue *nori_ios_lyrics_page(const char *song);

/// The lyrics page's clock (crates/ios/src/lyrics.rs): which line is lit, how far it is sung, and when
/// to ask again. A handle on the lyrics held for a song; NULL when none are held.
typedef struct NoriLyricStep {
    int32_t active;   // lit line; -1 before the first or unsynced; the line count once over
    float sung;       // fill in the lit line, fractional UTF-16 units
    float backing_sung; // fill in its backing vocals, likewise
    int32_t glide_ms;
    uint32_t wait;    // next call: display frames while filling (still 0), else ms; 0 never
    int32_t still;
    int32_t redraw;
    uint32_t held;    // the lines before `active` still sung with it, for nori_ios_lyric_held
} NoriLyricStep;
typedef struct LyricClock LyricClock;
LyricClock *nori_ios_lyric_clock(const char *song, int64_t position_ms);
int32_t nori_ios_lyric_sweeps(LyricClock *clock);
void nori_ios_lyric_advance(LyricClock *clock, int64_t position_ms, int32_t sweep, int32_t force, NoriLyricStep *out);
/// How far `line` is sung in the last frame, its backing vocals into `backing`.
float nori_ios_lyric_sung(LyricClock *clock, int32_t line, float *backing);
/// Whether `line` is still sung beside the lit line `active`.
int32_t nori_ios_lyric_held(uint32_t held, int32_t line, int32_t active);
/// The moment the last frame drew, on the lyrics' own clock.
int64_t nori_ios_lyric_ms(LyricClock *clock);
/// Starts the clock on the line standing for line `at` of the lyrics shown before; that line, -1 for none.
int32_t nori_ios_lyric_land(LyricClock *clock, const int64_t *starts, uint32_t count, int32_t at, const int64_t *next, uint32_t next_count, int32_t timed);
/// A tap on `line`: lit at once; the position to seek to, -1 for none.
int64_t nori_ios_lyric_tap(LyricClock *clock, int32_t line);
void nori_ios_lyric_free(LyricClock *clock);
float nori_ios_lyric_strength(int32_t synced, int32_t line, int32_t active);
float nori_ios_lyric_unsung(void);

/// The season theme (crates/ios/src/theme.rs). Colors are ARGB; `quiet` is the secondary text color.
typedef struct NoriPalette {
    uint32_t page, surface, ink, accent, on, quiet, idle;
} NoriPalette;
/// What the app wears: the theme's palette, the season's day and night ones a cover dyes, whether it is
/// dark, and whether pages take their covers' colors (not in Midnight).
typedef struct NoriLook {
    NoriPalette worn, light, dark;
    int32_t dark_theme, covers;
} NoriLook;
/// `season` and `theme` are the settings' values (FOLLOW, SPRING, ...; SYSTEM, LIGHT, DARK, MIDNIGHT),
/// `system_dark` the scheme SYSTEM follows; the date is `unix_s` in the zone with `offset_min` from UTC.
void nori_ios_look(const char *season, const char *theme, int32_t system_dark, int64_t unix_s, int32_t offset_min, const char *zone, NoriLook *out);
/// A mix card's colors: the season's paper dyed with the mix's.
void nori_ios_mix_card(const char *id, const NoriPalette *light, const NoriPalette *dark, int32_t dark_theme, NoriPalette *out);
/// A cover's page colors, measured off the main thread: {page, surface, ink, quiet, accent, hairline,
/// edge, mid, stops} on the page callback with `token`; nothing for a cover that does not load.
void nori_ios_cover_look(uint64_t token, const char *id, const NoriPalette *light, const NoriPalette *dark, int32_t dark_theme);
/// Whether page `kind` (NORI_PAGE_*) of `arg`, wearing cover `kept`'s colors ("" for none yet), takes `cover`'s
/// now: an album's, artist's or playlist's page keeps the first cover it had.
int32_t nori_ios_page_tint(int32_t kind, const char *arg, const char *kept, const char *cover);
/// The calendar's season (0 spring to 3 winter), the next one and the date it starts.
typedef struct NoriSeasonNow {
    int32_t season, next;
    uint32_t next_month, next_day;
} NoriSeasonNow;
void nori_ios_season_now(int64_t unix_s, int32_t offset_min, const char *zone, NoriSeasonNow *out);

/// The settings with kinds, options and values, as an owned result; set one by name (1 if changed).
/* A long list's orders, owned {now, all, ways}; NULL for a page without orders. */
NoriValue *nori_ios_sorts(int32_t kind);
/* Keeps the chosen order. Picking the active order again in Library > All reverses it. */
void nori_ios_sort(int32_t kind, const char *name);
/* Keeps the chosen order of the playlist list `list` shows (its page head's `sorts`); picking the active
   order again reverses it. The page reads again. */
void nori_ios_playlist_sort(uint64_t list, const char *name);
/* The built-in equalizer curves by PresetKind code, an owned array. */
NoriValue *nori_ios_presets(void);
/* Applies curve `index` of nori_ios_presets; 1 when the sound changed. */
int32_t nori_ios_preset(uint32_t index);
NoriValue *nori_ios_settings(void);
int32_t nori_ios_set(const char *name, const char *value);
/// Resolves the stored `language` setting against `system_locale` (`"en"`, `"es"`, `"pl"`), which plugins' words on Home
/// and in Search follow from here on too. Free with `nori_ios_free`.
char *nori_ios_language(const char *system_locale);
/// The active server's music libraries as an owned result: [{id, name, on, tapped}], empty when there is
/// one or fewer, the server cannot be reached, or this profile does not change server options. Blocks
/// on the network.
NoriValue *nori_ios_music_folders(void);

/// The first run's questions, owned [{step, answers}], each by its name in the core. An answer
/// given, by those indices: its settings set as nori_ios_set does (0 for none such, or nothing open).
NoriValue *nori_ios_setup(void);
int32_t nori_ios_setup_answer(uint32_t step, uint32_t answer);

/// The first run's welcome (`WelcomeFlow`), held as a handle: new, freed, an event taken (NORI_WELCOME_*;
/// `kind` the kind toggled or added) answering NORI_WELCOME_NOTHING or NORI_WELCOME_QUESTIONS, and its
/// state as an owned {picked: [kind], one}, `one` the kind whose form shows now or null.
typedef struct NoriWelcome NoriWelcome;
#define NORI_WELCOME_TOGGLED 0
#define NORI_WELCOME_CONTINUE 1
#define NORI_WELCOME_ADDED 2
#define NORI_WELCOME_BACK 3
#define NORI_WELCOME_NOTHING 0
#define NORI_WELCOME_QUESTIONS 1
NoriWelcome *nori_ios_welcome_new(void);
void nori_ios_welcome_free(NoriWelcome *flow);
int32_t nori_ios_welcome_on(NoriWelcome *flow, int32_t event, const char *kind);
NoriValue *nori_ios_welcome(const NoriWelcome *flow);

/// The equalizer, its curve and bands, as an owned result. A band's point moved or its editor changed;
/// a parametric band added at `pos` across the curve, or band `index` removed (`pos` below 0). 1 when
/// the sound changed.
NoriValue *nori_ios_equalizer(void);
int32_t nori_ios_eq_point(uint32_t index, float pos, float gain_db, float q, int32_t kind, int32_t channel);
int32_t nori_ios_eq_band(uint32_t index, float pos, float gain_db);
/// Sound page `page` (0 the equalizer, 1 AutoEQ's presets, 2 Settings › Sound, 3 a plugin's rows) came in sight
/// (`shown` 1) or left it; a change made on one is then heard at once.
void nori_ios_sound_page(int32_t page, int32_t shown);

/// Outputs and their sound (crates/ios/src/sound.rs), owned result:
/// {current, rows: [{output, port, name, current, choice, profile}]}.
/// `port`: 0 speaker, 1 wired, 2 USB, 3 Bluetooth, 4 other. `choice`: 0 automatic, 1 quiet, 2 flat,
/// 3 profile, 4 no processing.
NoriValue *nori_ios_devices(void);
/// The player's output button for the output playing now, owned result: {glyph, port, name}, glyph 0 this
/// device's speaker, 1 headphones, 2 Bluetooth, 3 anything else.
NoriValue *nori_ios_output_look(void);
/// One output's choices, owned result: {port, profiles, forget, curves: [{name, source, form, target, path}]}.
NoriValue *nori_ios_device_sheet(const char *output);
/// `profile` names a saved profile for choice 3. 1 when kept.
int32_t nori_ios_device_assign(const char *output, int32_t choice, const char *profile);
/// Saves an AutoEQ curve as `output`'s sound. Blocks on the network; owned action result.
NoriValue *nori_ios_device_adopt(const char *output, const char *name, const char *source,
                            const char *form, const char *target, const char *path);
void nori_ios_device_forget(const char *output);
/// Apply or undo the AutoEQ curve for the connection in NORI_REPORT_CURVE.jumps.
void nori_ios_curve_answer(uint64_t arrival);
/// The yes to the last NORI_REPORT_ANALYSIS_OFFER: the downloads are read back.
void nori_ios_analyse_downloads(void);
/// The answer to NORI_REPORT_DOWNLOAD_ASK for request: 1 downloads what it asked about.
void nori_ios_download_answer(uint64_t request, int32_t yes);

/// The AutoEQ list's hits, owned result: {short, count, hits: [{name, source, form, target, path}]}.
NoriValue *nori_ios_autoeq_browse(const char *query);
/// Downloads the AutoEQ list. Blocks on the network; owned action result.
NoriValue *nori_ios_autoeq_update(void);
/// Makes an AutoEQ curve the current sound. Blocks on the network; owned action result.
NoriValue *nori_ios_autoeq_apply(const char *name, const char *source, const char *form,
                            const char *target, const char *path);

/// The song menu (crates/ios/src/menu.rs). A song is (list, index); the playing song is kept as
/// a one-song list first (nori_ios_keep_now: its list, 0 when none plays). Doors marked "blocks" are called off the main thread.
/// Menu line codes `a`: 0 favorite (`on`), 1 play next, 2 add to queue, 3 add to playlist, 4 remove
/// download, 5 stop download, 6 download, 7 album (`id`), 8 artist (`id`, `name`, `named`), 9 add to
/// library, 10 sleep timer, 11 radio (Instant mix), 13 exclude from mixes, 14 share, 15 details,
/// 19 lyrics timing, 20 play original.
uint64_t nori_ios_keep_now(uint64_t token);
/// Owned result: {items: [{a, place, more, enabled, on?, id?, name?, named?}], details, edits (NORI_EDIT_* bits)}.
NoriValue *nori_ios_song_menu(uint64_t list, int32_t index, int32_t starred, int32_t player);
/// Radio blocks and answers the songs played (-1 failed); otherwise 1 done. -1 when it failed.
int32_t nori_ios_song_act(uint64_t list, int32_t index, int32_t action, int32_t on);
/// The share sheet's link to the song: with `in_nori` 1 one that opens in nori, else its server's public
/// link, open for `lasts` (0 a day, 1 a week, 2 a month, 3 a year), `downloads` 1 letting whoever opens
/// that download. Blocks, owned action result with the URL or the error for this request.
NoriValue *nori_ios_song_share(uint64_t list, int32_t index, int32_t lasts, int32_t downloads, int32_t in_nori);
/// The same for the album or playlist a page of `kind` named by `id` shows under `name`.
NoriValue *nori_ios_page_share(int32_t kind, const char *id, const char *name, int32_t lasts, int32_t downloads, int32_t in_nori);
/// Whether the share sheet makes links that open in nori (1), as it was last left.
int32_t nori_ios_share_in_nori(void);
/// Where a nori link to a song, album or playlist leads, as an owned result: {at: "here", page, arg, title}
/// (the page of that kind to open on `arg`), {at: "elsewhere", name, public, left} (`left`: the visitor's
/// profile in use for it is dropped) or {at: "visit"} (one was put in use: open it and ask again); NULL for
/// a link that is none. Blocks.
NoriValue *nori_ios_shared_at(const char *link);
/// Consumes the array of playlist names.
NoriValue *nori_ios_playlist_matches(NoriValue *names, const char *query);
uint64_t nori_ios_keep_queue(void);
typedef struct NoriPlaylistSelection NoriPlaylistSelection;
/// A negative index selects a whole list. The caller owns the result and the selection. Blocks.
NoriValue *nori_ios_playlist_choices(uint64_t list, int32_t index, NoriPlaylistSelection **selection);
void nori_ios_playlist_selection_free(NoriPlaylistSelection *selection);
/// Prepare edits in gesture order, then send each reservation exactly once on a worker.
/// Preview is true if a page read will include the edit before the service responds.
typedef struct PlaylistPress PlaylistPress;
bool nori_ios_playlist_preview(const PlaylistPress *press);
/// A profile switch during preparation cancels the reservation with commit=false. Owned action result.
NoriValue *nori_ios_playlist_send(PlaylistPress *press, bool commit);
/// Borrows the selection for the duration of this call; `row` is the picker's.
PlaylistPress *nori_ios_playlist_add(const NoriPlaylistSelection *selection, size_t row);
NoriValue *nori_ios_playlist_create(uint64_t list, int32_t index, const char *name);
/// An import under review (import.rs). A Spotify playlist's or album's link read and kept: blocks, owned action
/// result, its value `{ kind }`: `list`, `notAList` or `unreadable`.
NoriValue *nori_ios_import_link(const char *link);
/// A picked file's lists, kept to choose from: owned result, `[{ name, songs }]` (`name` null: the liked songs).
NoriValue *nori_ios_import_file(const char *name, const uint8_t *bytes, size_t len);
/// List `index` of the file last picked, kept for review; false when there is none.
bool nori_ios_import_list(int32_t index);
/// The review: owned result, `{ name, found, cut, ready, answering, rows }`, a row `{ t, s, state, song }` (state
/// 0 looking, 1 found, 2 not found, 3 left out); `answering` for the songs a sync could not find.
NoriValue *nori_ios_import_review(void);
/// Matches the next page of the review's songs. Blocks; owned action result, true while more are left.
NoriValue *nori_ios_import_match(void);
/// The words row `row` is searched by at first, a string to free.
char *nori_ios_import_query(int32_t row);
/// What may stand in for row `row`, searched by `query`. Blocks; owned action result, its value song rows.
NoriValue *nori_ios_import_candidates(int32_t row, const char *query);
/// Row `row` takes stand-in `candidate` of the last search, or is left out when it is negative.
void nori_ios_import_choose(int32_t row, int32_t candidate);
/// Playlist `name` made of the review's chosen songs, once it is ready. Blocks; owned action result.
NoriValue *nori_ios_import_create(const char *name);
/// Syncs the imported playlist list `list` shows from its link. Blocks; owned action result, its value
/// `{ kind }`: `done` with `added`, `removed` and `ask` (songs not found, kept for review), `unreadable` or `busy`.
NoriValue *nori_ios_playlist_sync(uint64_t list);
/// Answers the songs a sync could not find with the review's choices. Blocks; owned action result, its
/// value how many were added.
NoriValue *nori_ios_import_done(void);
/// What a song of a playlist list offers to change, as bits (0 unless the account may change it), and one done.
#define NORI_EDIT_MOVE_UP 1
#define NORI_EDIT_MOVE_DOWN 2
#define NORI_EDIT_REMOVE 4
PlaylistPress *nori_ios_playlist_move(uint64_t list, int32_t from, int32_t to);
PlaylistPress *nori_ios_playlist_edit(uint64_t list, int32_t index, int32_t edit);
/// A tap on a song row, as the settings have it: plays the list from it, or keeps the playing song going (1: open
/// the player); plays it alone, or queues it.
int32_t nori_ios_tap_song(uint64_t list, int32_t index);
/// Play only this ranking entry. 1 opens the player.
int32_t nori_ios_play_ranked_song(uint64_t list, uint32_t index);
/// The row of an album's list that is the song playing under another id, or -1.
int32_t nori_ios_album_row(uint64_t list);
/// A song row's swipe to the left (left 1) or right, by the swipeLeft/swipeRight settings: -1 nothing.
#define NORI_SWIPE_QUEUE 0
#define NORI_SWIPE_PLAY_NEXT 1
#define NORI_SWIPE_FAVORITE 2
#define NORI_SWIPE_UNFAVORITE 3
#define NORI_SWIPE_DOWNLOAD 4
int32_t nori_ios_row_swipe(int32_t left, int32_t starred);
PlaylistPress *nori_ios_playlist_save(const char *playlist, const char *old, const char *name, const uint8_t *image, size_t len);
PlaylistPress *nori_ios_playlist_delete(const char *playlist);
/// Radio stations: whether what is typed makes one, one added, and row `index` of the stations' list deleted.
int32_t nori_ios_station_ready(const char *name, const char *url);
NoriValue *nori_ios_station_create(const char *name, const char *url);
NoriValue *nori_ios_station_delete(uint64_t list, int32_t index);
/// The sleep timer (the core's): its choices as an owned result [{minutes, end, songs}], and one set (all
/// zeros: off).
NoriValue *nori_ios_sleep_choices(void);
void nori_ios_sleep_set(uint32_t minutes, int32_t end_of_track, uint32_t songs);

void nori_ios_remember(const char *query);
/// A search result kind by key, or an empty string for All.
void nori_ios_search_pick(const char *key);
/// The field holds `query`: what the index has comes to the page callback with `token`, as NORI_PAGE_SEARCH
/// answers; nothing when it has none.
void nori_ios_search_typed(uint64_t token, const char *query);
/// The page read with `token` is gone or read anew under another: its songs' list may go.
void nori_ios_forget(uint64_t token);
/// A headed page's Play and Shuffle (album 8, artist 9, playlist 10, mix 15, smart 17) against the queue
/// now, packed as the core's HeroButtons::pack: bit 0 Shuffle lit, 2 pausing, bits 4-5 Shuffle's press
/// and 6-7 Play's (0 start, 1 toggle). `playing` and `buffering` as the app shows them.
int32_t nori_ios_hero(int32_t kind, const char *id, int32_t playing, int32_t buffering);
/// The credits page's lists as an owned result: {core, data}, each [{name, what, copyright, licence, file}].
NoriValue *nori_ios_credits(void);

/// 1 when this build has a support service, so a Support page.
int32_t nori_ios_support_offered(void);
/// The Support page as an owned result (crates/ios/src/support.rs), null without a support service: seals
/// (season, tilt, accent), the next season, whether a monthly payment runs and when one set to stop ends
/// (Unix seconds), the rose stopping is drawn in, currencies, the first choice.
NoriValue *nori_ios_support(int64_t unix_s, int32_t offset_min, const char *zone, int32_t dark, const char *region);
/// A choice, as an owned result. Pick -1 is Other.
NoriValue *nori_ios_support_choice(const char *currency, int32_t monthly, int32_t pick, const char *other);
/// Starts paying the choice on Stripe's checkout page; NORI_REPORT_SUPPORT answers.
void nori_ios_support_give(const char *currency, int32_t monthly, int32_t pick, const char *other, int64_t unix_s, int32_t offset_min, const char *zone);
/// Asks what this app has paid; NORI_REPORT_SUPPORT (NORI_SUPPORT_REFRESHED) once the settings keep it.
void nori_ios_support_refresh(void);
/// The Support page is off the screen: a payment not confirmed yet is not asked for until the next refresh.
void nori_ios_support_left(void);
/// Stripe's page for the monthly payment's card and receipts; NORI_REPORT_SUPPORT answers with it.
void nori_ios_support_manage(void);
/// Stops the monthly payment (`stop` 1) or keeps one set to stop going; NORI_REPORT_SUPPORT
/// (NORI_SUPPORT_MONTHLY) answers.
void nori_ios_support_monthly(int32_t stop);
/// `text` as a QR code, owned result: { size, dark }, or null.
NoriValue *nori_ios_qr(const char *text);
/// Index and storage numbers as an owned result.
NoriValue *nori_ios_facts(void);

/// The active server, {label, kind}: its name, otherwise the user, otherwise the address (empty:
/// call it by its kind), and its kind as the settings store it. {} when none are saved. NULL for an
/// unreadable path. Free with `nori_ios_value_free`.
NoriValue *nori_ios_active(const char *data_dir);
/// What repairing the damaged app database did as it opened, as an owned result: {lost, saved}, lost the
/// core's UserData names. NULL when nothing was repaired.
NoriValue *nori_ios_repair(const char *data_dir);
/// The repair has been said: nori_ios_repair answers NULL from now on.
void nori_ios_repair_said(const char *data_dir);
/// The kinds of profile the login page offers, as an owned result: [{kind}].
NoriValue *nori_ios_providers(void);
/// The fields the login form shows for `form` as typed, part by part,
/// as an owned result: [{what, advanced, group}], `group` the part it is in (profile, server, account, security,
/// network), `what` the form's key it fills (name, url, user, password, alt, key, headers,
/// legacyAuth, selfSigned; clientCert, the certificate's entry, which nori_ios_import_cert fills; proxy,
/// the proxy's entry, whose sheet fills proxy, proxyUser and proxyPassword). An API key typed takes the
/// user and password away.
NoriValue *nori_ios_form_fields(NoriValue *form);
/// A fresh profile id for a login page's form, to free with `nori_ios_free`.
char *nori_ios_new_id(void);
/// The .p12 file at `path`, opened with `password`, kept under `data_dir` as profile `id`'s client
/// certificate: the name the form's clientCert takes, to free; NULL when it isn't taken, with a
/// NORI_CERT_ code in `error`.
char *nori_ios_import_cert(const char *data_dir, const char *id, const char *path, const char *password, int32_t *error);
#define NORI_CERT_FILE 1
#define NORI_CERT_PASSWORD 2
#define NORI_CERT_NOT_PKCS12 3
#define NORI_CERT_UNSUPPORTED 4
#define NORI_CERT_WRITE_FILE 5
/// The proxy the sheet's address, user and password give, as the page shows it: host:port, or "" for
/// none (an empty address). NULL when they are not a proxy, with a NORI_PROXY_ code in `error`. Free
/// with `nori_ios_free`.
char *nori_ios_proxy(const char *address, const char *user, const char *password, int32_t *error);
#define NORI_PROXY_NOT_SOCKS5 1
#define NORI_PROXY_HOST 2
#define NORI_PROXY_PORT 3
#define NORI_PROXY_LOGIN 4

/// Login result. `NORI_LOGIN_HTTP` and `NORI_LOGIN_OTHER` and `NORI_LOGIN_DATABASE` may set `detail`.
#define NORI_LOGIN_OK 0
#define NORI_LOGIN_INCOMPLETE 1
#define NORI_LOGIN_NOT_FOUND 2
#define NORI_LOGIN_UNREACHABLE 3
#define NORI_LOGIN_TIMEOUT 4
#define NORI_LOGIN_CERTIFICATE 5
#define NORI_LOGIN_HTTP 6
#define NORI_LOGIN_PASSWORD 7
#define NORI_LOGIN_FORBIDDEN 8
#define NORI_LOGIN_NOT_SUBSONIC 9
#define NORI_LOGIN_DATABASE 10
#define NORI_LOGIN_OTHER 11
#define NORI_LOGIN_CLEARTEXT 12
#define NORI_LOGIN_METERED 13
#define NORI_LOGIN_PROXY 14
#define NORI_LOGIN_PROXY_UNREACHABLE 15
#define NORI_LOGIN_PROXY_LOGIN 16
#define NORI_LOGIN_PROXY_NO_ROUTE 17
#define NORI_LOGIN_IO 18
/// Saved over a profile, which the profile open took in place: nothing opens again.
#define NORI_LOGIN_KEPT 21
/// Taken back before anything was saved (nori_ios_login_cancel).
#define NORI_LOGIN_CANCELLED 24
#define NORI_ERROR_NO_FILTERS 19
#define NORI_ERROR_PLAYLIST_READ_ONLY 20
#define NORI_ERROR_PLAYLIST_CHANGED 22
#define NORI_ERROR_LIBRARY_UNCONFIRMED 23

/// Jam join report codes (`NORI_REPORT_JAM_JOINED` flag).
#define NORI_JAM_REQUEST 0
#define NORI_JAM_JOINED 1
#define NORI_JAM_ENDED 2
#define NORI_JAM_INVALID_INVITE 3
#define NORI_JAM_NO_SYNC_SERVER 4
#define NORI_JAM_BROWSER_LAN 5
#define NORI_JAM_LOCAL 7
#define NORI_JAM_OWN 8

/// What the open profile offers, owned, NULL with none: {asks, account, sections: [the library's
/// sections, as the core's LibrarySection numbers, in order]}. A jam guest's asks the host for what it
/// plays and has nothing of the account's.
NoriValue *nori_ios_rules(void);
/// The jam this iPhone is a guest in, owned, NULL in none: {host, listeners: [names], asked: [song
/// ids], asks: [{t, s, c}], listening: 0 only shown, 1 playing here, 2 the host lets no one, 3 the server
/// lets no guest, 4 the host's songs don't play on this device, note: 0 none, 1 waiting to be let in, 2 the
/// host is gone, 3 paused by the host, unplayable: [song ids skipped here], knocking: [{id, name}] for an
/// admin to let in}. Its asks are its own requests the host has yet to take.
NoriValue *nori_ios_jam(void);
/// Joins the jam invite `link` is to, its guest profile named `name`. NORI_JOIN_STARTED: NORI_REPORT_JAM_JOINED says
/// how it went (flag 1 joined: open the active profile; flag 2: the jam has ended; flag 0: index a
/// NORI_LOGIN_* code, text its detail).
int32_t nori_ios_jam_join(const char *link, const char *name);
/// 1 when the text is a jam invite.
int32_t nori_ios_is_invite(const char *link);
#define NORI_JOIN_STARTED 0
#define NORI_JOIN_NOT_AN_INVITE 1
#define NORI_JOIN_CLOSED 2
#define NORI_JOIN_OWN 3
#define NORI_JOIN_ENDED 4
#define NORI_JOIN_FAILED 5
/// Leaves the jam; report 21 once the guest profile is dropped (flag 1: open the active profile, the
/// user's own again; 0: none is saved).
void nori_ios_jam_leave(void);
/// Plays the jam here, in step with its host (1), or only shows it (0).
void nori_ios_jam_listen(int32_t on);
/// Lets member `member`, who knocks under Ask me first, into the jam (1), or turns them away (0); an admin's.
void nori_ios_jam_admit(const char *member, int32_t accept);

/// Pings the server and, when it answers, saves that profile: a new one as the active one
/// (NORI_LOGIN_OK; the app opens it), a saved one (its `id`) without changing which is in use, the profile open taking it in place (NORI_LOGIN_KEPT;
/// NORI_LOGIN_OK with none open). `detail`, when not NULL, receives a string to free with
/// `nori_ios_free`, or is set NULL. `form` is {id, kind, url, user, password, name, alt, key,
/// headers, legacyAuth, selfSigned, wifiOnly, clientCert, clientCertPassword, proxy, proxyUser, proxyPassword, ownAddress, syncOff, saved}: `id` from nori_ios_new_id or a saved profile's, `alt` the second address, `key` an API key
/// that stands in for the password, `headers` one per line, the switches booleans; any may be missing.
/// `login` is from nori_ios_login_new, for this one call: NORI_LOGIN_CANCELLED when it was taken back.
int32_t nori_ios_login(const char *data_dir, NoriValue *form, const NoriLogin *login, char **detail);
/// One sign-in, to send with nori_ios_login. Free it once that returned.
NoriLogin *nori_ios_login_new(void);
void nori_ios_login_free(NoriLogin *login);
/// Takes `login` back, sent or not, without waiting: 1 when nothing of it is saved, now or later; 0 once its profile
/// was, whose answer is on its way.
int32_t nori_ios_login_cancel(const NoriLogin *login);
/// 1 when saving `form` (nori_ios_login's) gives a synced profile an address the other devices do not have:
/// ask who uses it, and send the answer as its `ownAddress`, true for this iPhone only.
int32_t nori_ios_address_asked(NoriValue *form);

#ifdef __cplusplus
}
#endif

#endif
