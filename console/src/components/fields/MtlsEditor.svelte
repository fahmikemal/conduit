<script lang="ts">
  // `mtls:` of a site: client certificates signed by a CA.
  import Seg from "./Seg.svelte";
  import { isObj, obj, put, str, type Obj } from "../../lib/struct";

  let { value, onchange, id }: { value: unknown; onchange: (v: Obj | undefined) => void; id: string } = $props();
  let on = $state(false);
  $effect(() => {
    if (isObj(value)) on = true;
  });
  const v = $derived(obj(value));
</script>

<div class="sub-form">
  <Seg
    label="Client certificates"
    value={!on ? "off" : v.optional === true ? "optional" : "required"}
    options={[
      { value: "off", label: "Off" },
      { value: "required", label: "Required" },
      { value: "optional", label: "Optional" },
    ]}
    onchange={(x) => {
      on = x !== "off";
      onchange(on ? put(v, "optional", x === "optional" || undefined) : undefined);
    }}
  />
  {#if on}
    <div class="field">
      <label for={id}>CA file<span class="muted" aria-hidden="true"> *</span></label>
      <input class="in id" {id} value={str(v.ca)} placeholder="/etc/conduit/clients-ca.pem" autocomplete="off" spellcheck="false" aria-invalid={!str(v.ca)} oninput={(e) => onchange(put(v, "ca", e.currentTarget.value))} />
      <span class="hint">{v.optional === true ? "Clients without a certificate pass (upstream sees X-Client-Verify: NONE); a bad one is refused" : "Clients without a valid certificate are refused"}</span>
    </div>
  {/if}
</div>
