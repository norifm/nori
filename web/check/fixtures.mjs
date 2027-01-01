// The albums the checks play, as tools/dev-server.sh seeds them, found on the signed-in server. One
// missing stops the check, naming it.

/** Every album of `page`'s server, by name, a page at a time. */
export function albumList(page) {
  return page.evaluate(async () => {
    const all = [];
    for (let offset = 0; offset !== null; ) {
      const answer = await window.read({ kind: "albums", sort: "alphabeticalByName", size: 500, offset });
      all.push(...answer.albums);
      offset = answer.next;
    }
    return all;
  });
}

/** Album `name` by `artist` of `albums`. */
export function fixture(albums, name, artist) {
  const found = albums.find((a) => a.name === name && a.artist === artist);
  if (!found) throw new Error(`the server has no album "${name}" by ${artist}: tools/dev-server.sh seeds it`);
  return found;
}

/** Album `name` by `artist` of `page`'s server. */
export const album = async (page, name, artist) => fixture(await albumList(page), name, artist);

export function deviceId(page) {
  return page.evaluate(async () => window.unpack(await window.ask("devices", window.pack({}), window.pack([]), false)).me);
}

/** Cross Chrome's evaluation boundary with plain objects. Encode and decode records in the page. */
export function callWorker(page, call, ...args) {
  return page.evaluate(async (method, args) => {
    const value = await window.ask(method, ...args.map((a) => a && typeof a === "object" && !Array.isArray(a) ? window.pack(a) : a));
    return value instanceof Uint8Array ? window.unpack(value) : value;
  }, call, args);
}
