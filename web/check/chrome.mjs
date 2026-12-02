// The browser the checks drive: CHROME, else Google Chrome on a Mac, else the first Chrome or Chromium
// on PATH.
import fs from "node:fs";
import path from "node:path";

export function chrome() {
  if (process.env.CHROME) return process.env.CHROME;
  if (process.platform === "darwin") return "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
  const dirs = (process.env.PATH ?? "").split(path.delimiter).filter(Boolean);
  for (const name of ["google-chrome-stable", "google-chrome", "chromium", "chromium-browser"]) {
    for (const dir of dirs) {
      const file = path.join(dir, name);
      try {
        fs.accessSync(file, fs.constants.X_OK);
        return file;
      } catch {}
    }
  }
  throw new Error("no google-chrome-stable, google-chrome, chromium or chromium-browser on PATH: set CHROME to a browser");
}
