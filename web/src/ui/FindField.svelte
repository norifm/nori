<script lang="ts">
  import Icon from "./Icon.svelte";

  let { value = $bindable(""), label, input = $bindable(), close }: {
    value?: string;
    label: string;
    input?: HTMLInputElement;
    close?: () => void;
  } = $props();
</script>

<label class="field search-field find" class:expanded={!!close}>
  <Icon name="search" />
  <input type="search" bind:this={input} placeholder={label} aria-label={label} bind:value
    onkeydown={(e) => {
      if (close && e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        close();
      }
    }} />
</label>

<style>
  .find {
    width: 226px;
    max-width: 100%;
    flex: none;
  }
  /* The desktop's: a capsule, its words 32 px in. */
  @media (min-width: 720px) {
    .find {
      border-radius: 17px;
    }
  }
  .find.expanded {
    flex: 1;
    min-width: 0;
  }
</style>
