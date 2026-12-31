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
mount(App, { target: document.getElementById("app")! });
if (localStorage.getItem("nori-plugins")) void import("./plugins/host.svelte").then((h) => h.plugins.load());
// For a check driving the page.
Object.assign(window, { ask, read, pack, unpack, now: async () => unpack(await ask("now")) });
