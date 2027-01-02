<script lang="ts">
  import { keyAt } from "../state/keys";
  // Names on the page's paper, each opening what it names, as Android's rows: its count and an arrow at its
  // end, a hairline between them, raised under the pointer (Genres, Decades). The words start at the column's edge; the hover reaches
  // 8 px past it.
  import Icon from "./Icon.svelte";
  import { Near } from "./near.svelte";

  let { lines }: { lines: { key: string; href: string; name: string; count?: number; icon?: string }[] } = $props();
  const near = new Near(() => lines.length, "li[data-piece]", () => [], () => lines.map((l) => l.key));
</script>

<ul class="lines" use:near.watch>
  {#each near.pieces as p (p.gap ? `gap:${p.nth}` : keyAt(lines, p.at, (l) => l.key))}
    {#if p.gap}<li class="gap" aria-hidden="true" style:height={near.tall(p)}></li>{:else}
    {@const l = lines[p.at]}
    <li data-piece={p.at} aria-setsize={near.long ? lines.length : undefined} aria-posinset={near.long ? p.at + 1 : undefined}>
      <a href={l.href}>
        {#if l.icon}<Icon name={l.icon} />{/if}
        <span class="name clip">{l.name}</span>
        {#if l.count !== undefined}<span class="count">{l.count}</span>{/if}
        <Icon name="nav-arrow-right" />
      </a>
    </li>
    {/if}
  {/each}
</ul>

<style>
  .lines {
    list-style: none;
    margin: 0 -8px;
    padding: 0;
  }
  li {
    position: relative;
  }
  li:not(:last-child)::after {
    content: "";
    position: absolute;
    inset: auto 8px 0;
    height: 1px;
    background: var(--line);
    pointer-events: none;
  }
  a {
    display: flex;
    align-items: center;
    gap: 12px;
    height: 48px;
    padding: 0 8px;
    border-radius: 10px;
    color: var(--ink);
    text-decoration: none;
  }
  a:hover {
    background: var(--hover);
  }
  a:active {
    background: var(--press);
  }
  .name {
    flex: 1;
    min-width: 0;
    font-size: 15px;
  }
  .count {
    color: var(--ink2);
    font-size: 13px;
    font-variant-numeric: tabular-nums;
  }
  a :global(.icon) {
    width: 18px;
    height: 18px;
    color: var(--ink2);
  }
</style>
