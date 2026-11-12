<script lang="ts">
  import Shell from "./components/Shell.svelte";
  import Toasts from "./components/Toasts.svelte";
  import { stopLive } from "./lib/live.svelte";
  import { links, route } from "./lib/router.svelte";
  import { refresh, session } from "./lib/session.svelte";
  import { theme } from "./lib/ui.svelte";
  import Access from "./screens/Access.svelte";
  import Account from "./screens/Account.svelte";
  import Audit from "./screens/Audit.svelte";
  import Cache from "./screens/Cache.svelte";
  import Certificates from "./screens/Certificates.svelte";
  import Configuration from "./screens/Configuration.svelte";
  import Editor from "./screens/Editor.svelte";
  import Form from "./screens/Form.svelte";
  import NotFound from "./screens/NotFound.svelte";
  import Overview from "./screens/Overview.svelte";
  import Security from "./screens/Security.svelte";
  import SignIn from "./screens/SignIn.svelte";
  import Sites from "./screens/Sites.svelte";
  import Upstreams from "./screens/Upstreams.svelte";

  void refresh();

  const authed = $derived(session.state === "authenticated");
  $effect(() => {
    if (!authed) stopLive();
  });

  const screens = {
    "": { c: Overview, title: "Overview" },
    sites: { c: Sites, title: "Sites" },
    upstreams: { c: Upstreams, title: "Upstreams" },
    certificates: { c: Certificates, title: "Certificates" },
    security: { c: Security, title: "Security" },
    cache: { c: Cache, title: "Cache" },
    configuration: { c: Configuration, title: "Configuration" },
    audit: { c: Audit, title: "Audit", admin: true },
    access: { c: Access, title: "Access", admin: true },
    account: { c: Account, title: "Account" },
  } as const;
  type Key = keyof typeof screens;

  const view = $derived.by(() => {
    const first = route.segments[0] ?? "";
    if (first === "configuration" && route.segments[1] === "edit" && route.segments.length === 2) return { c: Editor, title: "Edit configuration" };
    if (first === "configuration" && route.segments[1] === "form" && route.segments.length === 2) return { c: Form, title: "Edit" };
    if (route.segments.length > 1 || !(first in screens)) return { c: NotFound, title: "Not found" };
    const s = screens[first as Key];
    if ("admin" in s && s.admin && session.role !== "admin") return { c: NotFound, title: "Not found" };
    return s;
  });

  $effect(() => {
    document.title = authed ? `${view.title} · conduit` : "Sign in · conduit";
  });
</script>

<div class="cd" class:dark={theme.dark} use:links>
  {#if authed}
    <Shell>
      {#key view.c}<view.c />{/key}
    </Shell>
  {:else if session.state !== "loading"}
    <SignIn />
  {/if}
  <Toasts />
</div>
