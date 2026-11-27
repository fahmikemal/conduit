<script lang="ts">
  // The foot of a long table: which rows are shown, how many per page, and the pages.
  // With `total` the pages are numbered; without it (a list read from the server a page at a
  // time, like the audit log) there is only newer and older, and `hasNext` says whether older
  // exists.
  import Icon from "./Icon.svelte";
  import Select from "./Select.svelte";
  import { count } from "../lib/format";
  import { PAGE_SIZES, pageList, pageSize, setPageSize } from "../lib/paging.svelte";

  let {
    page = $bindable(1),
    total = null,
    shown = 0,
    hasNext = false,
    noun = "rows",
    busy = false,
  }: {
    page?: number;
    /** Rows in the whole list; null when only the server knows. */
    total?: number | null;
    /** Rows on this page, when `total` is null. */
    shown?: number;
    hasNext?: boolean;
    noun?: string;
    busy?: boolean;
  } = $props();

  const size = $derived(pageSize.n);
  const pages = $derived(total === null ? null : Math.max(1, Math.ceil(total / size)));
  const from = $derived(total === 0 ? 0 : (page - 1) * size + 1);
  const to = $derived(total === null ? from + shown - 1 : Math.min(total, page * size));
  const canNext = $derived(pages === null ? hasNext : page < pages);
  // A short list keeps its foot out of the way: nothing to page and nothing to choose.
  const hidden = $derived(total !== null && total <= PAGE_SIZES[0]);
  const sizes = PAGE_SIZES.map((n) => ({ value: String(n), label: String(n) }));

  // A list that shrank (a filter, a removed row) never leaves the page past its end.
  $effect(() => {
    if (pages !== null && page > pages) page = pages;
  });

  function go(p: number): void {
    if (busy) return;
    page = Math.max(1, pages === null ? p : Math.min(p, pages));
  }
</script>

{#if !hidden}
  <nav class="box-f pager" aria-label="Pages of {noun}">
    <span class="range small muted" aria-live="polite">
      {#if total === null}
        {noun.charAt(0).toUpperCase() + noun.slice(1)} {count(from)}–{count(Math.max(from, to))}
      {:else}
        {count(from)}–{count(to)} of {count(total)} {noun}
      {/if}
    </span>
    <span class="per small muted">
      Rows
      <Select value={String(size)} options={sizes} ariaLabel="Rows per page" onchange={(v) => { setPageSize(Number(v)); page = 1; }} />
    </span>
    <span class="nav">
      <button type="button" class="btn sm pg" disabled={page <= 1 || busy} aria-label={total === null ? "Newer" : "Previous page"} onclick={() => go(page - 1)}
        ><span class="flip"><Icon name="chevron" /></span>{#if total === null}Newer{/if}</button
      >
      {#if pages !== null}
        {#each pageList(page, pages) as n, i (i)}
          {#if n === null}<span class="gap muted" aria-hidden="true">…</span>
          {:else}<button type="button" class="btn sm pg num" class:on={n === page} aria-current={n === page ? "page" : undefined} aria-label="Page {n}" onclick={() => go(n)}>{n}</button>{/if}
        {/each}
      {:else}
        <span class="small muted">Page {page}</span>
      {/if}
      <button type="button" class="btn sm pg" disabled={!canNext || busy} aria-busy={busy} aria-label={total === null ? "Older" : "Next page"} onclick={() => go(page + 1)}
        >{#if total === null}Older{/if}<Icon name="chevron" /></button
      >
    </span>
  </nav>
{/if}

<style>
  .pager {
    justify-content: space-between;
  }
  .range {
    font-variant-numeric: tabular-nums;
  }
  .per {
    display: inline-flex;
    align-items: center;
    gap: 8px;
    margin-left: auto;
  }
  /* The rows-per-page choice matches the 34px page buttons beside it. */
  .per :global(.sel-btn) {
    min-height: 34px;
    padding-top: 0;
    padding-bottom: 0;
    font-size: 14px;
  }
  .nav {
    display: inline-flex;
    align-items: center;
    gap: 4px;
  }
  .pg {
    min-width: 34px;
    padding: 0 8px;
  }
  .pg.num {
    font-variant-numeric: tabular-nums;
  }
  .pg.on {
    border-color: var(--ink);
    background: var(--sunk);
  }
  .flip {
    display: inline-flex;
    transform: rotate(180deg);
  }
  .gap {
    min-width: 20px;
    text-align: center;
  }
  @container box (max-width: 560px) {
    .per {
      margin-left: 0;
    }
    .pg.num:not(.on) {
      display: none;
    }
    .gap {
      display: none;
    }
  }
</style>
