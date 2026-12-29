// Two actual data channels, with a MessagePort at each end as in the player workers.
// No server or STUN service is needed. Run with node web/check/jam-peer.mjs.
import { readFileSync } from "node:fs";
import { stripTypeScriptTypes } from "node:module";
import puppeteer from "puppeteer-core";
import { chrome } from "./chrome.mjs";

const source = stripTypeScriptTypes(readFileSync(new URL("../src/jamPeer.ts", import.meta.url), "utf8"));
const browser = await puppeteer.launch({ executablePath: chrome(), headless: true });
try {
  const page = await browser.newPage();
  await page.evaluate(async (source) => {
    const { connectPeer, stopWorker } = await import(URL.createObjectURL(new Blob([source], { type: "text/javascript" })));
    const worker = { terminate() {} };
    function side(offer) {
      const { port1, port2 } = new MessageChannel();
      const waiting = [];
      const queued = [];
      port1.onmessage = ({ data }) => waiting.length ? waiting.shift()(data) : queued.push(data);
      void connectPeer(worker, port2, offer, "");
      return {
        send: (bytes) => port1.postMessage(bytes),
        read: () => queued.length ? queued.shift() : new Promise((resolve) => waiting.push(resolve)),
      };
    }
    const test = async () => {
      const guest = side();
      const host = side(await guest.read());
      guest.send(await host.read());
      if (await guest.read() !== true || await host.read() !== true) throw Error("peer did not open");
      guest.send(new Uint8Array([7, 42]));
      if (String(await host.read()) !== "7,42") throw Error("range request lost");
      const bytes = Uint8Array.from({ length: 256 * 1024 + 20 }, (_, i) => i % 251);
      host.send(bytes);
      let offset = 0;
      while (offset < bytes.length) {
        const part = await guest.read();
        if (!(part instanceof Uint8Array) || part.length > 16384) throw Error("bad frame");
        for (const byte of part) if (byte !== bytes[offset++]) throw Error("out of order");
      }
      stopWorker(worker);
      if (await guest.read() !== null || await host.read() !== null) throw Error("worker leaked its peers");
    };
    await Promise.race([test(), new Promise((_, reject) => setTimeout(() => reject(Error("peer timed out")), 12000))]);
  }, source);
  console.log("WebRTC range request, frame order and worker teardown passed");
} finally {
  await browser.close();
}
