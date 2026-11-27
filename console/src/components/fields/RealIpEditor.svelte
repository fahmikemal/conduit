<script lang="ts">
  // `real_ip:` of a site: absent (the top-level real_ip applies), `false` (no proxy is
  // believed), or its own header, trusted proxies and recursion.
  import List from "./List.svelte";
  import Seg from "./Seg.svelte";
  import { isObj, obj, put, str, strs, type Obj } from "../../lib/struct";

  let { value, onchange, id }: { value: unknown; onchange: (v: unknown) => void; id: string } = $props();
  let own = $state(false);
  $effect(() => {
    if (isObj(value)) own = true;
  });
  const mode = $derived(value === false ? "off" : own ? "own" : "inherit");
  const v = $derived(obj(value));
  // An own setting with nothing in it yet is written as an empty map only once something is set.
  const set = (k: string, x: unknown) => {
    const next = put(v, k, x);
    onchange(Object.keys(next).length ? next : undefined);
  };
</script>

<div class="sub-form">
  <Seg
    label="Client address"
    value={mode}
    options={[
      { value: "inherit", label: "As configured" },
      { value: "off", label: "Connection address" },
      { value: "own", label: "Own proxies" },
    ]}
    onchange={(x) => {
      own = x === "own";
      onchange(x === "off" ? false : undefined);
    }}
  />
  <span class="hint">
    {#if mode === "inherit"}The top-level real_ip settings apply{:else if mode === "off"}No forwarding header is believed: the connection's address is the client{:else}This site believes these proxies, replacing the top-level keys it sets{/if}
  </span>
  {#if mode === "own"}
    <div class="fields">
      <div class="field">
        <label for={id}>Header</label>
        <input class="in id" {id} value={str(v.header)} placeholder="X-Forwarded-For" autocomplete="off" spellcheck="false" oninput={(e) => set("header", e.currentTarget.value)} />
        <span class="hint">Carries the client address; read only from trusted peers</span>
      </div>
      <div class="field">
        <span class="lab">Trusted proxies</span>
        <List label="Trusted proxy" items={strs(v.trusted)} placeholder="10.0.0.0/8 or cloudflare" onchange={(x) => set("trusted", x)} />
        <span class="hint">CIDRs, or cloudflare for Cloudflare's published ranges</span>
      </div>
      <div class="field">
        <span class="lab">Recursive</span>
        <label class="chk"><input type="checkbox" checked={v.recursive === true} onchange={(e) => set("recursive", e.currentTarget.checked ? true : undefined)} />Walk a comma-separated header from the right, skipping trusted addresses</label>
      </div>
    </div>
  {/if}
</div>
