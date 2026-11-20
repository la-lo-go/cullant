<script lang="ts">
  // Overlay scrollbar thumb. Chromium removed `overflow: overlay`, so a
  // native classic scrollbar always carves its gutter out of the container's
  // content box (8px lost to layout). Hosts hide the native bar on their
  // scroll container (`scrollbar-width: none` + `::-webkit-scrollbar {
  // display: none }`) and render this component over the content instead, so
  // the bar costs no layout space. Visuals match the app-wide scrollbar
  // styling in +page.svelte (~4px accent pill inset 2px from the edge).
  let {
    orientation,
    viewport,
    content,
    position,
    controls,
    onSeek,
    alwaysVisible = false,
    edge = "end",
  }: {
    orientation: "vertical" | "horizontal";
    /** Visible size of the scroll container along the scroll axis (px). */
    viewport: number;
    /** Total scrollable content size along the scroll axis (px). */
    content: number;
    /** Current scrollTop/scrollLeft of the container (px). */
    position: number;
    /** id of the scroll container this bar controls (aria-controls). */
    controls: string;
    /** Scroll the container to the given offset (px, may be un-clamped). */
    onSeek: (position: number) => void;
    /** Skip the auto-hide-while-idle behavior below — stays visible the whole
     *  time it's scrollable. The filmstrip/carousel opts into this; every
     *  other host (folder tree) gets the default auto-hide. */
    alwaysVisible?: boolean;
    /** Which edge the track sits on: right/bottom ("end") or left/top ("start"). */
    edge?: "start" | "end";
  } = $props();

  const MIN_THUMB = 24;
  const INSET = 2; // gap between the thumb's ends and the container corners
  const HIDE_DELAY_MS = 900;
  // A finger must travel this far along the bar before a touch drag scrolls.
  const TOUCH_SLOP = 10;

  const track = $derived(Math.max(0, viewport - INSET * 2));
  const scrollable = $derived(content > viewport + 1 && track > 0);
  const thumbSize = $derived(
    Math.min(track, Math.max(MIN_THUMB, (viewport / content) * track))
  );
  const maxScroll = $derived(Math.max(1, content - viewport));
  const fraction = $derived(Math.min(1, Math.max(0, position / maxScroll)));
  const thumbPos = $derived(INSET + fraction * (track - thumbSize));

  let dragging = $state(false);
  let dragPointer = $state(-1);
  let dragStart = 0;
  let dragStartScroll = 0;
  let dragStartCross = 0;
  let engaged = false;

  // Show the thumb only while actively scrolling (plus a short linger), fading
  // in/out quickly — a scrollbar sitting on screen at rest reads as clutter.
  // Always-visible hosts (the filmstrip) skip this and just stay shown.
  let idleVisible = $state(false);
  const shown = $derived(alwaysVisible || idleVisible || dragPointer >= 0);
  $effect(() => {
    void position;
    if (alwaysVisible) return;
    idleVisible = true;
    const t = setTimeout(() => {
      idleVisible = false;
    }, HIDE_DELAY_MS);
    return () => clearTimeout(t);
  });

  function coord(e: PointerEvent) {
    return orientation === "vertical" ? e.clientY : e.clientX;
  }

  function cross(e: PointerEvent) {
    return orientation === "vertical" ? e.clientX : e.clientY;
  }

  function onDown(e: PointerEvent) {
    e.preventDefault();
    e.stopPropagation();
    // Touch and pen wait for the slop in onMove, so a tap never scrolls.
    engaged = e.pointerType === "mouse";
    dragging = engaged;
    dragPointer = e.pointerId;
    dragStart = coord(e);
    dragStartCross = cross(e);
    dragStartScroll = position;
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
  }

  function onTrackDown(e: PointerEvent) {
    if (e.button !== 0) return;
    e.preventDefault();
    e.stopPropagation();
    if (e.pointerType !== "mouse") return;
    const rect = (e.currentTarget as HTMLElement).getBoundingClientRect();
    const at = coord(e) - (orientation === "vertical" ? rect.top : rect.left);
    onSeek(Math.min(maxScroll, Math.max(0, position + (at < thumbPos ? -viewport : viewport))));
  }

  function onMove(e: PointerEvent) {
    if (e.pointerId !== dragPointer) return;
    if (!engaged) {
      const along = Math.abs(coord(e) - dragStart);
      const across = Math.abs(cross(e) - dragStartCross);
      if (Math.max(along, across) < TOUCH_SLOP) return;
      if (across > along) {
        release(e); // a cross-axis swipe is not a scrollbar drag
        return;
      }
      engaged = true;
      dragging = true;
      dragStart = coord(e); // start from here so the strip does not jump
      dragStartScroll = position;
    }
    const range = track - thumbSize;
    if (range <= 0) return;
    onSeek(dragStartScroll + ((coord(e) - dragStart) / range) * maxScroll);
  }

  function onUp(e: PointerEvent) {
    if (e.pointerId === dragPointer) release(e);
  }

  // The thumb unmounts with the bar, which drops capture without an event here.
  $effect(() => {
    if (!scrollable) endPress();
  });

  // Ends the press, so a later hover with no contact cannot seek.
  function endPress() {
    dragging = false;
    engaged = false;
    dragPointer = -1;
  }

  function release(e: PointerEvent) {
    endPress();
    try {
      (e.currentTarget as HTMLElement).releasePointerCapture(e.pointerId);
    } catch {
      // capture may already be gone
    }
  }
</script>

{#if scrollable}
  <div class="track {orientation}" class:start={edge === "start"} role="presentation" onpointerdown={onTrackDown}>
    <div
      class="thumb"
      class:dragging
      class:shown
      style={orientation === "vertical"
        ? `top:${thumbPos}px; height:${thumbSize}px`
        : `left:${thumbPos}px; width:${thumbSize}px`}
      role="scrollbar"
      aria-controls={controls}
      aria-orientation={orientation}
      aria-valuenow={Math.round(fraction * 100)}
      aria-valuemin={0}
      aria-valuemax={100}
      tabindex="-1"
      onpointerdown={onDown}
      onpointermove={onMove}
      onpointerup={onUp}
      onpointercancel={onUp}
      onlostpointercapture={onUp}
    ></div>
  </div>
{/if}

<style>
  /* The full 8px edge is the scrollbar's hover target. It deliberately owns
     that narrow gutter so a hidden thumb can reappear wherever the pointer
     enters, rather than requiring the user to guess its current position. */
  .track {
    position: absolute;
    z-index: 26;
    pointer-events: auto;
  }

  .track.vertical {
    top: 0;
    bottom: 0;
    right: 0;
    width: 8px;
  }

  .track.vertical.start {
    right: auto;
    left: 0;
  }

  .track.horizontal {
    left: 0;
    right: 0;
    bottom: 0;
    height: 8px;
  }

  .track.horizontal.start {
    bottom: auto;
    top: 0;
  }

  .thumb {
    position: absolute;
    pointer-events: none;
    background: rgba(var(--accent-rgb), 0.5);
    border-radius: 8px;
    touch-action: none;
    opacity: 0;
    transition: opacity 140ms ease;
  }

  .thumb.shown {
    opacity: 1;
    pointer-events: auto;
  }

  .track:hover .thumb {
    opacity: 1;
    pointer-events: auto;
  }

  .vertical .thumb {
    left: 2px;
    width: 4px;
  }

  .horizontal .thumb {
    top: 2px;
    height: 4px;
  }

  .thumb:hover,
  .thumb.dragging {
    background: rgba(var(--accent-rgb), 0.85);
  }
</style>
