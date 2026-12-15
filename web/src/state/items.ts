// What the keys treat as a page's items (shortcuts.svelte.ts), and where Back finds the one they had
// (route.svelte.ts): an album's, artist's, playlist's, mix's or folder's mark, a song's row, a genre's or a
// decade's line, a folder of the tree; and anything a page marks so.
export const ITEM = "[data-item], .songs li > .play, .lines a, [data-key-item]";
