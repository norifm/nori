// The saved profiles, read once for everything that shows them: the top bar's menu, and the mark of the
// member an item comes from on its cover.
import { unpack } from "../records";
import { ask, latest, unlessElsewhere } from "../rpc";
import { W } from "../words";
import type { Profile, Profiles } from "./types";

export const profileName = (p: Pick<Profile, "label" | "kind">) => p.label || W.provider(p.kind);
export const savedProfiles = () => ask("profiles").then(unpack<Profiles>);

/** An item that may show the mark of the source it comes from. */
type Sourced = { source?: string | null };

class Sources {
  profiles = $state.raw<Profiles | null>(null);
  // Keep the last menu on failure, but never link item IDs to an unconfirmed server.
  stale = $state(false);
  refresh() {
    return latest(savedProfiles(), (profiles) => {
      this.profiles = profiles;
      this.stale = false;
    }, (error) => {
      this.stale = true;
      unlessElsewhere(error);
    });
  }
  active = $derived(this.profiles?.saved.find((p) => p.on));
  /** This library needs the remote in the player worker, even just to read its albums. */
  pairedFiles = $derived(!!this.active?.elsewhere);
  /** A shared link is played with no profile in use. */
  visiting = $derived(!!this.active?.visitor);
  private byId = $derived(new Map(this.profiles?.saved.map((p) => [p.id, p])));

  /** The profile whose mark `item`'s cover shows: its source's, where the profile in use shows them
   * (the core's `source_marks_shown`). */
  mark(item: Sourced): Profile | undefined {
    return this.profiles?.marks && item.source ? this.byId.get(item.source) : undefined;
  }
}

export const sources = new Sources();
