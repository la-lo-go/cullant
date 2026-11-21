<script lang="ts">
  import { onDestroy, onMount } from "svelte";
  import { fade, fly } from "svelte/transition";
  import { cubicOut } from "svelte/easing";
  import { thumbUrl } from "../api";
  import { gridThumb } from "../thumbLoader";
  import { session } from "../stores/session.svelte";
  import { catalog } from "../stores/catalog.svelte";
  import { backdropDismiss } from "../backdrop";
  import { modalFocus } from "../modal";
  import { BURST_OVERRIDE_CHOICES, burstPreviewer, type PreviewShot } from "../bursts";

  let { anchor }: { anchor: number } = $props();

  // Cards move only on a slider step. On open they are just there, and on close they must not
  // hold the dialog on screen: a global outro keeps the whole block until it ends.
  let stepping = false;
  const close = () => {
    stepping = false;
    session.burstGapDialogFor = null;
  };
  const dismiss = backdropDismiss(close);

  // A rescan can change the adaptive gap while the dialog is open, so the stops follow it.
  const gap = $derived(session.burstGap.seconds);
  // Settings names the fixed value "Fixed gap"; in adaptive mode the gap comes from the shoot.
  const gapName = $derived(session.burstGap.adaptive ? "adaptive gap" : "fixed gap");
  // The first stop is the global gap itself: it means "no override".
  const stops = $derived([gap, ...BURST_OVERRIDE_CHOICES.filter((s) => s > gap)]);
  const label = (s: number) => (s >= 60 ? `${s / 60} min` : `${s} s`);
  const current = session.burstOverrides.find((o) => o.anchor === anchor)?.seconds ?? null;

  // The selection is in seconds, so it stays put when the stops change. Null is the first stop.
  let chosen = $state(current);
  const last = $derived(stops.length - 1);
  const index = $derived.by(() => {
    if (chosen === null) return 0;
    const i = stops.findIndex((s) => s >= chosen!);
    return i < 0 ? last : i;
  });
  const pick = (i: number) => {
    stepping = true;
    chosen = i === 0 ? null : stops[i];
  };
  let range: HTMLInputElement;
  // A rescan can replace the catalog while the dialog is open, so the grouping follows it. A step
  // only re-applies the overrides. The first stop is Reset, which drops every override in the burst.
  const previewer = $derived(burstPreviewer(catalog.items, gap, session.burstOverrides, anchor));
  const preview = $derived(previewer(index === 0 ? null : stops[index]));
  const count = (state: PreviewShot["state"]) => preview.shots.filter((s) => s.state === state).length;
  const adds = $derived(count("added"));
  const removes = $derived(count("removed"));
  const size = $derived(preview.shots.length - removes);
  const noun = (n: number) => (n === 1 ? "photo" : "photos");
  const change = $derived([adds && `adds ${adds}`, removes && `removes ${removes}`].filter(Boolean).join(", "));
  const summary = $derived(
    change ? `${size > 1 ? `Burst of ${size} ${noun(size)}` : "No burst"} · ${change}` : "No change",
  );
  // Thumb centers sit half a thumb in from each end, so ticks use the same inset.
  const at = (i: number) => `calc(var(--thumb) / 2 + ${i / last} * (100% - var(--thumb)))`;

  // The strip and the grid draw the same preview while the dialog is open.
  $effect(() => {
    const { members, added, removed } = preview;
    session.burstGapPreview = { members, added, removed };
  });
  onDestroy(() => {
    session.burstGapPreview = null;
    session.burstGapFrom = null;
  });

  // A rescan can add a frame or replace an item. The thumbnail URL carries the mtime, so a new file loads again.
  const byId = $derived(new Map(catalog.items.map((i) => [i.id, i])));
  const CARD = 88;
  const MIN_STEP = 16;
  const MAX_STEP = 52;
  // Above this the fan keeps both edges, where the change happens, and counts the middle.
  const CAP = 24;
  const EDGE = 9;
  const isFrom = (slot: PreviewShot | number) =>
    typeof slot !== "number" && session.burstGapFrom !== null && slot.ids.includes(session.burstGapFrom);
  const slots = $derived.by<(PreviewShot | number)[]>(() => {
    // A shot the stop removes just leaves the fan.
    const all = preview.shots.filter((s) => s.state !== "removed");
    if (all.length <= CAP) return all;
    // The shot the dialog was opened from stays in view, next to the pill, when it is in the middle.
    const from = all.findIndex(isFrom);
    const keep = from >= EDGE && from < all.length - EDGE ? [all[from]] : [];
    return [...all.slice(0, EDGE), all.length - 2 * EDGE - keep.length, ...keep, ...all.slice(-EDGE)];
  });
  // The dot under that shot, said in words.
  const fanLabel = $derived(`${summary}${slots.some(isFrom) ? ", includes the current photo" : ""}`);
  let fanW = $state(0);
  const step = $derived(
    slots.length > 1 ? Math.min(MAX_STEP, Math.max(MIN_STEP, (fanW - CARD) / (slots.length - 1))) : 0,
  );
  // The fan is centered by an offset, not by margins, so every card slides when the count changes.
  const origin = $derived(Math.max(0, (fanW - (slots.length - 1) * step - CARD) / 2));
  // Joiners come in from the side they join on.
  const firstKept = $derived(slots.findIndex((s) => typeof s !== "number" && s.state === "kept"));
  const ms = matchMedia("(prefers-reduced-motion: reduce)").matches ? 0 : 150;
  // Another path can close the dialog too, so an open dialog is also part of the gate.
  const motion = () => (stepping && session.burstGapDialogFor === anchor ? ms : 0);
  const cardIn = (node: Element, x: number) => fly(node, { x, duration: motion(), easing: cubicOut });
  // Svelte keeps the options of an outro, or of a two-way transition, and uses them again for the
  // next run. A function config is read fresh each run, so a close after a step is still instant.
  const cardOut = (node: Element) => () => fly(node, { duration: motion() });
  const pill = (node: Element) => () => fade(node, { duration: motion() });

  // The strip keeps showing through the dim, and the dialog stays out of its way.
  let strip = $state<DOMRect | null>(null);
  const same = (a: DOMRect | null, b: DOMRect | null) =>
    a === b || (!!a && !!b && a.left === b.left && a.top === b.top && a.right === b.right && a.bottom === b.bottom);
  onMount(() => {
    let el: Element | null = null;
    const measure = () => {
      const next = document.querySelector(".filmstrip");
      if (next !== el) {
        if (el) observer.unobserve(el);
        if (next) observer.observe(next);
        el = next;
      }
      const r = next?.getBoundingClientRect() ?? null;
      if (!same(r, strip)) strip = r;
    };
    const observer = new ResizeObserver(measure);
    measure();
    addEventListener("resize", measure);
    // A neighbour panel can move the strip without resizing it, so a slow check covers that.
    const timer = setInterval(measure, 250);
    return () => {
      observer.disconnect();
      removeEventListener("resize", measure);
      clearInterval(timer);
    };
  });
  const hole = $derived(
    strip &&
      `polygon(evenodd, 0 0, 100% 0, 100% 100%, 0 100%, 0 0, ${strip.left}px ${strip.top}px, ${strip.right}px ${strip.top}px, ${strip.right}px ${strip.bottom}px, ${strip.left}px ${strip.bottom}px, ${strip.left}px ${strip.top}px)`,
  );
  // Reserve the strip's side, so the centered dialog never covers it.
  const reserve = $derived.by(() => {
    if (!strip) return "";
    const flat = strip.width >= strip.height;
    const [from, to, room] = flat ? [strip.top, strip.bottom, innerHeight] : [strip.left, strip.right, innerWidth];
    const near = (from + to) / 2 < room / 2;
    return `--strip-${flat ? (near ? "top" : "bottom") : near ? "left" : "right"}: ${near ? to : room - from}px`;
  });

  async function apply() {
    // The first stop is the global gap: drop the override instead of saving one that does nothing.
    if (index === 0) {
      if (current !== null) await session.setBurstOverride(anchor, null);
    } else if (adds + removes !== 0 || current !== null) await session.setBurstOverride(anchor, stops[index]);
    close();
  }

  function onKeydown(e: KeyboardEvent) {
    e.stopPropagation();
    if (e.key === "Escape") close();
  }
