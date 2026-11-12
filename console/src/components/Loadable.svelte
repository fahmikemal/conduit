<script lang="ts" generics="T">
  // A data region's loading, error and empty states. While a refresh fails the last good
  // data stays, dimmed, with the error above it.
  import type { Snippet } from "svelte";
  import type { ApiError } from "../lib/api";

  let {
    data,
    error,
    loading,
    empty = false,
    emptyText = "Nothing here yet",
    retry,
    children,
    rows = 3,
  }: {
    data: T | null | undefined;
    error: ApiError | null;
    loading: boolean;
    empty?: boolean;
    emptyText?: string;
    retry?: () => void;
    children: Snippet<[T]>;
    rows?: number;
  } = $props();

  function explain(e: ApiError): string {
    if (e.status === 0) return e.code === "timeout" ? "conduit did not answer in time" : "conduit cannot be reached";
    if (e.status === 503) return "Management storage is unavailable";
    if (e.status === 403) return "Your role cannot see this";
    return e.message;
  }
</script>

{#if data == null && loading}
  <div class="skel" role="status" aria-busy="true" aria-label="Loading">{#each { length: rows } as _, i (i)}<span></span>{/each}</div>
{:else if data == null && error}
  <div class="state" role="alert">
    <span class="hl c-bad"><span class="g g-bad"></span>{explain(error)}</span>
    {#if retry}<div class="acts"><button class="btn sm" type="button" onclick={retry}>Retry</button></div>{/if}
  </div>
{:else if data != null}
  {#if error}
    <div class="state" role="status">
      <span class="hl c-warn"><span class="g g-warn"></span>Not updating · {explain(error)}</span>
    </div>
  {/if}
  {#if empty}
    <div class="state center-s"><span class="muted small">{emptyText}</span></div>
  {:else}
    <div class:stale={!!error}>{@render children(data)}</div>
  {/if}
{/if}
