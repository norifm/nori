// The pictures picked for profiles' circles, kept in the origin's private files under `pictures/` by the
// names the core gives them (the worker writes them, `picture_kept`); one picked on another device comes
// with its profile and has no file here (the core's `synced_picture`). Each is read as a blob URL while a
// circle shows it ([`holdPicture`]), and let go once none does.

import { ask } from "../rpc";

const urls = $state<Record<string, string | null>>({});
const reading = new Set<string>();
/** How many circles show each picture. */
const shown = new Map<string, number>();

/** Picture `name`'s URL once read: undefined while it is read, null for one that can't be. */
export function pictureUrl(name: string): string | null | undefined {
  if (!(name in urls) && !reading.has(name)) {
    reading.add(name);
    void read(name).then((url) => {
      reading.delete(name);
      if (shown.get(name)) urls[name] = url;
      else if (url) URL.revokeObjectURL(url);
    });
  }
  return urls[name];
}

/** Sync brought something: a picture a circle couldn't show may have come. */
export function picturesCame() {
  for (const name of Object.keys(urls).filter((name) => urls[name] === null)) {
    void read(name).then((url) => {
      if (url && shown.get(name) && !urls[name]) urls[name] = url;
      else if (url) URL.revokeObjectURL(url);
    });
  }
}

/** A circle shows picture `name` until the function given back is called; the last one to stop lets its
 * URL go. */
export function holdPicture(name: string): () => void {
  shown.set(name, (shown.get(name) ?? 0) + 1);
  return () => {
    const left = (shown.get(name) ?? 1) - 1;
    if (left > 0) return void shown.set(name, left);
    shown.delete(name);
    const url = urls[name];
    if (url) URL.revokeObjectURL(url);
    delete urls[name];
  };
}

async function read(name: string): Promise<string | null> {
  try {
    const folder = await (await navigator.storage.getDirectory()).getDirectoryHandle("pictures");
    return URL.createObjectURL(await (await folder.getFileHandle(name)).getFile());
  } catch {
    const png = await ask<Uint8Array<ArrayBuffer> | undefined>("synced_picture", name).catch(() => undefined);
    return png ? URL.createObjectURL(new Blob([png], { type: "image/png" })) : null;
  }
}
