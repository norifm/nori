// The page: the Svelte shell over the worker (`rpc.ts`) that runs the core and the engine.

import "./app.css";
import { mount } from "svelte";
import App from "./ui/App.svelte";
import { startHints } from "./ui/hints";
import { ask } from "./rpc";
import { startTheme } from "./state/theme.svelte";

startTheme();
startHints();
mount(App, { target: document.getElementById("app")! });
if (localStorage.getItem("nori-plugins")) void import("./plugins/host.svelte").then((h) => h.plugins.load());
// For a check driving the page.
(window as unknown as { ask: unknown }).ask = ask;
