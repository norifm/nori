<script lang="ts">
  // Adding a profile, on the shell's dialog card: first the provider, as Android's choice lists them (a
  // provider plugin can't run here); a server's form asks its address, user and password, signs in and
  // opens it (`login`); local files ask for a folder, add it and read it (state/folder). A new group, after
  // them, asks only its name.
  import { ask } from "../rpc";
  import { folder, pick } from "../state/folder.svelte";
  import { W } from "../words";
  import QuickConnect from "./QuickConnect.svelte";
  import Icon from "./Icon.svelte";

  /** The hosted entry only offers servers. Profiles in Settings still offer all providers and groups. */
  let { close, added, grouped, signIn = false }: { close: () => void; added: () => void; grouped?: () => void; signIn?: boolean } = $props();
  let dialog = $state<HTMLDialogElement>();
  $effect(() => dialog?.showModal());
  /** The provider chosen, or a new group; null on the choice. */
  let kind = $state<"subsonic" | "jellyfin" | "group" | null>(null);
  let groupName = $state("");
  let url = $state("");
  let user = $state("");
  let password = $state("");
  let busy = $state(false);
  let failed = $state("");
  let quick = $state(false);
  const ready = $derived(!!url.trim() && (!!user.trim() || (kind === "jellyfin" && !password)));

  async function add(e: SubmitEvent) {
    e.preventDefault();
    if (!ready || busy) return;
    if (kind === "jellyfin" && !user.trim()) return void (quick = true);
    busy = true;
    failed = "";
    try {
      const addr = url.trim().replace(/\/$/, "");
      await ask("login", addr, user.trim(), password, kind);
      added();
    } catch (err) {
      failed = W.signInFailed(err);
    }
    busy = false;
  }

  function back() {
    kind = null;
    failed = url = user = password = "";
  }

  /** An empty group named as typed, after the profiles; profiles join it by being dragged onto it. */
  async function group(e: SubmitEvent) {
    e.preventDefault();
    if (!groupName.trim() || busy) return;
    busy = true;
    try {
      await ask("group_new", groupName.trim());
      grouped?.();
    } catch (err) {
      failed = String((err as Error).message ?? err);
    }
    busy = false;
  }

  async function local() {
    const picked = await pick();
    if (!picked) return;
    busy = true;
    try {
      await folder.add(picked);
      added();
    } catch (err) {
      failed = String((err as Error).message ?? err);
    }
    busy = false;
  }
</script>

<dialog class="menu card" class:signin={signIn} aria-label={signIn ? W.serverSignIn : undefined} id="add-profile" bind:this={dialog} onclose={close}>
  {#if kind === null}
    <div class="body">
      <h2>{signIn ? W.serverSignIn : W.providerChoose}</h2>
      <div class="group">
        <button class="group-row" data-kind="subsonic" onclick={() => (kind = "subsonic")}>
          <Icon name="subsonic" /><span class="words"><span>{W.subsonic}</span><span class="sub">{W.subsonicAbout}</span></span><Icon name="nav-arrow-right" />
        </button>
        <button class="group-row" data-kind="jellyfin" onclick={() => (kind = "jellyfin")}>
          <Icon name="jellyfin" /><span class="words"><span>{W.jellyfin}</span><span class="sub">{W.jellyfinAbout}</span></span><Icon name="nav-arrow-right" />
        </button>
        {#if !signIn}<button class="group-row" data-kind="local" disabled={busy} onclick={() => void local()}>
          <Icon name="folder" /><span class="words"><span>{W.local}</span><span class="sub">{busy ? W.readingFolder : W.localAbout}</span></span><Icon name="nav-arrow-right" />
        </button>{/if}
      </div>
      {#if grouped}<div class="group">
        <button class="group-row" data-kind="group" onclick={() => (kind = "group")}>
          <Icon name="community" /><span class="words"><span>{W.newGroup}</span><span class="sub">{W.newGroupAbout}</span></span><Icon name="nav-arrow-right" />
        </button>
      </div>{/if}
      {#if failed}<p class="error">{failed}</p>{/if}
      <div class="end"><button type="button" class="text-action" onclick={close}>{W.cancel}</button></div>
    </div>
  {:else if kind === "group"}
    <form class="body" onsubmit={group}>
      <h2>{W.newGroup}</h2>
      <input class="field" bind:value={groupName} aria-label={W.newGroup} placeholder={W.groupNameExample} data-field="group-name" />
      <p class="how">{W.newGroupHow}</p>
      {#if failed}<p class="error">{failed}</p>{/if}
      <div class="end">
        <button type="button" class="text-action" onclick={back}>{W.back}</button>
        <button class="text-action" id="add-group-create" disabled={busy || !groupName.trim()}>{W.createGroup}</button>
      </div>
    </form>
  {:else if quick}
    <div class="body"><QuickConnect url={url.trim().replace(/\/$/, "")} done={added} back={() => (quick = false)} /></div>
  {:else}
    <form class="body" onsubmit={add}>
      <h2>{W.provider(kind)}</h2>
      {#if kind === "jellyfin"}<p class="how">{W.jellyfinHint}</p>{/if}
      <input class="field" type="url" bind:value={url} aria-label={W.server} placeholder={W.serverUrlExample} autocomplete="url" data-field="url" />
      <input class="field" bind:value={user} aria-label={W.user} placeholder={W.user} autocomplete="username" data-field="user" />
      <input class="field" type="password" bind:value={password} aria-label={W.password} placeholder={W.password} autocomplete="current-password" data-field="password" />
      {#if failed}<p class="error">{failed}</p>{/if}
      <div class="end">
        <button type="button" class="text-action" onclick={back}>{W.back}</button>
        <button class="text-action" id="add-profile-add" disabled={busy || !ready}>{busy ? W.connecting : signIn ? W.welcomeSignIn : W.add}</button>
      </div>
    </form>
  {/if}
</dialog>

<style>
  dialog.signin {
    margin: auto;
  }
  dialog.signin::backdrop {
    -webkit-backdrop-filter: blur(12px);
    backdrop-filter: blur(12px);
  }
  .how {
    margin: 0 4px;
    color: var(--ink2);
    font-size: 13px;
    line-height: 17px;
  }
</style>
