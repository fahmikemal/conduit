<script lang="ts">
  // A list's search box. Its text lives in the address (?q=), so a filtered list can be
  // shared and survives a reload.
  import Icon from "./Icon.svelte";
  import { route, setQuery } from "../lib/router.svelte";

  let { label, placeholder, key = "q" }: { label: string; placeholder: string; key?: string } = $props();
  const value = $derived(route.query.get(key) ?? "");
</script>

<div class="find">
  <svg class="find-ico" viewBox="0 0 24 24" aria-hidden="true"><circle cx="11" cy="11" r="7"></circle><path d="M16 16l4.5 4.5"></path></svg>
  <input class="in find-in" type="search" aria-label={label} {placeholder} {value} autocomplete="off" spellcheck="false" oninput={(e) => setQuery(key, e.currentTarget.value)} />
  {#if value}
    <button type="button" class="find-clear" aria-label="Clear search" onclick={() => setQuery(key, "")}><Icon name="close" /></button>
  {/if}
</div>

<style>
  .find {
    position: relative;
    display: flex;
    align-items: center;
    flex: 1 1 240px;
    min-width: 0;
    max-width: 360px;
  }
  .find-ico {
    position: absolute;
    left: 12px;
    width: 16px;
    height: 16px;
    fill: none;
    stroke: var(--muted);
    stroke-width: 1.75;
    stroke-linecap: round;
    pointer-events: none;
  }
  .find-in {
    width: 100%;
    padding-left: 36px;
    padding-right: 36px;
  }
  /* The browser's own clear button doubles ours. */
  .find-in::-webkit-search-cancel-button {
    appearance: none;
  }
  .find-clear {
    position: absolute;
    right: 4px;
    display: inline-grid;
    place-items: center;
    width: 32px;
    height: 32px;
    padding: 0;
    border: 0;
    border-radius: 6px;
    background: none;
    color: var(--muted);
    cursor: pointer;
  }
  .find-clear:hover {
    color: var(--ink);
    background: var(--sunk);
  }
  .find-clear :global(.ico) {
    width: 16px;
    height: 16px;
  }
</style>
