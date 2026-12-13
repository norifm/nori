<script lang="ts">
  // An icon from the sprite in index.html.
  let { name, inline = false }: { name: string; inline?: boolean } = $props();
</script>

<svg class="icon" class:inline aria-hidden="true"><use href="#i-{name}" /></svg>

<style>
  .icon.inline {
    display: inline-block;
    width: 1em;
    height: 1em;
    margin-inline-end: 4px;
    vertical-align: calc((1cap - 1em) / 2);
    color: var(--ink2);
  }
</style>
