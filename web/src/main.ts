// The page: the Svelte shell over the worker (`rpc.ts`) that runs the core and the engine.

import "./app.css";
import { mount } from "svelte";
import App from "./ui/App.svelte";
import { startHints } from "./ui/hints";
import { pack, unpack } from "./records";
import { ask, read } from "./rpc";
import { startTheme } from "./state/theme.svelte";

startTheme();
startHints();
const app = document.getElementById("app")!;
mount(App, { target: app });

// Selected labels include the invisible isolates added for display. Leave edited text alone.
app.addEventListener("copy", (event) => {
  if (!event.clipboardData || event.defaultPrevented) return;
  if (event.target instanceof HTMLElement && (event.target.isContentEditable || event.target.matches("input, textarea"))) return;
  const text = window.getSelection()?.toString();
  if (!text || !/[\u2068\u2069]/.test(text)) return;
  event.clipboardData.setData("text/plain", text.replace(/[\u2068\u2069]/g, ""));
  event.preventDefault();
});

if (localStorage.getItem("nori-plugins")) void import("./plugins/host.svelte").then((h) => h.plugins.load());
// For a check driving the page.
Object.assign(window, { ask, read, pack, unpack, now: async () => unpack(await ask("now")) });
