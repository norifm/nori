// The saved profiles, read once for everything that shows them: the top bar's menu, and the mark of the
// member an item comes from on its cover.
import { ask } from "../rpc";
import type { Profile, Profiles } from "./types";

/** An item that may show the mark of the source it comes from. */
type Sourced = { source?: string | null };

class Sources {
  profiles = $state.raw<Profiles | null>(null);
  private byId = $derived(new Map(this.profiles?.saved.map((p) => [p.id, p])));

  /** Reads the saved profiles again. */
  async read() {
    this.profiles = JSON.parse(await ask<string>("profiles")) as Profiles;
  }

  /** The profile whose mark `item`'s cover shows: its source's, where the profile in use shows them
   * (the core's `source_marks_shown`). */
  mark(item: Sourced): Profile | undefined {
    return this.profiles?.marks && item.source ? this.byId.get(item.source) : undefined;
  }
}

export const sources = new Sources();
