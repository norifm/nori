// Jams, as Spotify and the Android app have them, and moving the music between the account's devices
// ("Play On"). The rules are the core's (the remote in the player worker); this reads them and asks.

import { pack, same, unpack } from "../records";
import * as rpc from "../rpc";
import { ask, facts } from "../rpc";
import { W } from "../words";
import { publicApp } from "./hostConfig.svelte";
import { nativeJam } from "./jamLinks";
import { folder } from "./folder.svelte";
import { forgetKnown } from "./known";
import { library, syncIndex } from "./library.svelte";
import { forgetSearch } from "./search.svelte";
import { player } from "./player.svelte";
import { sources } from "./sources.svelte";
import { go, startOver } from "./route.svelte";
import { ui } from "./ui.svelte";
import type { Devices, Jam, Song } from "./types";

/** Someone knocking at the jam (`member`), or a `song` asked for (`request`; `provider`: accepting it downloads it). */
export type Call = { key: string; name: string; member?: string; request?: number; song?: Song; provider?: boolean };

class Remote {
  /** The jam; null before the player runs. */
  startingJam = false;
  jam = $state.raw<Jam | null>(null);
  guestAudio = $derived(this.jam?.asks ? this.jam.audio : null);
  adminSpeaker = $derived(!!this.jam?.audio && !this.jam.asks);
  devices = $state.raw<Devices>({ on: false, here: true, active: null, list: [] });
  // The core worker knows which libraries belong to another device. Only the player can
  // tell whether their owner is serving, and Data Saver may leave it unloaded.
  needsPlayer = $derived(!player.up && sources.pairedFiles);
  libraryWaits = $derived(this.devices.libraryWaits === undefined ? (sources.visiting ? "Profile" : sources.pairedFiles ? "Owner" : null) : this.devices.libraryWaits);
  /** A handoff is offered only for the invitation the visitor just opened. */
  nativeInvite = $state("");
  expanded = false;
  private keys: Uint8Array[] = [];

  can(control: keyof NonNullable<Jam["controls"]>) {
    return !this.jam?.guest || !!this.jam.controls?.[control];
  }

  /** Reads the jam and the devices; each drawn again only when it changed. */
  async read() {
    if (!rpc.player) return;
    const [j, d] = await Promise.all([ask("jam"), ask("devices", pack(W.kinds), pack(ui.output ? this.devices.places?.order ?? [] : []), this.expanded)]);
    if (!same(j, this.keys[0])) {
      this.keys[0] = j;
      const jam = (this.jam = unpack(j) as Jam | null);
      facts.jam = jam && { start: jam.start, hosting: jam.hosting, guest: jam.guest, members: jam.members.length, pending: jam.pending.length, listening: jam.listening, link: jam.link };
    }
    if (!same(d, this.keys[1])) {
      this.keys[1] = d;
      // The first read may have run in the core worker, before the player could see the owner.
      const waited = this.libraryWaits;
      this.devices = unpack(d);
      facts.devices = this.devices;
      if (waited && !this.libraryWaits) library.changed();
    }
  }

  /** `f`, then the jam and devices read again. */
  async act(f: () => Promise<unknown>) {
    await f();
    await this.read();
  }

  /** Moves the music to device `id`, or here (""). */
  async pick(id: string) {
    // Music moving here plays here: the sound card is made in this click.
    if (!id && !(await player.soundCard())) return;
    await this.move("pick", id);
  }

  /** Leaves device `id`, controlled here, playing. */
  disconnect(id: string) {
    return this.move("disconnect", id);
  }

  /** Controls device `id`, which goes on with what it plays. */
  connect(id: string) {
    return this.move("connect", id);
  }

  private async move(call: "pick" | "disconnect" | "connect", id: string) {
    try {
      await this.act(() => ask(call, id));
      await player.refresh();
    } catch (e) {
      if (!(e instanceof rpc.Elsewhere)) ui.say(W.playbackFailed(e));
    }
  }

  /** Joins the jam `link` invites to: "joined" (the guest's profile is open), "own" or "ended". */
  async join(link: string, name: string): Promise<string> {
    await rpc.playerUp();
    const said = await ask("jam_join", link.trim(), name.trim() || W.jamGuestName);
    if (said === "joined") {
      this.nativeInvite = publicApp ? nativeJam(link) : "";
      this.joined();
    }
    return said;
  }

  async leave() {
    this.nativeInvite = "";
    if (await ask("jam_leave")) this.joined();
    else location.reload();
  }

  async toggleGuestAudio() {
    const audio = this.guestAudio;
    if (!audio || audio === "HostPaused") return;
    await this.listen(audio !== "Listening");
  }

  async peerAnswer(allow: boolean) {
    await this.act(() => ask("jam_peer_answer", allow));
  }

  async listen(on: boolean) {
    // Open the sound card in the click that starts local playback.
    if (on && !(await player.soundCard())) return;
    try {
      await this.act(() => ask("jam_listen", on));
      if (on && player.now?.volume === 0 && this.jam?.listening === "Playing") await player.control("volume", 1);
    } catch (e) {
      if (!(e instanceof rpc.Elsewhere)) ui.say(W.jamFailed(e, true));
    }
  }

  /** In a jam or out of it: Home, in the profile open now. */
  private joined() {
    go("home");
    this.switched();
  }

  /** The library and the player are another profile's now. In this one step, before anything can be
   * pressed, everything the page keeps of the last one's items goes: the pages' answers, the search and
   * its results, the cards remembered for page heads, open menus, prompts, questions and the playlist
   * picker, and a folder still being read for it; the pages read themselves again. */
  switched() {
    library.switched();
    forgetSearch();
    forgetKnown();
    ui.closeAll();
    folder.forget();
    void player.refresh().catch(rpc.unlessElsewhere);
    void this.read().catch(rpc.unlessElsewhere);
    void syncIndex();
  }

  /** A saved profile opened from the list or the top bar. A group edited in place stays on Settings. */
  opened(destination: "home" | "settings" = "home") {
    this.switched();
    ui.profilesRev++;
    void folder.opened();
    if (destination === "home") startOver();
  }

  /** The devices or the jam's sheet lists everyone and everything that waits. */
  callsShown = $derived(ui.jam === "jam" || ui.output);

  /** Who and what is asked about over the page: who knocks, then the songs asked for. */
  asked = $derived.by((): Call[] => {
    const j = this.jam;
    if (!j || this.callsShown) return [];
    return j.asked.flatMap((c): Call[] => {
      if (c.kind === "Knock") return [{ key: "knock:" + c.member, member: c.member, name: c.name }];
      const p = j.pending.find((p) => p.request === c.request);
      return p ? [{ key: "song:" + p.request, request: p.request, name: p.from, song: p.song, provider: p.provider }] : [];
    });
  });

  /** Listed there and left unanswered, they are not asked about again. */
  callSeen() {
    if (this.jam?.asked.length) void ask("jam_seen").catch(rpc.unlessElsewhere);
  }

  answer(c: Call, yes: boolean) {
    void this.act(() => ask("jam_answer", c.member, c.request ?? 0, yes)).catch((e) => ui.say(W.jamFailed(e, false)));
  }

  follow() {
    rpc.onPlayerUp(() => void this.read().catch(rpc.unlessElsewhere));
    rpc.onSaid((s) => {
      if (s.kind === "remote") void this.read().catch(rpc.unlessElsewhere);
      // A jam this guest was in ended: its profile goes, the one before opens again.
      else if (s.kind === "jamEnded") void this.leave().catch(rpc.unlessElsewhere);
    });
  }
}

export const remote = new Remote();
