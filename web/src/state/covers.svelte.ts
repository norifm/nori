// Covers that could not be loaded are tried again once the browser is back online.
export const covers = $state({ tries: 0 });
addEventListener("online", () => covers.tries++);
