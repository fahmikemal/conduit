<script lang="ts">
  // `files:` of a site: serve GET and HEAD from a directory.
  import List from "./List.svelte";
  import MatchEditor from "./MatchEditor.svelte";
  import Seg from "./Seg.svelte";
  import { isObj, obj, put, str, strs, type Obj } from "../../lib/struct";

  let { value, onchange, id }: { value: unknown; onchange: (v: Obj | undefined) => void; id: string } = $props();

  let on = $state(false);
  $effect(() => {
    if (isObj(value)) on = true;
  });
  const v = $derived(obj(value));
  const set = (k: string, x: unknown) => onchange(put(v, k, x));
  const ENC = ["br", "zstd", "gzip"];
</script>

<div class="sub-form">
  <Seg
    label="Serve files"
    value={on ? "on" : "off"}
    options={[
      { value: "off", label: "Off" },
      { value: "on", label: "Serve files" },
    ]}
    onchange={(x) => {
      on = x === "on";
      if (!on) onchange(undefined);
    }}
  />
  {#if on}
    <div class="fields">
      <div class="field">
        <label for={id}>Directory<span class="muted" aria-hidden="true"> *</span></label>
        <input class="in id" {id} value={str(v.root)} placeholder="/srv/www" autocomplete="off" spellcheck="false" oninput={(e) => set("root", e.currentTarget.value)} aria-invalid={!str(v.root)} />
        <span class="hint">Requests map to files under it</span>
      </div>
      <div class="field">
        <label for="{id}-strip">Strip prefix</label>
        <input class="in id" id="{id}-strip" value={str(v.strip_prefix)} placeholder="/static" autocomplete="off" spellcheck="false" oninput={(e) => set("strip_prefix", e.currentTarget.value)} />
        <span class="hint">Removed from the path before the lookup</span>
      </div>
      <div class="field">
        <span class="lab">Index files</span>
        <List label="Index file" items={strs(v.index)} placeholder="index.html" onchange={(x) => set("index", x)} />
        <span class="hint">Served for a directory; index.html, index.txt by default</span>
      </div>
      <div class="field">
        <span class="lab">Try files</span>
        <List label="Try file" items={strs(v.try_files)} placeholder={"{path}"} onchange={(x) => set("try_files", x)} />
        <span class="hint">Tried in order; {"{path}"}, then /index.html for a single-page app</span>
      </div>
      <div class="field">
        <span class="lab">Never served</span>
        <List label="Hidden name" items={strs(v.hide)} placeholder=".git" onchange={(x) => set("hide", x)} />
        <span class="hint">Exact names or *.ext</span>
      </div>
      <div class="field">
        <span class="lab">Options</span>
        <div class="checks-v">
          <label class="chk"><input type="checkbox" checked={v.browse === true} onchange={(e) => set("browse", e.currentTarget.checked || undefined)} />List directories without an index file</label>
          <label class="chk"><input type="checkbox" checked={v.pass_thru === true} onchange={(e) => set("pass_thru", e.currentTarget.checked || undefined)} />A missing file goes to the upstream, not a 404</label>
        </div>
        <span class="lab sm">Precompressed files</span>
        <div class="chips">
          {#each ENC as e (e)}
            <label class="chk"><input type="checkbox" checked={strs(v.precompressed).includes(e)} onchange={(ev) => set("precompressed", ev.currentTarget.checked ? [...strs(v.precompressed), e] : strs(v.precompressed).filter((x) => x !== e))} />{e}</label>
          {/each}
        </div>
      </div>
      <div class="field full">
        <span class="lab">Only these requests</span>
        <MatchEditor label="Files only for" value={v.match} empty="Every GET and HEAD" onchange={(m) => set("match", m)} />
      </div>
    </div>
  {/if}
</div>
