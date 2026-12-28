// Only the hosted player accepts the former public relay as an alias when opening a page.
export const publicRelay = "https://sync.nori.fm";
const legacyRelay = "https://sync.norifm.com";

export function jamForHost(link: string, server: string, hosted: boolean): boolean {
  const params = new URLSearchParams(link.slice(link.indexOf("#") + 1));
  const [target, extra] = params.getAll("s");
  if (extra !== undefined || !params.get("k") || !params.get("h")) return false;
  const origin = target?.replace(/\/$/, "");
  return origin === server || (hosted && server === publicRelay && origin === legacyRelay);
}

// The installed app may predate the move. Both automatic handoff and Open in nori
// must give it the current address, even when the visitor pasted an old invitation.
export function nativeJam(link: string): string {
  const fragment = link.trim().split("#")[1];
  if (!fragment) return "";
  const params = new URLSearchParams(fragment);
  const [target, extra] = params.getAll("s");
  if (extra === undefined && target?.replace(/\/$/, "") === legacyRelay && params.get("h")) {
    params.set("s", publicRelay);
    return "nori://jam?" + params.toString();
  }
  return "nori://jam?" + fragment;
}
