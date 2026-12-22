/** A self-hosted HTTP page has no clipboard API. A browser can also deny a write after a server
 * request. Keep the link on screen for manual copying in either case. */
export async function copyLink(link: string): Promise<boolean> {
  try {
    await navigator.clipboard.writeText(link);
    return true;
  } catch {
    return false;
  }
}
