<script lang="ts">
  import Layers from "@lucide/svelte/icons/layers";
  import Timer from "@lucide/svelte/icons/timer";
  import { session } from "../stores/session.svelte";
  import { shortcutHint } from "../keyboard/hints";

  /** `burst` is null for a photo in no burst: the badge then shows only a timer,
   *  which still opens the gap dialog so a longer gap can create a burst. */
  let { id, burst }: { id: number; burst: { position: number; total: number } | null } = $props();
</script>

<button
  class="burst"
  class:single={!burst}
  title={burst
    ? `Shot ${burst.position} of a burst of ${burst.total}. Change burst gap. ${shortcutHint("Previous shot", "burst.prev")}. ${shortcutHint("Next shot", "burst.next")}.`
    : "Burst gap…"}
  aria-label={burst ? `Shot ${burst.position} of ${burst.total} in burst. Change burst gap` : "Burst gap"}
  onclick={(e) => {
    session.openBurstGap(id);
    // A focused button would swallow the arrow keys. A keyboard press keeps the
    // focus so the dialog can hand it back on close.
    if (e.detail !== 0) e.currentTarget.blur();
  }}
>
  {#if burst}
    <Layers size={11} />{burst.position}/{burst.total}
  {:else}
    <Timer size={11} />
  {/if}
</button>

<style>
  .burst {
    display: inline-flex;
    align-items: center;
    gap: 3px;
    border: 1px solid var(--border-strong);
    border-radius: 999px;
    padding: 1px 7px;
    /* Same height with or without the position text. */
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

  /* A single photo shows only a timer: no border, dimmer than a burst. */
  .single {
    opacity: 0.7;
    border-color: transparent;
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
