// Pairing and profile sync, as Android's SyncViewModel: where sync stands (the worker's `sync_state`), read
// again whenever sync says something changed; what happened in the group as a notice. The rules are the
// core's; this reads them and asks.

import { pack, unpack } from "../records";
import * as rpc from "../rpc";
import { ask, facts } from "../rpc";
import { W } from "../words";
import { picturesCame } from "./pictures.svelte";
import { ui } from "./ui.svelte";

/** A device of the group: its id there, what it calls itself and the name chosen for it, if any. */
export type DeviceNames = { device: string; ownName: string; chosenName: string | null };

/** Where sync stands, as the worker's `sync_state` says. */
export type SyncState =
  | { state: "Idle" | "Connecting" | "Connected" | "Resting" }
  | { state: "Offline"; retryMs: number }
  | { state: "Refused"; refused: string; retryMs: number }
  | { state: "Stopped"; refused: string };

type Pairing =
  | { pairing: "Idle" | "Starting" | "Merging" | "Paired" | "Sent" }
  | { pairing: "Code"; code: string; short: string | null }
  | { pairing: "Join"; join: { name: string; words: string[]; merge?: boolean } }
  | { pairing: "Waiting"; waiting: string }
  | { pairing: "Confirm"; confirm: { name: string; profiles: number; leaves: number | null; words: string[]; asksKeepCopy: boolean } }
  | { pairing: "Refused"; reason: "Server"; serverRefused: string }
  | { pairing: "Refused"; reason: "MissingKey"; missingDevice: string }
  | { pairing: "Refused"; reason: "NoDevice"; syncServer: string }
  | { pairing: "Refused"; reason: "NotACode" | "Newer" | "Older" | "MergeUnconfirmed" | "Expired" | "AlreadyPaired" | "Gone" | "Tampered" | "Spent" | "SyncOff" | "WrongCode" };

export type SyncView = SyncState & Pairing & {
  paired: boolean;
  on: boolean;
  /** The user's own sync server in use; null for nori's. */
  ownServer: string | null;
  /** The group's other devices meet on that server: it stays until this browser is unpaired. */
  serverFixed: boolean;
  /** The auth key this browser holds for the server the settings name; empty when none. */
  authKey: string;
  /** The side a pairing screen opens on (the core's `pair_side`). */
  opens: "Show" | "Take";
  /** This browser, as the other devices list it. */
  name: string;
  /** This browser in its group; null while sync is off or it is not paired. */
  me: DeviceNames | null;
  devices: (DeviceNames & { name: string; kind: string; online: boolean; lastMs: number })[];
  keepsCopy: boolean;
  offers: { a: string; b: string }[];
  synced: string[];
  /** The jams the other devices in the group host. */
  jams: { host: string; link: string }[];
  /** The device that unpaired this browser, until the notice saying so is closed or it pairs again. */
  unpairedBy: string | null;
};

/**
 * The sync server as the screens edit it: which is picked, and the address and auth key typed for the user's
 * own. Nothing counts until `keep` takes it, so a server picked with no address yet is nobody's.
 */
class ServerDraft {
  own = $state(false);
  address = $state("");
  key = $state("");
  /** What was typed reads as no address, or as no whole auth key. */
  noAddress = $state(false);
  noKey = $state(false);
  #used: { own: string | null; key: string } = { own: null, key: "" };

  /** Takes up the server in use and its auth key once they change. A key being typed stays, as one that doesn't
   * read does when the server typed with it was taken. */
  follow(v: SyncView) {
    if (v.ownServer === this.#used.own && v.authKey === this.#used.key) return;
    if (this.key.trim() === this.#used.key) this.key = v.authKey;
    this.#used = { own: v.ownServer, key: v.authKey };
    this.own = v.ownServer !== null;
    // An address typed before stays, to go back to.
    if (v.ownServer !== null) this.address = v.ownServer;
  }

  /** Picks the user's own server or nori's. Their own counts once its address is in. */
  async pick(own: boolean) {
    this.own = own;
    this.noAddress = this.noKey = false;
    if (!own || this.address.trim()) await this.keep();
  }

  /** Uses what it says from now on; false when that is no server, which the fields then say. */
  async keep(): Promise<boolean> {
    const { own, key } = this.#used;
    const same = this.own === (own !== null) && (!this.own || (this.address.trim() === own && this.key.trim() === key));
    if (same) return true;
    const typed = this.own ? (unpack(await ask("sync_own_server", this.address, this.key)) as { address: boolean; key: boolean }) : { address: await ask("sync_server", ""), key: true };
    await sync.read();
    this.noAddress = !typed.address;
    this.noKey = !typed.key;
    // A key taken shows as it is written, however it was typed.
    if (typed.address && typed.key) this.key = this.#used.key;
    return typed.address && typed.key;
  }
}

class Sync {
  server = new ServerDraft();
  /** The app is to ask, once after the update that made devices pair, to pair this browser. */
  moved = $state(false);
  view = $state.raw<SyncView | null>(null);
  /** The Pair a device sheet is open. */
  pairing = $state(false);
  /** Bumped when sync changed the saved profiles: the pages listing them read them again. */
  profiles = $state(0);

  async read() {
    const v = unpack(await ask("sync_state", pack(W.kinds))) as SyncView;
    this.view = v;
    this.server.follow(v);
    facts.sync = v;
    return v;
  }

  /** Worker call `call`, then where sync stands read again. */
  async act<C extends rpc.Method & `sync_${string}`>(call: C, ...args: rpc.Args<C>) {
    await ask(call, ...args);
    return this.read();
  }

  /** The user closed the notice that another device unpaired this browser. */
  unpairedSeen() {
    return this.act("sync_unpaired_seen");
  }

  /** Use a sync server on or off: sync starts or stops with it. */
  on(on: boolean) {
    return this.act("sync_on", on);
  }

  /** Asks whether the notice after the update that made devices pair is owed. */
  async askMoved() {
    this.moved = await ask("moved_notice");
  }

  /** The user answered that notice, either way: it does not come back. */
  movedSeen() {
    this.moved = false;
    return ask("moved_notice_seen");
  }

  /** Listens to sync: `profilesChanged` runs when sync changed the profile open, or the list. */
  follow(profilesChanged: (open: boolean) => void) {
    rpc.onSaid((s) => {
      if (s.kind !== "sync") return;
      const event = "event" in s ? s.event : undefined;
      const said = event && W.syncEvent(event);
      if (event && "id" in event && event.id && said) {
        // A conflict or a removal kept one side: the other is offered.
        void ui.confirm(said, "", event.kind === "Conflict" ? W.syncUseOther : W.syncRestore).then((yes) => {
          if (yes) void this.act("sync_use_other", event.id);
        });
      } else if (said && event?.kind !== "Unpaired") ui.say(said);
      if ("profiles" in s) {
        this.profiles++;
        picturesCame();
        profilesChanged(s.profiles !== "Same");
      }
      void this.read().catch(rpc.unlessElsewhere);
    });
  }
}

export const sync = new Sync();
