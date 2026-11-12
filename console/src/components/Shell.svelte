<script lang="ts">
  // App bar and menu (phone), icon rail (tablet), sidebar (desktop); the top bar with the
  // node's name, a restart-pending tag, the live indicator, theme switch and account.
  import type { Snippet } from "svelte";
  import Icon, { type IconName } from "./Icon.svelte";
  import { config, status } from "../lib/live.svelte";
  import { href, route } from "../lib/router.svelte";
  import { isAdmin, session } from "../lib/session.svelte";
  import { toggleTheme } from "../lib/ui.svelte";

  let { children }: { children: Snippet } = $props();

  interface Item {
    path: string;
    label: string;
    icon: IconName;
    admin?: boolean;
  }
  const groups: { label: string; items: Item[] }[] = [
    {
      label: "Monitor",
      items: [
        { path: "", label: "Overview", icon: "overview" },
        { path: "sites", label: "Sites", icon: "sites" },
        { path: "upstreams", label: "Upstreams", icon: "upstreams" },
        { path: "certificates", label: "Certificates", icon: "certificates" },
        { path: "security", label: "Security", icon: "security" },
        { path: "cache", label: "Cache", icon: "cache" },
      ],
    },
    { label: "Change", items: [{ path: "configuration", label: "Configuration", icon: "configuration" }] },
    {
      label: "Administer",
      items: [
        { path: "audit", label: "Audit", icon: "audit", admin: true },
        { path: "access", label: "Access", icon: "access", admin: true },
      ],
    },
  ];
  const visible = $derived(
    groups.map((g) => ({ ...g, items: g.items.filter((i) => !i.admin || isAdmin()) })).filter((g) => g.items.length),
  );
  const current = $derived(route.segments[0] ?? "");

  const s = status();
  const c = config();

  let open = $state(false);
  $effect(() => {
    void route.segments;
    open = false;
  });

  // The live indicator ticks every second between refreshes.
  let now = $state(Date.now());
  $effect(() => {
    const t = setInterval(() => (now = Date.now()), 1000);
    return () => clearInterval(t);
  });
  const age = $derived(s.updatedAt ? Math.max(0, Math.round((now - s.updatedAt) / 1000)) : null);
  const offline = $derived(!!s.error);
  const pending = $derived(c.data?.pending_restart.length ?? 0);
  const node = $derived(s.data?.hostname || "conduit");
  const initial = $derived((session.name[0] ?? "?").toUpperCase());

  function onKey(e: KeyboardEvent): void {
    if (e.key === "Escape" && open) open = false;
  }
</script>

<svelte:window onkeydown={onKey} />

<a class="skip" href="#main">Skip to content</a>
<div class="shell">
  <nav class="side" class:open aria-label="Console">
    <a class="brand" href={href("")} aria-label="conduit, overview">
      <svg viewBox="6 6 88 88" width="26" height="26" aria-hidden="true"
        ><path d="M90 10H50A40 40 0 0 0 50 90H90"></path><path d="M80 24H50A26 26 0 0 0 50 76H80"></path><path class="lane-in" d="M70 38H50A12 12 0 0 0 50 62H70"></path></svg
      >
      <span>conduit</span>
    </a>
    <button type="button" class="ib menu-btn" aria-label={open ? "Close menu" : "Menu"} aria-expanded={open} aria-controls="console-nav" onclick={() => (open = !open)}>
      <Icon name={open ? "close" : "menu"} />
    </button>
    <div class="navs" id="console-nav">
      {#each visible as g (g.label)}
        <div class="navg">
          <span class="navl">{g.label}</span>
          {#each g.items as item (item.path)}
            <a class="nav" class:on={current === item.path} href={href(item.path)} title={item.label} aria-current={current === item.path ? "page" : undefined}
              ><Icon name={item.icon} cls="" /><span class="lb">{item.label}</span></a
            >
          {/each}
        </div>
      {/each}
    </div>
    <div class="side-foot">
      <a class="nav" class:on={current === "account"} href={href("account")} title="Account" aria-current={current === "account" ? "page" : undefined}
        ><Icon name="account" cls="" /><span class="lb">Account</span></a
      >
    </div>
  </nav>

  <div class="main">
    <header class="top">
      <span class="id strong cut" title={s.data?.config.path}>{node}</span>
      {#if pending}
        <a class="tag t-warn" href={href("configuration")}><span class="g g-warn"></span>Restart pending</a>
      {/if}
      <span class="grow"></span>
      {#if offline}
        <span class="live" role="status"><span class="g g-bad"></span>Offline</span>
      {:else if age !== null}
        <span class="live" role="status" aria-label="Updated {age} seconds ago"><span class="g g-ok"></span>Live · {age} s</span>
      {/if}
      <button type="button" class="ib" aria-label="Switch theme" onclick={toggleTheme}
        ><svg class="ico" viewBox="0 0 24 24" aria-hidden="true"><circle cx="12" cy="12" r="8"></circle><path d="M12 4v16a8 8 0 0 0 0-16z" fill="currentColor"></path></svg></button
      >
      <a class="ib" href={href("account")} aria-label="Account: {session.name}, {session.role}"><span class="av">{initial}</span></a>
    </header>
    <main class="page" id="main">
      {@render children()}
    </main>
  </div>
</div>
