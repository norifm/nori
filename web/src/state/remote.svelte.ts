// Jams, as Spotify and the Android app have them, and moving the music between the account's devices
// ("Play On"). The rules are the core's (the remote in the player worker); this reads them and asks.

import * as rpc from "../rpc";
import { ask, facts } from "../rpc";
import { W } from "../words";
import { publicApp } from "./hostConfig.svelte";
import { folder } from "./folder.svelte";
import { forgetKnown } from "./known";
import { library, syncIndex } from "./library.svelte";
import { forgetSearch } from "./search.svelte";
import { player } from "./player.svelte";
import { sources } from "./sources.svelte";
import { go } from "./route.svelte";
import { ui } from "./ui.svelte";
import type { Devices, Jam, JamCall } from "./types";

class Remote {
  /** The jam; null before the player runs. */
  jam = $state.raw<Jam | null>(null);
  guestAudio = $derived(this.jam?.asks ? this.jam.audio : null);
  adminSpeaker = $derived(!!this.jam?.audio && !this.jam.asks);
  devices = $state.raw<Devices>({ on: false, here: true, active: null, list: [] });
  // The core worker knows which libraries belong to another device. Only the player can
  // tell whether their owner is serving, and Data Saver may leave it unloaded.
  needsPlayer = $derived(!player.up && sources.pairedFiles);
  libraryWaits = $derived(this.devices.libraryWaits === undefined ? (sources.pairedFiles ? "Owner" : null) : this.devices.libraryWaits);
  /** A handoff is offered only for the invitation the visitor just opened. */
  nativeInvite = $state("");
  expanded = false;
  private keys = ["", ""];

  can(control: keyof NonNullable<Jam["controls"]>) {
    return !this.jam?.guest || !!this.jam.controls?.[control];
  }

  /** Reads the jam and the devices; each drawn again only when it changed. */
  async read() {
    if (!rpc.player) return;
    const [j, d] = await Promise.all([ask<string>("jam"), ask<string>("devices", JSON.stringify(W.kinds), JSON.stringify(ui.output ? this.devices.places?.order ?? [] : []), this.expanded)]);
    if (j !== this.keys[0]) {
      this.keys[0] = j;
      const jam = (this.jam = JSON.parse(j) as Jam | null);
      this.answered();
      facts.jam = jam && { start: jam.start, hosting: jam.hosting, guest: jam.guest, members: jam.members.length, pending: jam.pending.length, listening: jam.listening, link: jam.link };
    }
    if (d !== this.keys[1]) {
      this.keys[1] = d;
      // The first read may have run in the core worker, before the player could see the owner.
      const waited = this.libraryWaits;
      this.devices = JSON.parse(d);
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
    try {
      await this.act(() => ask("pick", id));
      await player.refresh();
    } catch (e) {
      if (!(e instanceof rpc.Elsewhere)) ui.say(W.playbackFailed(e));
    }
  }

  /** Joins the jam `link` invites to: "joined" (the guest's profile is open), "own" or "ended". */
  async join(link: string, name: string): Promise<string> {
    await rpc.playerUp();
    const said = await ask<string>("jam_join", link.trim(), name.trim() || W.jamGuestName);
    if (said === "joined") {
      const fragment = link.trim().split("#")[1];
      this.nativeInvite = publicApp && fragment ? "nori://jam?" + fragment : "";
      this.joined();
    }
    return said;
  }

  async leave() {
    this.nativeInvite = "";
    if (await ask<boolean>("jam_leave")) this.joined();
    else location.reload();
  }

  async toggleGuestAudio() {
    const audio = this.guestAudio;
    if (!audio || audio === "HostPaused") return;
    await this.listen(audio !== "Listening");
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

  /** The call the toast asks about, and whether the jam read here had it waiting. */
  private asking: { call: JamCall; seen: boolean } | null = null;

  /** The queue, the devices or the jam's dialog shows who and what waits, so no toast says it too. */
  callsShown = $derived(ui.jam === "jam" || !!ui.output || (ui.full ? ui.pane : ui.side) === "queue");

  /** They came up: a toast already asking goes. */
  callSeen() {
    const c = this.asking?.call;
    this.asking = null;
    if (c && (c.kind === "Knock" || c.request !== null) && ui.toast === W.jamCall(c)) ui.say("");
  }

  /** Takes the toast down once its call is answered elsewhere: on the queue's row, or by another admin. */
  private answered() {
    const a = this.asking;
    if (!a) return;
    const c = a.call;
    const waits = c.kind === "Knock" ? this.jam?.knocking.some((m) => m.id === c.member) : this.jam?.pending.some((p) => p.request === c.request);
    if (waits) a.seen = true;
    else if (a.seen) {
      this.asking = null;
      if (ui.toast === W.jamCall(c)) ui.say("");
    }
  }

  /** Someone new waits for this browser to decide in its jam: said wherever the page is, with the answer. */
  private called(c: JamCall) {
    if (this.callsShown && (c.kind === "Knock" || c.request !== null)) return;
    this.asking = { call: c, seen: false };
    this.answered();
    if (c.kind === "Knock") ui.offer(W.jamCall(c), W.jamLetIn, () => void this.act(() => ask("jam_admit", c.member, true)).catch(rpc.unlessElsewhere));
    else if (c.request !== null) ui.offer(W.jamCall(c), W.accept, () => void this.act(() => ask("jam_decide", c.request, true)).catch(rpc.unlessElsewhere));
    else ui.say(W.jamCall(c));
  }

  follow() {
    rpc.onPlayerUp(() => void this.read().catch(rpc.unlessElsewhere));
    rpc.onSaid((s) => {
      if (s.kind === "remote") void this.read().catch(rpc.unlessElsewhere);
      else if (s.kind === "jamCalled") this.called(s.call as JamCall);
      // A jam this guest was in ended: its profile goes, the one before opens again.
      else if (s.kind === "jamEnded") void this.leave().catch(rpc.unlessElsewhere);
    });
  }
}

export const remote = new Remote();
