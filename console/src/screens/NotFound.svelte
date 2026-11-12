<script lang="ts">
  import { href, route } from "../lib/router.svelte";
  import { session } from "../lib/session.svelte";
  const adminOnly = $derived(["audit", "access"].includes(route.segments[0] ?? "") && route.segments.length === 1 && session.role !== "admin");
</script>

<div class="head"><div class="head-t"><h1 tabindex="-1">{adminOnly ? "Admins only" : "Not found"}</h1></div></div>
<section class="box">
  <div class="state">
    <span class="small muted">{adminOnly ? "Your role is viewer; this page needs admin." : "No console page has this address."}</span>
    <div class="acts"><a class="btn" href={href("")}>Go to overview</a></div>
  </div>
</section>
