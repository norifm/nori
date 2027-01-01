<script lang="ts">
  // Supporting nori, as Android's page: the stamp book, a seal per payment in the accent of the season it was
  // paid in, five to a row; then what to give, which stays at the foot of the window whole while the book
  // scrolls under it: the amount (the offered ones as chips, then Other, typed), every month, the currency,
  // and Give, which opens Stripe's checkout page in a tab of its own, so the music here plays on. While a
  // monthly payment runs (or is set to stop), a row over them opens its sheet: its card and receipts on
  // Stripe's page, and stopping it, in Spring's rose, or keeping it going. What is chosen and what it comes to are the
  // core's (crates/web/src/support.rs); the words and the money as the browser writes it are here.
  // Back in this tab, the payment's seal is looked for. A seal that comes while the
  // page is open is thanked for: the page veiled, the seal stamped in the middle with the thanks under it, then
  // carried to its place in the book and pressed there. `tabbed`: in Settings' column beside its rail, which
  // gives it its title.
  import { unpack } from "../records";
  import { tick } from "svelte";
  import { ask } from "../rpc";
  import { route } from "../state/route.svelte";
  import { today, worn } from "../state/theme.svelte";
  import { W } from "../words";
  import Page from "../ui/Page.svelte";
  import Icon from "../ui/Icon.svelte";
  import { underline } from "../ui/underline";

  type Choice = { currency: string; digits: number; monthly: boolean; offered: number[]; pick: number; other: string; typed: { least?: number; most?: number } | null; amount: number | null };
  type Book = { seals: { season: number; tilt: number }[]; next: number; running: boolean; ends: number | null; currencies: string[]; first: Choice };
  const SEASONS = ["spring", "summer", "autumn", "winter"];
  const region = (navigator.language.split("-")[1] ?? "").toUpperCase();
  const zone = () => today()[2];

  let { tabbed = false }: { tabbed?: boolean } = $props();
  let book = $state<Book | null>(null);
  let failed = $state<string | undefined>();
  let choice = $state<Choice | null>(null);
  /** Seals the book had when last read: one more is thanked for as it comes. */
  let seen = -1;

  async function read() {
    const [month, day] = today();
    try {
      const b = unpack(await ask("support", month, day, zone(), region)) as Book | null;
      if (!b) return void (failed = W.supportFailed);
      const fresh = seen >= 0 && b.seals.length > seen ? b.seals.length - 1 : -1;
      seen = b.seals.length;
      book = b;
      choice ??= b.first;
      if (fresh >= 0) void thank(fresh);
    } catch (e) {
      failed = W.pageFailed(e);
    }
  }
  // A tab can become visible and receive focus together. Share the request across both events.
  let refreshing: Promise<unknown> | undefined;
  /** How many seals there were as the checkout tab opened, until its payment's comes or is no longer looked for. */
  let given = -1;
  /** Which look is the newest: one begun later, or the page or tab left, ends those before it. */
  let newest = 0;
  /**
   * Asks what was paid. A payment given in the other tab that has no seal yet is asked for again, a minute at
   * most (the core's `support_look_again_ms`): a bank can confirm one a little late.
   */
  async function look() {
    const mine = ++newest;
    if (document.visibilityState !== "visible") return;
    for (let again = 0; ; again++) {
      refreshing ??= ask("support_refresh").catch(() => {}).finally(() => { refreshing = undefined; });
      await refreshing;
      // If the tab was hidden mid-request, save the thanks for when the listener is back.
      if (mine !== newest) return;
      await read();
      if (mine !== newest) return;
      if (seen > given) given = -1;
      if (given < 0) return;
      const ms = await ask("support_look_again", again);
      if (ms == null) return void (given = -1);
      await wait(ms);
      if (mine !== newest) return;
    }
  }
  // What the settings keep first, then what the service says: a payment made away from the page (a month's,
  // another device's) is thanked for as it lands.
  $effect(() => {
    void route.visit;
    const mine = ++newest;
    void read().then(() => { if (mine === newest) void look(); });
    return () => void newest++;
  });
  // Back in this tab from the checkout page: what was paid there. Nothing is asked while it is hidden.
  $effect(() => {
    const turned = () => (document.visibilityState === "visible" ? void look() : void newest++);
    // Two windows side by side are both in sight: there, coming back is taking the focus.
    const focused = () => void look();
    document.addEventListener("visibilitychange", turned);
    addEventListener("focus", focused);
    return () => {
      document.removeEventListener("visibilitychange", turned);
      removeEventListener("focus", focused);
    };
  });

  async function choose(currency: string, monthly: boolean, pick: number, other: string) {
    choice = unpack(await ask("support_choice", currency, monthly, pick, other)) as Choice;
  }
  const pick = (i: number) => choice && void choose(choice.currency, choice.monthly, i, choice.other);
  const type = (text: string) => choice && void choose(choice.currency, choice.monthly, -1, text);

  /** `minor` units of the choice's currency as the browser writes money: "€10", "40 zł". */
  function money(minor: number, c: Choice) {
    const scale = 10 ** c.digits;
    const whole = minor % scale === 0;
    return new Intl.NumberFormat(undefined, { style: "currency", currency: c.currency, minimumFractionDigits: whole ? 0 : c.digits, maximumFractionDigits: whole ? 0 : c.digits }).format(minor / scale);
  }
  const plain = (minor: number, c: Choice) => new Intl.NumberFormat(undefined, { maximumFractionDigits: c.digits }).format(minor / 10 ** c.digits);
  const limit = $derived(choice?.typed?.least != null ? W.supportLeast(money(choice.typed.least, choice)) : choice?.typed?.most != null ? W.supportMost(money(choice.typed.most, choice)) : "");

  // Paying: whether the checkout page is being asked for, why it didn't open, and its address where the browser
  // opened no tab for it.
  let starting = $state(false);
  let said = $state("");
  let blocked = $state("");
  let linkNote = $state("");

  /** `page`'s address in a new tab, opened while the click still counts as the user's, or the browser blocks it. */
  async function open(page: () => Promise<string>) {
    said = blocked = linkNote = "";
    const tab = window.open("", "_blank");
    try {
      const url = await page();
      if (tab && !tab.closed) {
        tab.opener = null;
        tab.location.replace(url);
      } else blocked = url;
    } catch (e) {
      tab?.close();
      said = String(e).includes("currency") ? W.supportOtherCurrency : W.supportFailed;
    }
  }
  async function give() {
    const c = choice;
    const amount = c?.amount;
    if (!book || !c || !amount || starting) return;
    starting = true;
    await open(async () => {
      const url = await ask("support_start", c.currency, amount, c.monthly, zone());
      given = seen;
      return url;
    });
    starting = false;
    // A tab that opened beside this one leaves it in sight.
    if (given >= 0 && document.visibilityState === "visible") void look();
  }
  async function copyLink() {
    linkNote = await navigator.clipboard.writeText(blocked).then(() => W.linkCopied, () => W.copyLinkFailed);
  }
  // The thanks: which seal, and the one in the book left empty until it is carried there.
  let thanks = $state<{ season: number; tilt: number; index: number; still: boolean } | null>(null);
  let veiled = $state<HTMLDialogElement>();
  let skipped = false;
  const wait = (ms: number) => new Promise((done) => setTimeout(done, ms));
  const run = (el: Element | null | undefined, frames: Keyframe[], o: KeyframeAnimationOptions) =>
    el && !skipped ? el.animate(frames, { fill: "both", ...o }).finished.catch(() => {}) : Promise.resolve();

  async function thank(index: number) {
    if (!book || thanks) return;
    const still = document.documentElement.classList.contains("still") || matchMedia("(prefers-reduced-motion: reduce)").matches;
    thanks = { season: book.seals[index].season, tilt: book.seals[index].tilt, index, still };
    skipped = false;
    await tick();
    const d = veiled;
    if (!d) return;
    d.showModal();
    const [veil, big, words] = [".veil", ".big", ".thank"].map((c) => d.querySelector(c));
    const slot = document.querySelectorAll(".book .seal")[index] as SVGElement | undefined;
    if (still) {
      if (slot) await reveal(slot, true);
      await wait(1800);
      return land(false);
    }
    // The stamp comes down onto the page and presses it; then the thanks.
    void run(veil, [{ opacity: 0 }, { opacity: 1 }], { duration: 320, easing: "ease-out" });
    await run(big, [{ transform: "translateY(-32px) scale(1.6)", opacity: 0 }, { opacity: 1, offset: 0.6 }, { transform: "none", opacity: 1 }], { duration: 440, delay: 120, easing: "cubic-bezier(0.55, 0, 0.9, 0.45)" });
    void run(big, [{ transform: "none" }, { transform: "scale(1.05, 0.95)", offset: 0.35 }, { transform: "none" }], { duration: 220, easing: "ease-out", composite: "add" });
    await run(words, [{ transform: "translateY(10px)", opacity: 0 }, { transform: "none", opacity: 1 }], { duration: 420, delay: 140, easing: "ease-out" });
    // Meanwhile its place in the book glides into view under the veil.
    if (!skipped) await Promise.all([wait(1300), slot && reveal(slot)]);
    if (skipped || !slot || !big) return land(false);
    // The seal carried there: lifted a little, turned to the tilt it is printed at, set down and pressed, all
    // on the carried seal, so the book's takes over at rest.
    const to = slot.getBoundingClientRect();
    const from = big.getBoundingClientRect();
    const dx = to.left + to.width / 2 - (from.left + from.width / 2);
    const dy = to.top + to.height / 2 - (from.top + from.height / 2);
    const k = to.width / from.width;
    const tilt = thanks?.tilt ?? 0;
    void run(words, [{ opacity: 1 }, { opacity: 0 }], { duration: 220, easing: "ease-in" });
    void run(veil, [{ opacity: 1 }, { opacity: 0 }], { duration: 640, delay: 180, easing: "ease-in-out" });
    const pose = (x: number, y: number, deg: number, sx: number, sy = sx) => `translate(${x}px, ${y}px) rotate(${deg}deg) scale(${sx}, ${sy})`;
    await run(
      big,
      [
        { offset: 0, transform: pose(0, 0, 0, 1), easing: "cubic-bezier(0.45, 0, 0.55, 1)" },
        { offset: 0.42, transform: pose(dx * 0.35, dy * 0.35 - 36, tilt / 2, (1 + k) / 2 + 0.06), easing: "cubic-bezier(0.45, 0, 0.25, 1)" },
        { offset: 0.8, transform: pose(dx, dy, tilt, k), easing: "cubic-bezier(0.3, 0, 0.5, 1)" },
        { offset: 0.89, transform: pose(dx, dy, tilt, k * 1.06, k * 0.93), easing: "cubic-bezier(0.4, 0, 0.3, 1)" },
        { offset: 1, transform: pose(dx, dy, tilt, k) },
      ],
      { duration: 980 },
    );
    land(!skipped);
  }
  /** Scrolls the page until `slot` stands clear of the top bar and of what to give, eased over 600 ms. */
  function reveal(slot: Element, instant = false): Promise<void> {
    const main = document.getElementById("main");
    const room = document.querySelector(".book + .foot")?.getBoundingClientRect().top ?? innerHeight;
    const at = slot.getBoundingClientRect();
    if (!main || (at.top >= 80 && at.bottom <= room - 16)) return Promise.resolve();
    const [from, by, start] = [main.scrollTop, at.top - (room - at.height) / 2, performance.now()];
    if (instant) {
      main.scrollTop = from + by;
      return Promise.resolve();
    }
    return new Promise((done) => {
      const step = (now: number) => {
        const t = Math.min(1, (now - start) / 600);
        main.scrollTop = from + by * (1 - (1 - t) ** 3);
        if (t < 1 && !skipped) requestAnimationFrame(step);
        else done();
      };
      requestAnimationFrame(step);
    });
  }
  /** The seal in the empty place it was carried to, the next empty place appearing beside it; the veil gone. */
  async function land(carried: boolean) {
    const index = thanks?.index ?? -1;
    thanks = null;
    await tick();
    if (!carried) return;
    document.querySelectorAll(".book .seal")[index + 1]?.animate([{ transform: "scale(0.6)", opacity: 0 }, { transform: "none", opacity: 1 }], { duration: 320, delay: 60, fill: "backwards", easing: "cubic-bezier(0.2, 0.9, 0.3, 1.2)" });
  }
  /** A touch or Escape ends the thanks at once. */
  function skip() {
    skipped = true;
    veiled?.getAnimations({ subtree: true }).forEach((a) => a.finish());
  }

  // The monthly payment's sheet, and the months a payment just stopped paid for, thanked for in it.
  let seeing = $state(false);
  let monthlySheet = $state<HTMLDialogElement>();
  let thankedMonths = $state(0);
  let asking = $state(false);
  $effect(() => {
    if (seeing && monthlySheet && !monthlySheet.open) monthlySheet.showModal();
  });
  /** Unix seconds as the browser writes a day of the year: "December 20", or `short` "Dec 20" where room is tight. */
  const day = (s: number, short = false) => new Date(s * 1000).toLocaleDateString(navigator.language, { month: short ? "short" : "long", day: "numeric" });
  /** Stripe's page for the monthly payment's card and receipts. */
  async function card() {
    await open(() => ask("support_manage"));
    if (said || blocked) monthlySheet?.close();
  }
  /** Stops the monthly payment (`stop`) or keeps one set to stop going; the book then reads what changed. */
  async function monthly(stop: boolean) {
    if (asking) return;
    asking = true;
    try {
      if (stop) thankedMonths = await ask("support_stop");
      else {
        await ask("support_keep");
        thankedMonths = 0;
      }
      await read();
    } catch {
      said = W.supportFailed;
      monthlySheet?.close();
    } finally {
      asking = false;
    }
  }
