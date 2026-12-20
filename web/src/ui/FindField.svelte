<script lang="ts">
  // The field narrowing a library list as it is typed.
  import Icon from "./Icon.svelte";

  let { value = $bindable(""), label }: { value?: string; label: string } = $props();
</script>

<label class="field search-field find"><Icon name="search" /><input type="search" placeholder={label} aria-label={label} bind:value /></label>

<style>
  .find {
    width: 226px;
    max-width: 100%;
    flex: none;
  }
</style>
