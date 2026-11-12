<script lang="ts">
  // Code and diff rows: line number, a +, − or ~ marker, then the text.
  import type { Line } from "../lib/diff";
  let { lines, label, framed = false }: { lines: Line[]; label: string; framed?: boolean } = $props();
  const mark = (k: Line["kind"]) => (k === "add" ? "+" : k === "del" ? "−" : "");
</script>

<!-- Code may scroll sideways, so keyboard users must be able to focus it (WCAG 2.1.1). -->
<!-- svelte-ignore a11y_no_noninteractive_tabindex -->
<div class="code" class:framed class:pad={!framed} role="region" aria-label={label} tabindex="0">
  {#each lines as l, i (i)}
    <div class="ln {l.kind === 'ctx' ? '' : l.kind}">
      <span>{l.n ?? ""}</span><span>{#if l.kind === "add"}<span class="vh">added</span>{:else if l.kind === "del"}<span class="vh">removed</span>{/if}<span aria-hidden="true">{mark(l.kind)}</span></span><span>{l.text}</span>
    </div>
  {/each}
</div>
