<script lang="ts">
  import { tick } from "svelte";
  import { keyAt } from "../state/keys";
  // The editor and its preset share one curve. The core returns the updated curve and selection
  // together after every edit (crates/web/src/eq.rs).
  import { ask } from "../rpc";
  import { failure } from "../errors";
  import { route } from "../state/route.svelte";
  import { ui } from "../state/ui.svelte";
  import type { Equalizer } from "../state/types";
  import { W } from "../words";
  import EqPaste from "../ui/EqPaste.svelte";
  import Icon from "../ui/Icon.svelte";
  import Page from "../ui/Page.svelte";
  import { underline } from "../ui/underline";

  let eq = $state<Equalizer | null>(null);
  let failed = $state<string | undefined>();
  let chosen = $state(-1);
  let held = $state(-1);
  let w = $state(0);
  const h = 240;
  /** Room left and right of the curve, so the end points are whole. */
  const inset = 14;

  type Hit = { name: string; source: string; form: string; target: string; path: string };
  type Profile = { name: string; outputs: string[] };
  let extras = $state.raw<{ headphones: number; profiles: Profile[] }>({ headphones: 0, profiles: [] });
  let query = $state("");
  let found = $state.raw<{ tooShort: boolean; hits: Hit[] }>({ tooShort: true, hits: [] });
  let searched = $state("");
  /** The AutoEQ list on its way, a curve being fetched, and the last one's word or failure. */
  let fetching = $state(false);
  let note = $state("");
  let picker = $state<"headphones" | "profiles" | null>(null);
  let pasting = $state(false);
  let opener: HTMLElement | null = null;
  let dialog = $state<HTMLDialogElement>();
  let searchField = $state<HTMLInputElement>();
  let naming = $state(false);
  let nameField = $state<HTMLInputElement>();
  $effect(() => {
    if (picker && dialog && !dialog.open) dialog.showModal();
  });
  $effect(() => { if (picker === "headphones" && extras.headphones) searchField?.focus(); });
  $effect(() => { if (naming) nameField?.focus(); });
  function restoreFocus() {
    const back = opener;
    opener = null;
    void tick().then(() => back?.isConnected && back.focus());
  }
  function openPicker(which: "headphones" | "profiles", from: EventTarget | null) {
    opener = from instanceof HTMLElement ? from : null;
    picker = which;
  }
  function closePicker() {
    picker = null;
    naming = false;
    profileName = "";
    query = "";
    found = { tooShort: true, hits: [] };
    searched = "";
    note = "";
    restoreFocus();
  }
  function openPaste(from: EventTarget | null) {
    opener = from instanceof HTMLElement ? from : null;
    pasting = true;
  }
  function closePaste() {
    pasting = false;
    restoreFocus();
  }
  let profileName = $state("");
  let savingProfile = $state(false);

  async function load() {
    try {
      eq = JSON.parse(await ask<string>("equalizer"));
      extras = JSON.parse(await ask<string>("eq_extras"));
    } catch (e) {
      failed = W.pageFailed(e);
    }
  }
  $effect(() => {
    if (picker !== "headphones" || !extras.headphones) return;
    const q = query;
    let gone = false;
    void ask<string>("autoeq_search", q).then(
      (r) => {
        if (gone) return;
        found = JSON.parse(r);
        searched = q;
      },
      (e) => {
        if (gone) return;
        found = { tooShort: true, hits: [] };
        note = W.eq.autoeqFailed(e);
      },
    );
    return () => {
      gone = true;
    };
  });
  async function download() {
    fetching = true;
    note = "";
    try {
      await ask("autoeq_download");
      extras = JSON.parse(await ask<string>("eq_extras"));
    } catch (e) {
      note = W.eq.autoeqFailed(e);
    }
    fetching = false;
  }
  async function pick(hit: Hit) {
    fetching = true;
    note = "";
    try {
      const page = await ask<string>("autoeq_pick", hit.name, hit.source, hit.form, hit.target, hit.path);
      if (page === "null") note = W.eq.autoeqNoCurve;
      else {
        eq = JSON.parse(page);
        chosen = -1;
        note = W.eq.autoeqApplied(hit.name);
      }
    } catch (e) {
      note = W.eq.autoeqFailed(e);
    }
    fetching = false;
  }
  async function saveProfile() {
    const input = profileName;
    const name = input.trim();
    if (!name || savingProfile) return;
    savingProfile = true;
    note = "";
    try {
      // The same name as the core trims and compares it (`Core::profile_save_sound`).
      const same = extras.profiles.find((p) => p.name === name);
      if (same && !(await ui.confirm(W.eq.replaceTitle(name), W.eq.replaceLine(same.outputs), W.eq.replace))) {
        void tick().then(() => nameField?.focus());
        return;
      }
      await ask("sound_profile_save", name);
    } catch (e) {
      note = W.eq.saveFailed(failure(e).detail);
      return;
    } finally {
      savingProfile = false;
    }
    if (profileName === input) { profileName = ""; naming = false; }
    try {
      extras = JSON.parse(await ask<string>("eq_extras"));
    } catch {
      note = W.eq.profilesRefreshFailed;
    }
  }
  async function removeProfile(p: Profile) {
    if (!(await ui.confirm(W.deleteConfirm(p.name), W.eq.profileDeleteLine(p.outputs), W.delete))) return;
    note = "";
    try {
      await ask("sound_profile_delete", p.name);
      extras = JSON.parse(await ask<string>("eq_extras"));
    } catch (e) {
      note = failure(e).detail || W.profilesUnsaved;
    }
  }
  async function applyProfile(name: string) {
    try {
      eq = JSON.parse(await ask<string>("sound_profile_apply", name));
      dialog?.close();
      chosen = -1;
    } catch (e) {
      note = failure(e).detail || W.pageFailed(e);
    }
  }
  $effect(() => {
    void route.visit;
    void load();
  });

  // One edit to the worker at a time; while one is out only the latest waiting is kept.
  let busy = false;
  let waiting: (() => Promise<string>) | null = null;
  async function send(edit: () => Promise<string>) {
    if (busy) {
      waiting = edit;
      return;
    }
    busy = true;
    try {
      eq = JSON.parse(await edit());
    } finally {
      busy = false;
    }
    const next = waiting;
    waiting = null;
    if (next) await send(next);
  }

  async function set(name: string, value: string) {
    await ask("setting", name, value);
    await load();
  }

  const across = $derived(Math.max(1, w - inset * 2));
  const half = h / 2 - 3;
  const xOf = (x: number) => inset + x * across;
  const yOf = (db: number) => h / 2 - (Math.max(-(eq?.reach ?? 15), Math.min(eq?.reach ?? 15, db)) / (eq?.reach ?? 15)) * half;
  function trace(r: number[], closed: boolean) {
    const last = Math.max(1, r.length - 1);
    const d = r.map((db, i) => `${i ? "L" : "M"}${(inset + (i / last) * across).toFixed(1)} ${yOf(db).toFixed(1)}`).join(" ");
    return closed && r.length ? `${d} L${(inset + across).toFixed(1)} ${h / 2} L${inset} ${h / 2} Z` : d;
  }
  const band = $derived(eq && chosen >= 0 && chosen < eq.bands.length ? eq.bands[chosen] : null);
  const step = (v: number, lo: number, hi: number) => Math.max(lo, Math.min(hi, Math.round(v * 2) / 2));

  /** Band `i` set to place `x` across the curve and gain `db`, keeping the rest of it. */
  function place(i: number, x: number, db: number, q?: number, kind?: number, channel?: number) {
    const b = eq!.bands[i];
    const [lo, hi] = eq!.ranges.gain;
    void send(() => ask<string>("eq_band", i, x, step(db, lo, hi), q ?? b.q, kind ?? b.kind, channel ?? b.channel));
  }

  /** Where the pointer is over the curve: across (0..1) and dB. */
  function at(e: PointerEvent) {
    const box = (e.currentTarget as SVGElement).getBoundingClientRect();
    const x = Math.max(0, Math.min(1, (e.clientX - box.left - inset) / across));
    const db = ((h / 2 - (e.clientY - box.top)) / half) * (eq?.reach ?? 15);
    return { x, db };
  }

  function down(e: PointerEvent) {
    if (!eq?.on || e.button !== 0) return;
    const point = (e.target as Element).closest("[data-band]");
    if (point) {
      chosen = held = Number(point.getAttribute("data-band"));
      (e.currentTarget as SVGElement).setPointerCapture(e.pointerId);
    } else if (!eq.graphic) {
      const { x, db } = at(e);
      chosen = eq.bands.length;
      const [lo, hi] = eq.ranges.gain;
      void send(() => ask<string>("eq_add", x, step(db, lo, hi)));
    }
    e.preventDefault();
  }
  function move(e: PointerEvent) {
    if (held < 0 || !eq) return;
    const { x, db } = at(e);
    place(held, eq.graphic ? eq.bands[held].x : x, db);
  }
  function up() {
    held = -1;
  }

  /** What was typed for `field` of the chosen band, read by the core (`settings::band_typed`). */
  let typedRev = $state(0);
  async function typed(field: "freq" | "gain" | "q", text: string) {
    const i = chosen;
    await send(() => ask<string>("eq_typed", i, field, text));
    // Words the core could not read show the value again.
    typedRev++;
  }

  function choosePreset(e: MouseEvent) {
    if (!eq) return;
    ui.drop(e, eq.presets.map((name, i) => ({
      label: W.eq.presetNames[name] ?? name,
      chosen: i === eq?.preset,
      run: () => { chosen = -1; void send(() => ask<string>("eq_tool", "preset", i)); },
    })));
  }

  function chooseKind(e: MouseEvent) {
    if (!band) return;
    ui.drop(e, W.eq.kinds.map((k, i) => ({ label: k, chosen: i === band.kind, run: () => place(chosen, band.x, band.gain, band.q, i) })));
  }

  function chooseChannel(e: MouseEvent) {
    if (!band) return;
    ui.drop(e, W.eq.channels.map((label, i) => ({ label, chosen: i === band.channel, run: () => place(chosen, band.x, band.gain, band.q, band.kind, i) })));
  }

  /** Reset, the core's scope (`settings::eq_reset_bands`): this mode's bands and the pre-amp. Asked first
   * when that discards anything. */
  async function reset() {
    const e = eq!;
    const custom = !e.auto || (e.graphic ? e.bands.some((b) => b.gain !== 0) : e.bands.length > 0);
    if (custom && !(await ui.confirm(W.eq.resetTitle(e.graphic), W.eq.resetLine(e.graphic), W.eq.reset))) return;
    chosen = -1;
    void send(() => ask<string>("eq_tool", "reset", 0));
  }

  /** A band at 1 kHz, flat: the way in to adding one without a pointer. */
  function addBand() {
    chosen = eq!.bands.length;
    void send(() => ask<string>("eq_add", Math.log10(1000 / 20) / 3, 0));
  }
