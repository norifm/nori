<script lang="ts">
  // The keys (`?`), as the desktop's sheet lists them: its groups, each row's keys and what they do. Only the
  // single keys: the browser keeps its chords. What scrolls past its edges fades there, as the queue's does.
  import { shortcuts } from "../state/shortcuts.svelte";
  import { W } from "../words";

  const k = W.keys;
  const groups: [string, [string, string][]][] = [
    [k.controls, [["Space", k.play], ["n p", k.skip], ["← →", k.seek], ["Shift+← Shift+→", k.seekLong], ["+ −", k.volume], ["s", k.shuffle], ["r", k.repeat]]],
    [k.view, [["/", k.search], ["1 … 0", k.sections], ["[ ]", k.step], ["q", k.queue], ["l", k.lyrics], ["c", k.devices], ["F", k.nowPlaying], ["?", k.title]]],
    [k.list, [["↑ ↓ · j k", k.move], ["← →", k.grid], ["g G", k.ends], ["Enter", k.open], ["a A", k.queueIt], ["x X", k.playIt], ["f", k.star], ["m", k.menu], ["Esc", k.letGo]]],
  ];
  let dialog = $state<HTMLDialogElement>();
  $effect(() => dialog?.showModal());
</script>

<dialog class="card keys" id="keys" bind:this={dialog} onclose={() => (shortcuts.open = false)}>
  <h2>{k.title}</h2>
  <div class="scroll">
    {#each groups as [title, rows] (title)}
      <h3>{title}</h3>
      <dl>
        {#each rows as [keys, words] (keys + words)}
          <dt>{words}</dt>
          <dd><kbd>{keys}</kbd></dd>
        {/each}
      </dl>
    {/each}
  </div>
  <div class="end">
    <!-- svelte-ignore a11y_autofocus -->
    <button type="button" class="text-action" autofocus onclick={() => (shortcuts.open = false)}>{W.done}</button>
  </div>
</dialog>

<style>
  .keys {
    width: min(520px, calc(100vw - 32px));
  }
  .scroll {
    overflow-y: auto;
    min-height: 0;
    margin: 0 calc(-1 * var(--pad-dialog));
    padding: 8px var(--pad-dialog) 24px;
    mask-image: linear-gradient(transparent, #000 16px, #000 calc(100% - 32px), transparent);
  }
  h3 {
    margin: 14px 0 6px;
    color: var(--ink2);
    font-size: 12px;
    font-weight: 600;
  }
  h3:first-child {
    margin-top: 0;
  }
  dl {
    display: grid;
    grid-template-columns: 1fr auto;
    margin: 0;
    border: var(--hairline) solid var(--hair);
    border-radius: 12px;
    padding: 0 12px;
  }
  dt,
  dd {
    margin: 0;
    padding: 9px 0;
    font-size: 14px;
  }
  dt:not(:nth-last-child(2)),
  dd:not(:last-child) {
    border-bottom: var(--hairline) solid var(--hair);
  }
  dd {
    padding-left: 16px;
    text-align: right;
  }
  kbd {
    font-family: inherit;
    color: var(--ink2);
    white-space: nowrap;
  }
</style>
