// Handing the link a page was opened with to the installed nori, without a click.

/** Whether this browser says nothing when no app takes a `nori://` link, so that trying costs nothing:
 * Firefox, and Chrome and its kin on macOS and Windows. Chrome on Linux asks to open xdg-open whether
 * or not nori is there, and Safari reports a bad address. The sync server's own pages keep the same rule. */
function opensQuietly(ua: string): boolean {
  if (/iPhone|iPad|iPod|CrOS/.test(ua)) return false;
  return /Firefox\//.test(ua) || (/Chrome\//.test(ua) && /Macintosh|Windows/.test(ua));
}

/** Tries nori's own link `link` (`nori://...`) in the installed app, where a try without the app shows
 * nothing. Resolves once this page is the one to carry on: at once where nothing was tried, shortly when
 * no app took the link, and else when the person is back from the browser's question or from the app. */
export async function handOver(link: string): Promise<void> {
  const ua = navigator.userAgent;
  const android = /Android/i.test(ua);
  if (!android && !opensQuietly(ua)) return;
  let left = false;
  const leave = () => (left = true);
  addEventListener("blur", leave);
  // Android takes an intent: it names the app and does nothing when the app is missing.
  location.href = android ? link.replace(/^nori:\/\/([^?]*)\?(.*)$/, "intent://$1?$2#Intent;scheme=nori;package=dev.nori.music;end") : link;
  // A browser that found the app asks about it at once, and its question takes the focus from the page.
  await new Promise((done) => setTimeout(done, 600));
  removeEventListener("blur", leave);
  if (left && !document.hasFocus()) await new Promise<void>((back) => addEventListener("focus", () => back(), { once: true }));
}
