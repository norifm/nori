// Pairing and profile sync, as Android's SyncViewModel: where sync stands (the worker's `sync_state`), read
// again whenever sync says something changed; what happened in the group as a notice. The rules are the
// core's; this reads them and asks.

import * as rpc from "../rpc";
import { ask, facts } from "../rpc";
import { type SyncEventSaid, W } from "../words";
import { ui } from "./ui.svelte";

/** Where sync stands, as the worker's `sync_state` says. */
export type SyncView = {
  paired: boolean;
  on: boolean;
  server: string;
  /** The auth key this browser holds for that server; empty when none. */
  authKey: string;
  /** The side a pairing screen opens on (the core's `pair_side`). */
  opens: "Show" | "Take";
  /** This browser has profiles to give. */
  gives: boolean;
  state: string;
  refused?: string;
  retryMs?: number;
  pairing: string;
  code?: string;
  /** The code to type beside `code`'s QR, as `K7M-2QX-9HD`. */
  short?: string | null;
  join?: { name: string; words: string[] };
  waiting?: string;
  confirm?: { name: string; profiles: number; leaves: number | null; words: string[]; asksKeepCopy: boolean };
  reason?: string;
  serverRefused?: string;
  /** The sync server a typed code found nobody on. */
  syncServer?: string;
  /** This browser, as the other devices list it. */
  name: string;
  devices: { device: string; name: string; kind: string; online: boolean; lastMs: number }[];
  keepsCopy: boolean;
  offers: { a: string; b: string }[];
  synced: string[];
  /** The device that unpaired this browser, until the notice saying so is closed or it pairs again. */
  unpairedBy: string | null;
};

class Sync {
  view = $state.raw<SyncView | null>(null);
  /** The Pair a device sheet is open. */
  pairing = $state(false);
  /** Bumped when sync changed the saved profiles: the pages listing them read them again. */
  profiles = $state(0);

  async read() {
    const v = JSON.parse(await ask<string>("sync_state", JSON.stringify(W.kinds))) as SyncView;
    this.view = v;
    facts.sync = v;
    return v;
  }

  /** Worker call `call`, then where sync stands read again. */
  async act(call: string, ...args: unknown[]) {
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

  /** The sync server's address; blank for nori's own. */
  server(address: string) {
    return this.act("sync_server", address);
  }

  /** The auth key of the sync server named, blank to let go of it; false when `key` is none. */
  async authKey(key: string) {
    const taken = await ask<boolean>("sync_auth_key", key);
    await this.read();
    return taken;
  }

  /** Listens to sync: `profilesChanged` runs when sync changed the profile open, or the list. */
  follow(profilesChanged: (open: boolean) => void) {
    rpc.onSaid((s) => {
      if (s.kind !== "sync") return;
      const event = s.event as SyncEventSaid | undefined;
      const said = event && W.syncEvent(event);
      if (event?.id && said) {
        // A conflict or a removal kept one side: the other is offered.
        void ui.confirm(said, "", event.kind === "Conflict" ? W.syncUseOther : W.syncRestore).then((yes) => {
          if (yes) void this.act("sync_use_other", event.id);
        });
      } else if (said && event?.kind !== "Unpaired") ui.say(said);
      if (typeof s.profiles === "string") {
        this.profiles++;
        profilesChanged(s.profiles !== "Same");
      }
      void this.read().catch(rpc.unlessElsewhere);
    });
  }
}

export const sync = new Sync();
