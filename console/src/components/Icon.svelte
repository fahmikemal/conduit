<script lang="ts" module>
  // The mockup's icons (24px grid, 1.75 stroke). Paths only; the class sets the stroke.
  export const PATHS = {
    overview: ["M3 12h4l3-7 4 14 3-7h4"],
    sites: ["M3 12h18M12 3c3 3.5 3 14.5 0 18M12 3c-3 3.5-3 14.5 0 18"],
    upstreams: ["M8 7h.01M8 17h.01"],
    certificates: ["M8 8h8M8 12h4M14 16v5l2-1.5 2 1.5v-5"],
    security: ["M12 3l7 3v5c0 4.5-3 8-7 10-4-2-7-5.5-7-10V6z"],
    cache: ["M12 4l8 4-8 4-8-4zM4 12l8 4 8-4M4 16l8 4 8-4"],
    configuration: ["M4 7h10M18 7h2M4 17h2M10 17h10"],
    audit: ["M8 6h12M8 12h12M8 18h12M4 6h.01M4 12h.01M4 18h.01"],
    access: ["M11 12l8-8M16 7l3 3"],
    account: ["M4 21c1.5-4 4.5-6 8-6s6.5 2 8 6"],
    menu: ["M4 7h16M4 12h16M4 17h16"],
    close: ["M6 6l12 12M18 6L6 18"],
    check: ["M5 12.5l4.5 4.5L19 7"],
    chevron: ["M9 6l6 6-6 6"],
    back: ["M15 6l-6 6 6 6"],
    up: ["M6 15l6-6 6 6"],
    down: ["M6 9l6 6 6-6"],
    edit: ["M4 20h4L19 9l-4-4L4 16zM13 7l4 4"],
    plus: ["M12 5v14M5 12h14"],
    signout: ["M15 4h3a2 2 0 0 1 2 2v12a2 2 0 0 1-2 2h-3M10 16l4-4-4-4M14 12H4"],
    copy: ["M5 15V6a2 2 0 0 1 2-2h9"],
    refresh: ["M20 11a8 8 0 1 0-2.3 5.7M20 5v6h-6"],
    // Security sub-tabs: allow/deny (shield with a check), watching (radar), how fast
    // (gauge) and automated clients (a bot's head).
    "shield-check": ["M12 3l7 3v5c0 4.5-3 8-7 10-4-2-7-5.5-7-10V6z", "M9 12l2 2 4-4"],
    radar: ["M12 12l5.5-5.5", "M12 12h.01"],
    gauge: ["M5.6 18.4a9 9 0 1 1 12.8 0", "M12 12.5l4-4", "M12 12.5h.01"],
    bot: ["M12 4v4", "M9.5 13.5h.01M14.5 13.5h.01", "M10 17h4", "M3 13v2M21 13v2"],
  } as const;
  export type IconName = keyof typeof PATHS;
</script>

<script lang="ts">
  let { name, cls = "ico" }: { name: IconName; cls?: string } = $props();
</script>

<svg class={cls} viewBox="0 0 24 24" aria-hidden="true">
  {#if name === "upstreams"}
    <rect x="4" y="4" width="16" height="6" rx="1.5"></rect><rect x="4" y="14" width="16" height="6" rx="1.5"></rect>
  {:else if name === "sites"}
    <circle cx="12" cy="12" r="9"></circle>
  {:else if name === "certificates"}
    <rect x="4" y="4" width="16" height="12" rx="2"></rect>
  {:else if name === "configuration"}
    <circle cx="16" cy="7" r="2"></circle><circle cx="8" cy="17" r="2"></circle>
  {:else if name === "access"}
    <circle cx="8" cy="15" r="4"></circle>
  {:else if name === "account"}
    <circle cx="12" cy="8" r="4"></circle>
  {:else if name === "radar"}
    <circle cx="12" cy="12" r="9"></circle><circle cx="12" cy="12" r="4.5"></circle>
  {:else if name === "bot"}
    <rect x="5" y="8" width="14" height="12" rx="3"></rect>
  {:else if name === "copy"}
    <rect x="9" y="9" width="11" height="11" rx="2"></rect>
  {/if}
  {#each PATHS[name] as d (d)}<path {d}></path>{/each}
</svg>
