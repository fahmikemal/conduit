<script lang="ts">
  // A state: always a shape and a word, colour third.
  import type { Tone } from "../lib/health";
  let { tone, word, color = false }: { tone: Tone; word: string; color?: boolean } = $props();
</script>

<span class="hl" class:c-ok={color && tone === "ok"} class:c-warn={color && tone === "warn"} class:c-bad={color && tone === "bad"} class:muted={tone === "off"}
  ><span class="g g-{tone}"></span>{word}</span
>
