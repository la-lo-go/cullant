<script lang="ts">
  import Layers from "@lucide/svelte/icons/layers";
  import { session } from "../stores/session.svelte";
  import { shortcutHint } from "../keyboard/hints";

  let { id, burst }: { id: number; burst: { position: number; total: number } } = $props();
</script>

<button
  class="burst"
  title={`Shot ${burst.position} of a burst of ${burst.total}. Change burst gap. ${shortcutHint("Previous shot", "burst.prev")}. ${shortcutHint("Next shot", "burst.next")}.`}
  aria-label={`Shot ${burst.position} of ${burst.total} in burst. Change burst gap`}
  onclick={(e) => {
    session.openBurstGap(id);
    // A focused button would swallow the arrow keys. A keyboard press keeps the
    // focus so the dialog can hand it back on close.
    if (e.detail !== 0) e.currentTarget.blur();
  }}
>
  <Layers size={11} />{burst.position}/{burst.total}
</button>

<style>
  .burst {
    display: inline-flex;
    align-items: center;
    gap: 3px;
    border: 1px solid var(--border-strong);
    border-radius: 999px;
    padding: 1px 7px;
    box-sizing: border-box;
    height: 19px;
    font: inherit;
    font-size: 11px;
    font-variant-numeric: tabular-nums;
    color: inherit;
    background: none;
    cursor: pointer;
    /* Compare's caption lets clicks through to the photo; the badge must not. */
    pointer-events: auto;
    position: relative;
    opacity: 0.8;
  }

  /* Invisible touch target: the pill stays small, the tap area reaches 32 px. */
  .burst::before {
    content: "";
    position: absolute;
    inset: -9px -6px;
  }

  @media (hover: hover) {
    .burst:hover {
      opacity: 1;
      background: var(--hover);
    }
  }

  .burst:focus-visible {
    opacity: 1;
    /* The border stays; an outside ring would double it. */
    outline-offset: -2px;
  }
</style>