</script>

{#snippet seal(season: number, tilt: number, kind: string)}
  {@const tile = worn.tiles[season]}
  <svg class="seal {kind}" viewBox="0 0 24 24" aria-hidden="true" style:color={tile?.accent ?? "var(--accent)"}>
    <g transform="rotate({tilt.toFixed(2)} 12 12)">
      <path fill="currentColor" fill-rule="evenodd" d="M5.5,2H18.5A3.5,3.5 0 0 1 22,5.5V18.5A3.5,3.5 0 0 1 18.5,22H5.5A3.5,3.5 0 0 1 2,18.5V5.5A3.5,3.5 0 0 1 5.5,2ZM5.85,3.75H18.15A2.1,2.1 0 0 1 20.25,5.85V18.15A2.1,2.1 0 0 1 18.15,20.25H5.85A2.1,2.1 0 0 1 3.75,18.15V5.85A2.1,2.1 0 0 1 5.85,3.75ZM5.95,4.35H18.05A1.6,1.6 0 0 1 19.65,5.95V18.05A1.6,1.6 0 0 1 18.05,19.65H5.95A1.6,1.6 0 0 1 4.35,18.05V5.95A1.6,1.6 0 0 1 5.95,4.35Z" />
      <use href="#i-kanji-{SEASONS[season]}" x="4.56" y="4.56" width="14.88" height="14.88" style:color="var(--page)" />
    </g>
  </svg>
{/snippet}

{#snippet blank(season: number)}
  <svg class="seal next" viewBox="0 0 24 24" aria-hidden="true">
    <path fill="none" stroke="currentColor" stroke-width="1.5" d="M6.5,3H17.5A3.5,3.5 0 0 1 21,6.5V17.5A3.5,3.5 0 0 1 17.5,21H6.5A3.5,3.5 0 0 1 3,17.5V6.5A3.5,3.5 0 0 1 6.5,3Z" />
    <use href="#i-kanji-{SEASONS[season]}" x="5.28" y="5.28" width="13.44" height="13.44" />
  </svg>
{/snippet}

{#if tabbed}
  {#if failed}<p class="said">{failed}</p>{:else}{@render content()}{/if}
{:else}
  <Page title={W.supportTitle} back narrow ready={!!book} error={failed}>{@render content()}</Page>
{/if}

{#snippet content()}
  <p class="line">{W.supportLine}</p>
  {#if book && choice}
    <div class="book">
      <!-- While the thanks plays, the seal it is for still has its empty place, which it is carried to. -->
      {#each book.seals as s, i (i)}{#if thanks?.index === i}{@render blank(s.season)}{:else}{@render seal(s.season, s.tilt, "")}{/if}{/each}
      {#if !thanks}{@render blank(book.next)}{/if}
    </div>
    <div class="foot">
      {#if book.running || book.ends}
        <div class="group">
          <button class="group-row" onclick={() => (seeing = true)}>
            <Icon name="calendar" />
            <span class="words"><span>{W.supportMonthly}</span></span>
            <span class="value">{book.ends ? W.supportEnds(day(book.ends, true)) : W.supportMonthlyOn}</span>
            <Icon name="nav-arrow-right" />
          </button>
        </div>
      {/if}
      <div class="group">
        <div class="group-row amount">
          <span class="words">{W.supportAmount}</span>
          <div class="choices" role="radiogroup" aria-label={W.supportAmount} use:underline={choice.pick}>
            {#each choice.offered as a, i (i)}
              <button class="chip" class:on={choice.pick === i} role="radio" aria-checked={choice.pick === i} onclick={() => pick(i)}><span>{plain(a, choice)}</span></button>
            {/each}
            <button class="chip" class:on={choice.pick === -1} role="radio" aria-checked={choice.pick === -1} onclick={() => pick(-1)}><span>{W.supportOther}</span></button>
          </div>
        </div>
        {#if choice.pick === -1}
          <label class="group-row other">
            <!-- svelte-ignore a11y_autofocus -->
            <input class="typed" inputmode="decimal" placeholder="0" autofocus aria-label={W.supportOther} value={choice.other} oninput={(e) => type(e.currentTarget.value)} />
            <span class="limit" class:shown={!!limit}>{limit}</span>
          </label>
        {/if}
        <label class="group-row">
          <span class="words">{W.supportEveryMonth}</span>
          <input type="checkbox" class="switch" aria-label={W.supportEveryMonth} checked={choice.monthly} onchange={(e) => choice && void choose(choice.currency, e.currentTarget.checked, choice.pick, choice.other)} />
        </label>
        <label class="group-row">
          <span class="words">{W.supportCurrency}</span>
          <select class="value" aria-label={W.supportCurrency} value={choice.currency} onchange={(e) => choice && void choose(e.currentTarget.value, choice.monthly, choice.pick, choice.other)}>
            {#each book.currencies as c (c)}<option value={c}>{W.currencyNames[c] ?? c}</option>{/each}
          </select>
        </label>
      </div>
      <button class="pill give" disabled={!choice.amount || starting} onclick={() => void give()}>
        {choice.amount ? W.supportGive(money(choice.amount, choice), choice.monthly) : W.supportChoose}
      </button>
      {#if said}<p class="said" role="status">{said}</p>{/if}
      {#if blocked}
        <p class="said" role="status">{W.signInBrowserFailed}</p>
        <div class="links">
          <a class="pill quiet" href={blocked} target="_blank" rel="noreferrer">{W.openInBrowser}</a>
          <button class="pill quiet" onclick={() => void copyLink()}>{linkNote || W.copyLink}</button>
        </div>
      {/if}
    </div>
  {/if}
{/snippet}

{#if thanks}
  {@const tile = worn.tiles[thanks.season]}
  <dialog class="thanks" class:still={thanks.still} bind:this={veiled} oncancel={(e) => (e.preventDefault(), skip())} onclick={skip} aria-label={W.supportThanks}>
    <div class="veil"></div>
    <div class="moment">
      <div class="stamp">
        {@render seal(thanks.season, 0, "big")}
      </div>
      <p class="thank">{W.supportThanks}</p>
    </div>
  </dialog>
{/if}

{#if seeing && book && (book.running || book.ends)}
  <dialog class="sheet monthly" bind:this={monthlySheet} onclose={() => (seeing = false)} onclick={(e) => e.target === monthlySheet && monthlySheet?.close()} aria-label={W.supportMonthly}>
    <span class="handle"></span>
    <div class="head">
      <span class="mark"><Icon name="calendar" /></span>
      <div>
        <h3>{W.supportMonthly}</h3>
        <p class="sub">{book.ends ? W.supportEnds(day(book.ends)) : W.supportEveryMonth}</p>
      </div>
    </div>
    {#if thankedMonths && book.ends}<p class="thanked">{W.supportThanksMonths(thankedMonths)}</p>{/if}
    <button class="pill quiet" onclick={() => void card()}><Icon name="credit-card" />{W.supportCard}</button>
    {#if book.ends}
      <button class="pill quiet" disabled={asking} onclick={() => void monthly(false)}><Icon name="refresh" />{W.supportKeep}</button>
    {:else}
      <button class="pill quiet stop" style:--stop={worn.tiles[0]?.accent} disabled={asking} onclick={() => void monthly(true)}><Icon name="prohibition" />{W.supportStop}</button>
    {/if}
  </dialog>
{/if}

<style>
  .line {
    margin: -6px 0 0;
    color: var(--ink2);
  }
  /* Five to a row on a phone; a wider window keeps the seals at most 72px and fits more in a row, so the
     book shows two rows above what to give. */
  .book {
    display: grid;
    grid-template-columns: repeat(auto-fill, min(72px, calc((100% - 56px) / 5)));
    gap: 14px;
    margin: 24px 0 0;
  }
  .seal {
    display: block;
    width: 100%;
    height: auto;
    aspect-ratio: 1;
  }
  .seal.next {
    color: var(--ink2);
  }
  /* The thanks: over everything, the page blurred under a veil of its paper. */
  .thanks {
    position: fixed;
    inset: 0;
    width: 100%;
    height: 100%;
    max-width: none;
    max-height: none;
    margin: 0;
    padding: 0;
    border: 0;
    background: none;
    overflow: visible;
    outline: none;
  }
  .thanks::backdrop {
    background: none;
  }
  .veil {
    position: absolute;
    inset: 0;
    background: color-mix(in srgb, var(--page) 70%, transparent);
    backdrop-filter: blur(18px);
    -webkit-backdrop-filter: blur(18px);
  }
  .moment {
    position: absolute;
    inset: 0;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: 10px;
    padding-bottom: 6vh;
  }
  /* The seal is drawn 2 of 24 inside its box: the box gives that back under it, so the gap is to the seal. */
  .stamp {
    position: relative;
    width: min(168px, 42vw);
    margin-bottom: calc(min(168px, 42vw) / -12);
  }
  .stamp .seal {
    will-change: transform;
  }
  /* With reduced motion all three parts are visible from the first frame. */
  .thanks:not(.still) .veil,
  .thanks:not(.still) .stamp .seal,
  .thanks:not(.still) .thank {
    opacity: 0;
  }
  .thank {
    margin: 0;
    font-family: var(--display);
    font-weight: 700;
    letter-spacing: -0.3px;
    font-size: 34px;
    /* Its line starts at the top of the capitals, so the gap above is to the letters. */
    line-height: 1;
    margin-top: -0.26em;
    /* A touch left of center: "Th" is heavy, "you" light, and centered it leaned right. */
    position: relative;
    left: -1.5px;
    color: var(--ink);
  }
  /* What to give stays at the window's foot over the book, which fades under it as it scrolls; the page's
     paper below it keeps the book from showing between it and the window's edge. */
  .foot {
    position: sticky;
    bottom: calc(var(--bar-h) + 8px);
    margin-top: 26px;
    padding-top: 28px;
    background: linear-gradient(to bottom, transparent, var(--page) 28px);
    display: flex;
    flex-direction: column;
    gap: 12px;
  }
  .foot::after {
    content: "";
    position: absolute;
    top: 100%;
    inset-inline: 0;
    height: calc(var(--bar-h) + 8px + env(safe-area-inset-bottom));
    background: var(--page);
  }
  .amount {
    flex-direction: column;
    align-items: stretch;
    gap: 10px;
    padding-block: 12px;
  }
  .choices {
    display: grid;
    grid-template-columns: repeat(6, 1fr);
    gap: 6px;
  }
  .choices .chip {
    justify-content: center;
    padding: 0;
  }
  .other {
    min-height: 60px;
  }
  .typed {
    flex: 1;
    min-width: 0;
    border: 0;
    background: none;
    color: var(--ink);
    font: 600 28px/1 inherit;
    letter-spacing: -0.01em;
    caret-color: var(--accent);
    outline: none;
  }
  .limit {
    color: var(--ink2);
    font-size: 13px;
    opacity: 0;
    transition: opacity 0.2s;
  }
  .limit.shown {
    opacity: 1;
  }
  .value {
    border: 0;
    background: none;
    color: var(--ink2);
    font: inherit;
    font-size: 15px;
    text-align: right;
  }
  .give {
    width: 100%;
    justify-content: center;
  }
  .give:disabled {
    opacity: 0.38;
  }
  .monthly {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .monthly .head {
    display: flex;
    align-items: center;
    gap: 12px;
    margin: 4px 4px 8px;
  }
  .monthly .mark {
    display: grid;
    place-items: center;
    width: 44px;
    height: 44px;
    border-radius: var(--r-tile);
    background: var(--veil);
  }
  .monthly .mark :global(.icon) {
    width: 22px;
    height: 22px;
  }
  .monthly h3 {
    margin: 0;
    font-size: 17px;
    font-weight: 600;
  }
  .monthly .sub {
    margin: 2px 0 0;
    font-size: 14px;
  }
  .thanked {
    margin: 0 4px 6px;
  }
  .monthly .pill {
    width: 100%;
    min-height: 50px;
  }
  .monthly .pill:disabled {
    opacity: 0.38;
  }
  /* Stopping is Spring's rose in every season: its words and a faint plate. */
  .monthly .stop {
    color: var(--stop);
    background: color-mix(in srgb, var(--stop) 12%, transparent);
  }
  .said {
    margin: 0;
    text-align: center;
    color: var(--ink2);
    font-size: 14px;
  }
  .links {
    display: flex;
    justify-content: center;
    gap: 8px;
  }
</style>
