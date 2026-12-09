// The import the review page opens (pages/Import.svelte): a link the core reads, or a list a picked file held.

import type { ImportList } from "./types";

export type ImportAsked = { link: string } | { list: ImportList };

export const imports = $state<{ asked: ImportAsked | null }>({ asked: null });