</script>

{#snippet navigator(label: string, count: number)}
  <button class="glyph quiet" aria-label={W.eq.previous} disabled={chosen <= 0} onclick={() => chosen--}><Icon name="nav-arrow-left" /></button>
  <strong>{label} Hz</strong>
  <button class="glyph quiet" aria-label={W.eq.next} disabled={chosen >= count - 1} onclick={() => chosen++}><Icon name="nav-arrow-right" /></button>
{/snippet}

<div class="column">
<Page title={W.equalizer} back narrow ready={!!eq} error={failed}>
  {#snippet head()}
    {#if eq}<input type="checkbox" class="switch" aria-label={W.equalizer} checked={eq.on} onchange={(e) => void set("eq", e.currentTarget.checked ? "true" : "false")} />{/if}
  {/snippet}
  {#if eq}
    {@const preset = eq.preset == null ? W.eq.custom : W.eq.presetNames[eq.presets[eq.preset]] ?? eq.presets[eq.preset]}
    <div class="group pickers">
      <button class="group-row" id="open-profiles" onclick={(e) => openPicker("profiles", e.currentTarget)}><Icon name="sine-wave" /><span class="words">{W.eq.profiles}</span><Icon name="nav-arrow-right" /></button>
    </div>
    {#if eq.bypass}<p class="bypass">{W.eq.bypass[eq.bypass] ?? ""}</p>{/if}
    <div class="group plate">
      <div class="chips-line wrap">
        <div class="chips-line eq-modes" use:underline={eq.graphic}>
          <button class="chip" class:on={eq.graphic} aria-pressed={eq.graphic} onclick={() => !eq!.graphic && ((chosen = -1), void set("eqMode", "GRAPHIC"))}>{W.eq.graphic}</button>
          <button class="chip" class:on={!eq.graphic} aria-pressed={!eq.graphic} onclick={() => eq!.graphic && ((chosen = -1), void set("eqMode", "PARAMETRIC"))}>{W.eq.parametric}</button>
        </div>
        <button class="reset" onclick={() => void reset()}>{W.eq.reset}</button>
        {#if eq.graphic}
          <div class="chips-line layouts" use:underline={eq.count}>
            {#each eq.layouts as n (n)}
              <button class="chip" class:on={eq.count === n} aria-pressed={eq.count === n} onclick={() => eq!.count !== n && ((chosen = -1), void set("eqLayout", String(n)))}>{W.eq.bands(n)}</button>
            {/each}
          </div>
        {/if}
      </div>
      <div class="preset-row">
        <button class="preset" aria-haspopup="menu" aria-label={W.eq.presets + ", " + preset} title={preset} onclick={choosePreset}>
          <span>{W.eq.presets}</span>
          <span class="clip">{preset}</span>
          <Icon name="nav-arrow-down" />
        </button>
        <button class="glyph quiet" id="open-headphones" title={W.eq.headphones} aria-label={W.eq.headphones} onclick={(e) => openPicker("headphones", e.currentTarget)}><Icon name="headset" /></button>
        <button class="glyph quiet" id="open-paste" title={W.eq.pasteTitle} aria-label={W.eq.pasteTitle} onclick={(e) => openPaste(e.currentTarget)}><Icon name="copy" /></button>
      </div>
      <div class="curve" bind:clientWidth={w}>
        {#if w}
          <svg width={w} height={h} class:off={!eq.on} class:adds={eq.on && !eq.graphic} onpointerdown={down} onpointermove={move} onpointerup={up} onpointercancel={up} role="application" aria-label={W.equalizer}>
            {#each [-12, -6, 0, 6, 12] as d (d)}<line class="grid" class:zero={d === 0} x1={inset} x2={inset + across} y1={yOf(d)} y2={yOf(d)} />{/each}
            <text class="scale" x={inset + 2} y={yOf(12) + 12}>+12</text>
            <text class="scale" x={inset + 2} y={yOf(-12) - 4}>−12</text>
            {#each [{ f: 100, name: "100" }, { f: 1000, name: "1k" }, { f: 10000, name: "10k" }] as g (g.f)}
              {@const x = xOf(Math.log10(g.f / 20) / 3)}
              <line class="grid" x1={x} x2={x} y1="0" y2={h} />
              <text class="scale" x={x + 4} y={h - 6}>{g.name}</text>
            {/each}
            {#each eq.each as e, i (i)}<path class="shape" class:lit={i === chosen && eq.on} d={trace(e, true)} />{/each}
            <path class="area" d={trace(eq.curve, true)} />
            <path class="line" d={trace(eq.curve, false)} />
            {#if held >= 0 && held < eq.bands.length}<line class="held" x1={xOf(eq.bands[held].x)} x2={xOf(eq.bands[held].x)} y1="0" y2={h} />{/if}
            {#each eq.bands as b, i (i)}
              <g data-band={i} class="point" class:lit={eq.on && (i === chosen || i === held)} class:upright={eq.graphic}>
                <circle class="reach" cx={xOf(b.x)} cy={yOf(b.db)} r="14" />
                <circle class="dot" cx={xOf(b.x)} cy={yOf(b.db)} r={eq.on && (i === chosen || i === held) ? 8 : 6} />
              </g>
            {/each}
          </svg>
          {#if held >= 0 && held < eq.bands.length}
            {@const b = eq.bands[held]}
            <div class="bubble" style:left="{Math.max(4, Math.min(w - 130, xOf(b.x) - 55))}px">{b.freq} Hz&ensp;{b.usesGain ? W.eq.db(b.value) : W.eq.kinds[b.kind]}</div>
          {/if}
        {/if}
      </div>
      {#if eq.on}
        <div class="band" class:graphic={eq.graphic}>
          {#if band && eq.graphic}
            <div class="editor">
              <div class="tools">
                {@render navigator(band.freq, eq.bands.length)}
                <span class="fill"></span>
                <button class="glyph quiet" aria-label={W.eq.lower} onclick={() => place(chosen, band.x, band.gain - 0.5)}><Icon name="minus-circle" /></button>
                <button class="glyph quiet" aria-label={W.eq.raise} onclick={() => place(chosen, band.x, band.gain + 0.5)}><Icon name="plus-circle" /></button>
              </div>
              {@render level(W.eq.gain, band.value, band.gain, eq.ranges.gain, 0.5, (v) => place(chosen, band.x, v), "gain")}
            </div>
          {:else if band}
            {@const width = band.kind === 8 || band.kind === 9 ? W.eq.slope : W.eq.q}
            <div class="editor">
              <div class="tools">
                {@render navigator(band.freq, eq.bands.length)}
                <span class="fill"></span>
                <button class="glyph quiet" aria-label={W.eq.remove} title={W.eq.remove} onclick={() => { const i = chosen; chosen = -1; void send(() => ask<string>("eq_tool", "remove", i)); }}><Icon name="trash" /></button>
              </div>
              <button class="group-row" onclick={chooseKind}>
                <span class="words">{W.eq.filterType}</span><span class="selection">{W.eq.kinds[band.kind]}</span><Icon name="nav-arrow-down" />
              </button>
              <button class="group-row" onclick={chooseChannel}>
                <span class="words">{W.eq.channel}</span><span class="selection">{W.eq.channels[band.channel]}</span><Icon name="nav-arrow-down" />
              </button>
              {@render level(W.eq.frequency, band.freq, band.x, [0, 1], 0.001, (v) => place(chosen, v, band.gain), "freq")}
              {#if band.usesGain}{@render level(W.eq.gain, band.value, band.gain, eq.ranges.gain, 0.5, (v) => place(chosen, band.x, v), "gain")}{/if}
              {@render level(width, band.shape, band.q, eq.ranges.q, 0.01, (v) => place(chosen, band.x, band.gain, v), "q")}
            </div>
          {:else}
            <div class="tools">
              <p class="hint">{eq.graphic ? W.eq.hintGraphic : eq.bands.length ? W.eq.hintParametric : W.eq.hintEmpty}</p>
              {#if !eq.graphic}<button class="chip list-action" onclick={addBand}><Icon name="plus" />{W.eq.addBand}</button>{/if}
            </div>
          {/if}
        </div>
      {/if}
    </div>

    <div class="group-label">{W.eq.output}</div>
    <div class="group plate">
      <label class="group-row">
        <span class="words">{W.eq.preampAuto}</span>
        {#if eq.auto}<span class="value">{W.eq.db(eq.preamp.toFixed(1))}</span>{/if}
        <input type="checkbox" class="switch" aria-label={W.eq.preampAuto} checked={eq.auto} onchange={(e) => void set("eqPreampDb", e.currentTarget.checked ? "auto" : String(eq!.preamp))} />
      </label>
      {#if !eq.auto}{@render level(W.eq.preamp, W.eq.db(eq.preamp.toFixed(1)), eq.preamp, eq.ranges.preamp, 0.5, (v) => void set("eqPreampDb", String(v)))}{/if}
      {@render level(W.eq.balance, W.eq.balanceAt(eq.balance), eq.balance, eq.ranges.balance, 0.05, (v) => void set("balance", String(v)))}
      <label class="group-row"><span class="words">{W.eq.mono}</span><input type="checkbox" class="switch" aria-label={W.eq.mono} checked={eq.mono} onchange={(e) => void set("mono", e.currentTarget.checked ? "true" : "false")} /></label>
      <label class="group-row"><span class="words"><span>{W.eq.limiter}</span><span class="sub">{W.eq.limiterLine}</span></span><input type="checkbox" class="switch" aria-label={W.eq.limiter} checked={eq.limiter} onchange={(e) => void set("limiter", e.currentTarget.checked ? "true" : "false")} /></label>
      {#if eq.limiter}<div class="dependent">{@render level(W.eq.ceiling, W.eq.db(eq.ceiling.toFixed(1)), eq.ceiling, eq.ranges.limiter, 0.5, (v) => void set("limiterThresholdDb", String(v)))}</div>{/if}
    </div>

    {#if picker}
      <dialog class="card picker" bind:this={dialog} onclose={closePicker} aria-labelledby="picker-title" closedby="any">
        <div class="picker-head">
          <h2 id="picker-title">{picker === "headphones" ? W.eq.headphones : W.eq.profiles}</h2>
          <button class="glyph quiet" aria-label={W.close} title={W.close} onclick={() => dialog?.close()}><Icon name="xmark" /></button>
        </div>
        {#if picker === "headphones"}
          <div class="picker-list" id="headphones">
            {#if !extras.headphones}
              <button class="chip list-action download" disabled={fetching} onclick={() => void download()}><Icon name="download" />{fetching ? W.eq.autoeqDownloading : W.eq.autoeqDownload}</button>
            {:else}
              <label class="field search-field"><Icon name="search" /><input type="search" bind:this={searchField} placeholder={W.eq.autoeqSearch(extras.headphones)} aria-label={W.eq.autoeqSearch(extras.headphones)} bind:value={query}
                onkeydown={(e) => {
                  if (e.key === "Escape") {
                    e.preventDefault();
                    dialog?.close();
                  }
                }} /></label>
            {/if}
            {#if note}<p class="note" role="status">{note}</p>{/if}
            {#if !note && !fetching && query === searched && !found.tooShort && !found.hits.length}
              <p class="empty">{W.nothingMatchesValues}</p>
            {/if}
            {#each found.hits as h, i (h.name + h.source + h.form + h.target + i)}
              <button class="line" disabled={fetching} onclick={() => void pick(h)}><span>{h.name}</span><span class="sub">{W.eq.autoeqCaption(h)}</span></button>
            {/each}
            {#if extras.headphones}<p class="credit">{W.eq.autoeqCredit}</p>{/if}
          </div>
        {:else}
          <div class="picker-list" id="sound-profiles">
            {#if note}<p class="note" role="alert">{note}</p>{/if}
            {#if !extras.profiles.length && !naming}<p class="empty">{W.eq.profilesNone}</p>{/if}
            {#each extras.profiles as p, ki (keyAt(extras.profiles, ki, (p) => p.name))}
              <div class="profile">
                <button class="line" onclick={() => void applyProfile(p.name)}><span>{p.name}</span>{#if p.outputs.length}<span class="sub">{W.eq.profileUse(p.outputs)}</span>{/if}</button>
                <button class="glyph quiet" aria-label={W.eq.removeProfile(p.name)} title={W.eq.removeProfile(p.name)} onclick={() => void removeProfile(p)}><Icon name="trash" /></button>
              </div>
            {/each}
            {#if naming}
              <form class="save" onsubmit={(e) => (e.preventDefault(), void saveProfile())}>
                <input class="field" placeholder={W.librarySorts.name} aria-label={W.eq.saveAs} bind:this={nameField} bind:value={profileName} />
                <button class="chip" disabled={savingProfile || !profileName.trim()}>{W.eq.save}</button>
              </form>
            {:else}
              <button class="chip list-action save-as" onclick={() => naming = true}><Icon name="plus" />{W.eq.saveAs}</button>
            {/if}
          </div>
        {/if}
      </dialog>
    {/if}
    {#if pasting}
      <EqPaste pasted={(page) => { eq = JSON.parse(page); chosen = -1; closePaste(); }} close={closePaste} />
    {/if}
  {/if}
</Page>
</div>

<!-- A band's value at its row's end, typed: Enter or leaving it hands it to the core, Escape puts it back. -->
{#snippet number(name: string, shown: string, key: "freq" | "gain" | "q")}
  <label class="typed">
    {#key typedRev}
      <input
        value={shown}
        inputmode="decimal"
        enterkeyhint="done"
        spellcheck="false"
        autocomplete="off"
        disabled={!eq?.on}
        aria-label={name}
        onfocus={(e) => e.currentTarget.select()}
        onkeydown={(e) => {
          if (e.key === "Enter") e.currentTarget.blur();
          else if (e.key === "Escape") {
            e.currentTarget.value = shown;
            e.currentTarget.blur();
          }
        }}
        onchange={(e) => void typed(key, e.currentTarget.value)}
      />
    {/key}
    {#if key !== "q"}<span class="unit">{key === "freq" ? "Hz" : "dB"}</span>{/if}
  </label>
{/snippet}

<!-- A value's row: its name, a slider, and its value at the end (typed there, for a band's `key`). -->
{#snippet level(name: string, shown: string, value: number, range: [number, number], by: number, moved: (v: number) => void, key?: "freq" | "gain" | "q")}
  <div class="level">
    <span class="name">{name}</span>
    <input
      class="range"
      type="range"
      min={range[0]}
      max={range[1]}
      step={by}
      {value}
      style:--v="{((value - range[0]) / (range[1] - range[0] || 1)) * 100}%"
      aria-label={name}
      oninput={(e) => moved(Number(e.currentTarget.value))}
    />
    {#if key}{@render number(name, shown, key)}{:else}<span class="value">{shown}</span>{/if}
  </div>
{/snippet}

<style>
  .plate {
    container-type: inline-size;
    margin: 0 -4px;
    padding: 14px;
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
  .plate .group-row {
    padding-inline: 0;
  }
  .plate .group-row::after {
    inset-inline: 0;
  }
  .editor .group-row .words {
    flex: none;
    max-width: 42%;
  }
  .editor .selection {
    flex: 1;
    min-width: 0;
    color: var(--ink2);
    font-size: 14px;
    text-align: end;
    overflow-wrap: anywhere;
    text-wrap: balance;
  }
  .editor .group-row > :global(.icon) {
    flex: none;
  }
  .preset-row {
    display: flex;
    align-items: center;
    gap: 6px;
  }
  .preset, #open-headphones, #open-paste {
    height: 40px;
    background: var(--hover);
    border-radius: 12px;
    color: var(--ink);
  }
  .preset {
    display: flex;
    align-items: center;
    gap: 8px;
    flex: 1;
    min-width: 0;
    padding-inline: 12px;
    font-weight: 500;
  }
  .preset span:first-child {
    color: var(--ink2);
    margin-inline-end: auto;
  }
  .preset :global(.icon) {
    width: 16px;
    height: 16px;
    flex: none;
    color: var(--ink2);
  }
  #open-headphones, #open-paste {
    width: 40px;
    flex: none;
  }
  .preset:hover, #open-headphones:hover, #open-paste:hover {
    background: var(--line);
  }
  .chips-line {
    display: flex;
    align-items: center;
    gap: 6px;
    overflow-x: auto;
  }
  .chips-line.wrap {
    flex-wrap: wrap;
  }
  .reset {
    margin-inline-start: auto;
    padding: 8px var(--chip-inset, 14px);
    font-weight: 600;
  }
  .layouts {
    width: 100%;
  }
  .plate .chip {
    border: 0;
  }
  @container (max-width: 555px) {
    .layouts {
      justify-content: space-between;
      gap: 2px;
    }
    .plate .chip, .plate .reset {
      --chip-inset: 5px;
    }
  }
  @container (max-width: 320px) {
    .plate .chips-line.wrap {
      column-gap: 8px;
    }
    .plate .chip, .plate .reset {
      --chip-inset: 3px;
      font-size: 13px;
    }
    .plate .group-row {
      gap: 8px;
    }
  }
  @container (max-width: 285px) {
    .plate .chip, .plate .reset {
      --chip-inset: 2px;
      font-size: 12px;
    }
    .preset span:first-child {
      display: none;
    }
    .preset .clip {
      margin-inline-end: auto;
    }
  }
  .fill {
    flex: 1;
  }
  .curve {
    position: relative;
    height: 240px;
    border-radius: 10px;
    background: color-mix(in srgb, var(--ink) 5%, transparent);
    overflow: hidden;
  }
  svg {
    display: block;
    touch-action: none;
    user-select: none;
  }
  svg.adds {
    cursor: crosshair;
  }
  .grid {
    stroke: var(--hair);
    stroke-opacity: 0.35;
    stroke-width: 1;
  }
  .grid.zero {
    stroke-opacity: 0.8;
  }
  .scale {
    fill: var(--ink2);
    font-size: 10px;
  }
  .shape {
    fill: color-mix(in srgb, var(--ink) 4%, transparent);
    stroke: color-mix(in srgb, var(--ink) 12%, transparent);
  }
  .shape.lit {
    fill: color-mix(in srgb, var(--accent) 22%, transparent);
    stroke: color-mix(in srgb, var(--accent) 60%, transparent);
  }
  .area {
    fill: color-mix(in srgb, var(--accent) 10%, transparent);
  }
  .line {
    fill: none;
    stroke: var(--accent);
    stroke-width: 2;
    stroke-linecap: round;
    stroke-linejoin: round;
  }
  .off .line {
    stroke: var(--ink2);
  }
  .off .area {
    fill: color-mix(in srgb, var(--ink2) 10%, transparent);
  }
  .held {
    stroke: var(--accent);
    stroke-opacity: 0.5;
  }
  .point {
    cursor: move;
  }
  .point.upright {
    cursor: ns-resize;
  }
  .off .point {
    cursor: default;
  }
  .reach {
    fill: transparent;
  }
  .dot {
    fill: var(--ink);
    stroke: color-mix(in srgb, var(--ink) 5%, var(--surface));
    stroke-width: 2;
  }
  .off .dot {
    fill: var(--ink2);
  }
  .point:hover .dot {
    r: 7;
  }
  .point.lit .dot {
    fill: var(--accent);
  }
  .bubble {
    position: absolute;
    top: 6px;
    min-width: 110px;
    padding: 4px 8px;
    border-radius: 999px;
    background: var(--surface);
    border: var(--hairline) solid var(--hair);
    font-size: 11px;
    text-align: center;
    pointer-events: none;
  }
  .hint,
  .bypass {
    margin: 0;
    font-size: 12px;
    color: var(--ink2);
  }
  .hint {
    flex: 1;
  }
  /* Room for a graphic band's controls so choosing one, or none, doesn't jump the output card below. */
  .band.graphic {
    min-height: 92px;
  }
  .dependent {
    padding-inline-start: 16px;
  }
  .bypass {
    padding: 10px 12px;
    border-radius: 10px;
    background: color-mix(in srgb, var(--accent) 15%, transparent);
    color: var(--ink);
    margin-bottom: 12px;
  }
  .editor {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .tools {
    display: flex;
    align-items: center;
    gap: 6px;
  }
  .typed {
    display: flex;
    align-items: center;
    gap: 5px;
    padding: 7px 10px;
    border-radius: 8px;
    background: var(--page);
    border: var(--hairline) solid var(--hair);
    cursor: text;
  }
  .typed .unit {
    font-size: 12px;
    color: var(--ink2);
  }
  .typed:focus-within {
    border-color: var(--accent);
  }
  .typed input {
    font: 500 13px/20px var(--font);
    font-variant-numeric: tabular-nums;
    text-align: right;
    height: 20px;
    color: var(--ink);
    background: none;
    border: 0;
    padding: 0;
    outline: none;
    width: 100%;
    min-width: 0;
  }
  .level {
    display: grid;
    grid-template-columns: minmax(112px, 22%) minmax(0, 1fr) 94px;
    align-items: center;
    gap: 12px;
    min-height: 32px;
  }
  @container (max-width: 380px) {
    .band.graphic {
      min-height: 124px;
    }
    .level {
      grid-template-columns: minmax(0, 1fr) 94px;
      gap: 4px 10px;
    }
    .level .range {
      grid-column: 1 / -1;
      grid-row: 2;
    }
  }
  .level .value {
    text-align: right;
    font-size: 12px;
    color: var(--ink2);
  }
  .level .range {
    width: 100%;
    min-width: 0;
  }
  /* A curve found or a profile: its name over a quiet line; hovered, a step of ink. */
  .line {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    width: 100%;
    min-width: 0;
    overflow-wrap: anywhere;
    padding: 10px 8px;
    border-radius: 8px;
    text-align: left;
    font-size: 13px;
  }
  .line:hover:enabled {
    background: var(--hover);
  }
  .line:active:enabled {
    background: var(--press);
  }
  .line .sub {
    font-size: 11px;
  }
  .note {
    margin: 0;
    font-size: 12px;
    color: var(--accent);
  }
  .credit {
    margin: 0;
    font-size: 11px;
    color: color-mix(in srgb, var(--ink) 45%, transparent);
  }
  .pickers {
    margin: 0 -4px 12px;
  }
  .picker-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
  }
  .picker-list {
    overflow-y: auto;
    display: flex;
    flex-direction: column;
    padding-bottom: 10px;
    gap: 8px;
  }
  .picker-list > * {
    flex-shrink: 0;
  }
  .picker-list .search-field {
    position: sticky;
    top: 0;
    z-index: 1;
    background: var(--surface);
  }
  .picker-list .note, .picker-head h2 {
    overflow-wrap: anywhere;
  }
  .save-as, .download {
    align-self: center;
    max-width: 100%;
    height: auto;
    min-height: 40px;
    white-space: normal;
    gap: 8px;
  }
  .profile {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .profile .glyph {
    width: 40px;
    height: 40px;
    flex: none;
  }
  .profile .glyph :global(.icon) {
    width: 18px;
    height: 18px;
  }
  .save {
    display: flex;
    gap: 8px;
    align-items: center;
  }
  .save .chip {
    flex: none;
    width: auto;
  }
  .save .field {
    flex: 1;
    min-width: 0;
  }
  .column {
    display: contents;
    --column: 760px;
  }
</style>
