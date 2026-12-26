// Runtime configuration served by the container at ./nori-config.json (no-store).
// Absent on static hosts and in dev; defaults to nothing enabled.

import { ask } from "../rpc";
import { route } from "./route.svelte";
import type { Profiles } from "./types";
import { W } from "../words";

// Only Nori's hosted player skips server discovery. The same files can be self-hosted.
export const publicApp = ["https://app.nori.fm", "https://app.norifm.com"].includes(location.origin);
export const publicRelay = "https://sync.nori.fm";

// Invitations created before the move name the same relay on its old domain.
export function matchesRelay(target: string | null, server: string): boolean {
  const origin = target?.replace(/\/$/, "");
  return origin === server || (publicApp && server === publicRelay && origin === "https://sync.norifm.com");
}

export type AutoLogin = {
  url?: string;
  user: string;
  password: string;
};

type RawHostConfig = {
  navidromeUi?: boolean;
  autoLogin?: Partial<AutoLogin>;
  skipSetup?: boolean;
  skipWelcome?: boolean;
  syncServer?: true | string;
  server?: string;
  settings?: string;
};

class HostConfig {
  /** Whether Navidrome's web UI is proxied on this origin (/navi, /app/*). */
  navidromeUi = $state(false);
  /** Whether the active profile points at this origin's Subsonic server. */
  sameServer = $state(true);
  /** The album, artist or playlist the open page shows, and whether it is the server's own (not a
   *  provider's), set by that page once it knows. */
  shown = $state<{ id: string; own: boolean } | null>(null);
  /** Optional credentials supplied by NORI_DANGEROUS_AUTO_LOGIN. */
  autoLogin: AutoLogin | null = null;
  /** Whether NORI_SKIP_SETUP has the first run skip its questions, their settings left as they are. */
  skipSetup = false;
  /** Whether NORI_SKIP_WELCOME has the first run sign in to a server without asking where the music is. */
  skipWelcome = false;
  /** The built-in relay shares the browser origin unless the operator set its public address. */
  syncServer: string | null = null;
  /** The server NORI_SERVER_URL has the sign-in use, its address not asked for. */
  server: string | null = null;
  /** The settings NORI_SETTINGS (`name=value,…`) sets in a browser's first run, by name as Settings has them. */
  settings: [string, string][] = [];
  private loaded: Promise<void> | null = null;

  load(): Promise<void> {
    if (publicApp) return Promise.resolve();
    if (this.loaded) return this.loaded;
    this.loaded = (async () => {
      try {
        const res = await fetch("nori-config.json", { cache: "no-store" });
        if (!res.ok) return;
        const ct = res.headers.get("content-type") ?? "";
        if (!ct.includes("json")) return;
        const raw = (await res.json()) as RawHostConfig;
        this.navidromeUi = raw.navidromeUi === true;
        this.skipSetup = raw.skipSetup === true;
        this.skipWelcome = raw.skipWelcome === true;
        if (raw.syncServer === true) this.syncServer = location.origin;
        else if (typeof raw.syncServer === "string") {
          const address = new URL(raw.syncServer);
          if (address.protocol === "https:" && !address.username && !address.password && address.pathname === "/" && !address.search && !address.hash) this.syncServer = address.origin;
        }
        if (typeof raw.server === "string" && raw.server) this.server = raw.server;
        if (typeof raw.settings === "string") {
          this.settings = raw.settings
            .split(",")
            .map((pair) => pair.split("=").map((s) => s.trim()))
            .filter((p): p is [string, string] => p.length === 2 && !!p[0] && !!p[1]);
        }
        if (typeof raw.autoLogin?.user === "string" && raw.autoLogin.user && typeof raw.autoLogin?.password === "string" && raw.autoLogin.password) {
          this.autoLogin = {
            url: typeof raw.autoLogin.url === "string" && raw.autoLogin.url ? raw.autoLogin.url : undefined,
            user: raw.autoLogin.user,
            password: raw.autoLogin.password,
          };
        }
      } catch {
        // Static hosts and dev servers do not serve nori-config.json.
      }
    })();
    return this.loaded;
  }

  /** Tracks whether the active profile is on this origin so item IDs map safely into Navidrome. */
  async refreshProfile(): Promise<void> {
    if (!this.navidromeUi) return;
    try {
      const profiles = JSON.parse(await ask<string>("profiles")) as Profiles;
      const on = profiles.saved.find((p) => p.on);
      this.sameServer = !!on && on.kind === "subsonic" && (!on.host || on.host === location.host);
    } catch {
      this.sameServer = false;
    }
  }

  /** Navidrome URL and label matching the current page when viewing this server's library. */
  target = $derived.by((): { href: string; label: string } => {
    const serverItem = this.sameServer && !!route.arg && !route.sub && this.shown?.id === route.arg && this.shown.own;
    switch (route.top) {
      case "album":
        if (serverItem) return { href: `/app/#/album/${encodeURIComponent(route.arg)}/show`, label: W.openAlbumInNavidrome };
        break;
      case "artist":
        if (serverItem) return { href: `/app/#/artist/${encodeURIComponent(route.arg)}/show`, label: W.openArtistInNavidrome };
        break;
      case "playlist":
        if (serverItem) return { href: `/app/#/playlist/${encodeURIComponent(route.arg)}/show`, label: W.openPlaylistInNavidrome };
        break;
      case "albums":
        return { href: "/app/#/album", label: W.openInNavidrome };
      case "artists":
        return { href: "/app/#/artist", label: W.openInNavidrome };
      case "songs":
        return { href: "/app/#/song", label: W.openInNavidrome };
      case "playlists":
        return { href: "/app/#/playlist", label: W.openInNavidrome };
      case "favorites":
        return { href: "/app/#/album?filter=%7B%22starred%22%3Atrue%7D", label: W.openInNavidrome };
    }
    return { href: "/navi", label: W.openInNavidrome };
  });
}

export const hostConfig = new HostConfig();