</script>

<div
  class="backdrop"
  style="{hole ? `--hole: ${hole}; ` : ''}{reserve}"
  {...dismiss}
  onkeydown={(e) => e.key === "Escape" && close()}
  role="presentation"
>
  <div
    class="dialog"
    use:modalFocus
    onclick={(e) => e.stopPropagation()}
    onkeydown={onKeydown}
    role="dialog"
    aria-labelledby="burst-gap-title"
    tabindex="-1"
  >
    <h2 id="burst-gap-title">Burst gap</h2>
    <p>Set the gap for this burst only.</p>
    <div class="scale" style="--pct: {(index / last) * 100}%">
      <input
        type="range"
        min="0"
        max={last}
        step="1"
        bind:this={range}
        bind:value={() => index, pick}
        aria-label="Gap"
        aria-valuetext="{label(stops[index])},{index === 0 ? ` ${gapName},` : ""} {size > 1 ? `burst of ${size} ${noun(size)}` : "no burst"}{change ? `, ${change}` : ""}"
      />
      <div class="ticks">
        {#each stops as s, i}
          <button class="tick" class:on={i === index} style:left={at(i)} tabindex="-1" onclick={() => {
              pick(i);
              range.focus();
            }}>{label(s)}{#if i === 0}<small>global</small>{/if}</button>
        {/each}
      </div>
    </div>
    <div class="fan" bind:clientWidth={fanW} role="img" aria-label={fanLabel}>
      <div class="lane" style="width: {origin * 2 + (slots.length - 1) * step + CARD}px; --card: {CARD}px; --step: {step}px">
        {#each slots as slot, i (typeof slot === "number" ? "more" : slot.groupId)}
          <span
            class="slot"
            class:from={isFrom(slot)}
            style="--x: {origin + i * step}px"
          >
            {#if typeof slot === "number"}
              <span class="more" transition:pill|global>+{slot} more</span>
            {:else}
              {@const item = byId.get(slot.primaryId)}
              <span class="card" in:cardIn|global={(i < firstKept ? -1 : 1) * 24} out:cardOut|global>
                <span class="face {slot.state}">
                  {#if item}
                    <img alt="" decoding="async" draggable="false" use:gridThumb={{ url: thumbUrl(item), id: item.id, exists: !!item.thumbReady }} />
                  {/if}
                </span>
              </span>
            {/if}
          </span>
        {/each}
      </div>
    </div>
    <div class="actions">
      <button onclick={close}>Cancel</button>
      <button class="primary" onclick={apply}>Apply</button>
    </div>
  </div>
</div>

<style>
  .backdrop {
    position: fixed;
    inset: 0;
    display: flex;
    align-items: center;
    justify-content: center;
    z-index: 100;
    /* The larger of the safe-area inset and the shared edge margin keeps a gutter on phones.
       The strip side adds the room the strip takes. */
    padding: calc(max(var(--inset-top), var(--dialog-edge-margin)) + var(--strip-top, 0px))
      calc(max(var(--inset-right), var(--dialog-edge-margin)) + var(--strip-right, 0px))
      calc(max(var(--inset-bottom), var(--dialog-edge-margin)) + var(--strip-bottom, 0px))
      calc(max(var(--inset-left), var(--dialog-edge-margin)) + var(--strip-left, 0px));
    box-sizing: border-box;
  }

  /* The dim has a hole over the filmstrip, which shows the preview live. The hole also lets
     a click or a wheel turn reach the strip, which the dialog has made inert, so they do nothing. */
  .backdrop {
    clip-path: var(--hole, none);
  }

  .backdrop::before {
    content: "";
    position: absolute;
    inset: 0;
    background: rgba(0, 0, 0, 0.55);
  }

  .dialog {
    position: relative;
    background: var(--surface-2);
    border: 1px solid var(--border-strong);
    border-radius: var(--r-lg);
    padding: 16px 20px;
    box-sizing: border-box;
    width: 560px;
    max-width: 100%;
    outline: none;
  }

  h2 {
    margin: 0 0 8px;
    font-size: 15px;
  }

  p {
    font-size: 13px;
    opacity: 0.7;
  }

  .scale {
    --thumb: 16px;
    margin-top: 4px;
  }

  .ticks {
    position: relative;
    height: 28px;
    font-size: var(--fs-xs);
  }

  .scale input {
    display: block;
    width: 100%;
    height: var(--thumb);
    margin: 2px 0;
    background: transparent;
    appearance: none;
    -webkit-appearance: none;
    cursor: pointer;
  }

  .scale input::-webkit-slider-runnable-track {
    height: 4px;
    border-radius: 2px;
    background: linear-gradient(to right, var(--accent) var(--pct), var(--control) var(--pct));
  }

  .scale input::-webkit-slider-thumb {
    appearance: none;
    -webkit-appearance: none;
    width: var(--thumb);
    height: var(--thumb);
    margin-top: -6px;
    border-radius: 50%;
    border: 2px solid var(--accent);
    background: var(--surface-2);
  }

  /* The ring sits on the thumb: a ring on the whole row would run into the ticks. */
  .scale input:focus-visible {
    outline: none;
  }

  .scale input:focus-visible::-webkit-slider-thumb {
    outline: 2px solid var(--accent);
    outline-offset: 2px;
  }

  .tick {
    position: absolute;
    transform: translateX(-50%);
    white-space: nowrap;
    top: 0;
    padding: 2px 4px;
    border: none;
    background: none;
    font-size: var(--fs-xs);
    opacity: 0.7;
    transition: opacity 0.12s, color 0.12s;
  }

  @media (hover: hover) {
    .tick:hover {
      opacity: 1;
    }
  }

  .tick.on {
    color: var(--accent);
    opacity: 1;
    font-weight: 600;
  }

  /* The first stop is the global gap, so its caption says so. */
  .tick small {
    display: block;
    font-size: 10px;
    font-weight: 400;
    line-height: 1;
    color: #e8e8e8;
    opacity: 0.7;
  }

  /* The fan sits on the dialog itself. It scrolls inside its own box when a narrow screen cannot fit it. */
  .fan {
    margin-top: 2px;
    padding: 8px 0 18px;
    overflow-x: auto;
  }

  .lane {
    position: relative;
    height: var(--card);
    min-width: 100%;
  }

  /* One shot. Each card overlaps the one before, like the deck in the grid. The slot moves,
     the card comes and goes, the face draws it: three layers, so no transform fights another. */
  .slot {
    position: absolute;
    top: 0;
    width: var(--card);
    height: var(--card);
    transform: translateX(var(--x));
    transition: transform var(--dock-motion);
  }

  .card {
    display: block;
    width: 100%;
    height: 100%;
  }

  .face {
    display: block;
    width: 100%;
    height: 100%;
    box-sizing: border-box;
    overflow: hidden;
    border-radius: var(--r-md);
    background: var(--surface-2);
    outline: 1px solid var(--border-strong);
    outline-offset: -1px;
    /* Overlapped cards need a shadow to stay apart on the dialog surface. */
    box-shadow: -4px 0 8px rgb(0 0 0 / 0.28);
    transition: box-shadow var(--dock-motion), outline-color var(--dock-motion);
  }

  .face img {
    width: 100%;
    height: 100%;
    object-fit: cover;
    user-select: none;
  }

  .face:global([data-thumb="pending"]),
  .face:global([data-thumb="loading"]) {
    background: var(--hover);
  }

  .face img:not([src]) {
    visibility: hidden;
  }

  /* The shot the dialog was opened from: a dot under its visible part. The dot is on the slot, so it slides with the card. */
  .slot.from::after {
    content: "";
    position: absolute;
    left: calc(min(var(--step), var(--card)) / 2 - 2.5px);
    top: calc(var(--card) + 6px);
    width: 5px;
    height: 5px;
    border-radius: 50%;
    background: var(--accent);
  }

  /* A joiner is a little brighter than the rest and wears a thin ring, with a soft halo of the same hue. */
  .face.added {
    outline-color: color-mix(in srgb, var(--accent) 80%, transparent);
    box-shadow: -4px 0 8px rgb(0 0 0 / 0.28), 0 0 10px color-mix(in srgb, var(--accent) 22%, transparent);
  }

  .more {
    position: absolute;
    top: calc(50% - 10px);
    padding: 3px 8px;
    border-radius: 999px;
    border: 1px solid var(--border-strong);
    background: var(--control);
    font-size: var(--fs-xs);
    white-space: nowrap;
  }

  .actions {
    display: flex;
    justify-content: flex-end;
    gap: 6px;
    margin-top: 14px;
  }

  button {
    border-radius: var(--r-md);
    border: 1px solid var(--border-strong);
    padding: 8px 10px;
    font-size: 13px;
    font-family: inherit;
    color: #e8e8e8;
    background-color: var(--control);
    cursor: pointer;
  }

  button:hover {
    border-color: var(--accent);
  }

  /* Same primary look as ConfirmDialog's accent button. */
  .primary {
    border-color: transparent;
    background: var(--accent-fill);
    color: #fff;
    font-weight: 600;
  }

  .primary:hover {
    border-color: transparent;
    filter: brightness(1.15);
  }
</style>
