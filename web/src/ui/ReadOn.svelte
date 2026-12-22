<script lang="ts">
  // The end of a list read in pages: comes it near sight, `list` reads the next. Looked at again after each
  // page, which may leave it in sight still (what Find keeps of a page can be a row or none).
  let { list }: { list: { readonly rows: unknown[] | undefined; readonly more: boolean; readOn: () => Promise<void> } } = $props();
  let end = $state<HTMLElement>();
  $effect(() => {
    void list.rows;
    if (!end || !list.more) return;
    const seen = new IntersectionObserver((e) => e.some((x) => x.isIntersecting) && void list.readOn(), { rootMargin: "800px" });
    seen.observe(end);
    return () => seen.disconnect();
  });
</script>

<div bind:this={end}></div>
