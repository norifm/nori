<script lang="ts">
  import type { Snippet } from "svelte";
  import Icon from "./Icon.svelte";

  let { icon, title, sub = "", lit = false, onclick, end, ...rest }: { icon: string; title: string; sub?: string; lit?: boolean; onclick?: (event: MouseEvent) => void; end?: Snippet; [k: string]: unknown } = $props();
</script>

<button class="panel-row" class:lit aria-pressed={rest["data-device"] !== undefined ? lit : undefined} {onclick} {...rest}>
  <span class="disc"><Icon name={icon} /></span>
  <span class="words"><span class="title clip">{title}</span>{#if sub}<span class="sub clip">{sub}</span>{/if}</span>
  {#if end}{@render end()}{:else if lit}<Icon name="check" />{/if}
</button>

<style>
  .panel-row {
    display: flex;
    align-items: center;
    gap: 10px;
    width: 100%;
    min-height: 48px;
    padding: 0 8px;
    border-radius: 10px;
    text-align: left;
  }
  .panel-row:hover {
    background: var(--hover);
  }
  .panel-row:active {
    background: var(--press);
  }
  .disc {
    display: grid;
    place-items: center;
    width: 24px;
    flex: none;
  }
  .panel-row.lit {
    background: color-mix(in srgb, var(--accent) 10%, transparent);
    color: var(--accent);
  }
  .panel-row:disabled { opacity: 0.55; }
  @media (max-width: 999px) { .panel-row { min-height: 54px; } }
  .disc :global(.icon) {
    width: 18px;
    height: 18px;
  }
  .words {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
  }
  .title {
    font-size: 13px;
    font-weight: 600;
  }
  .lit .title {
    color: var(--accent);
  }
  .sub {
    font-size: 11px;
    color: var(--ink2);
  }
  .panel-row > :global(.icon) {
    width: 18px;
    height: 18px;
    color: var(--accent);
  }
</style>
