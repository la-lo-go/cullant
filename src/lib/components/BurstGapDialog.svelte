<script lang="ts">
  import { session } from "../stores/session.svelte";
  import { catalog } from "../stores/catalog.svelte";
  import { backdropDismiss } from "../backdrop";
  import { modalFocus } from "../modal";
  import { BURST_OVERRIDE_CHOICES, overrideDelta, resetDelta } from "../bursts";

  let { anchor }: { anchor: number } = $props();

  const close = () => (session.burstGapDialogFor = null);
  const dismiss = backdropDismiss(close);

  const gap = session.burstGap.seconds;
  // Settings names the fixed value "Fixed gap"; in adaptive mode the gap comes from the shoot.
  const gapName = session.burstGap.adaptive ? "adaptive gap" : "fixed gap";
  // The first stop is the global gap itself: it means "no override".
  const stops = [gap, ...BURST_OVERRIDE_CHOICES.filter((s) => s > gap)];
  const label = (s: number) => (s >= 60 ? `${s / 60}\u00a0min` : `${s}\u00a0s`);
  const current = session.burstOverrides.find((o) => o.anchor === anchor)?.seconds ?? null;
  const start = stops.findIndex((s) => s >= (current ?? 0));

  let index = $state(Math.max(start, 0));
  const last = stops.length - 1;
  let range: HTMLInputElement;
  // The first stop applies Reset, which drops every override in the burst, so it counts that.
  const deltaAt = (i: number) =>
    i === 0
      ? resetDelta(catalog.items, gap, session.burstOverrides, anchor)
      : overrideDelta(catalog.items, gap, session.burstOverrides, anchor, stops[i]);
  // One bursts pass per stop is costly on big shoots, so count once, when the dialog opens.
  const deltas = stops.map((_, i) => deltaAt(i));
  const delta = $derived(deltas[index]);
  const count = (d: number) => (d >= 0 ? `+${d}` : `${d}`);
  const noun = (d: number) => (Math.abs(d) === 1 ? "photo" : "photos");
  // Thumb centers sit half a thumb in from each end, so ticks use the same inset.
  const at = (i: number) => `calc(var(--thumb) / 2 + ${i / last} * (100% - var(--thumb)))`;

  async function apply() {
    // The first stop is the global gap: drop the override instead of saving one that does nothing.
    if (index === 0) {
      if (current !== null) await session.setBurstOverride(anchor, null);
    } else if (deltaAt(index) !== 0 || current !== null) await session.setBurstOverride(anchor, stops[index]);
    close();
  }

  function onKeydown(e: KeyboardEvent) {
    e.stopPropagation();
    if (e.key === "Escape") close();
  }
</script>

<div class="backdrop" {...dismiss} onkeydown={(e) => e.key === "Escape" && close()} role="presentation">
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
    <p>Use a longer gap for this burst only. The {gapName} is {gap}&nbsp;s.</p>
    <div class="scale" style="--pct: {(index / last) * 100}%">
      <div class="counts" aria-hidden="true">
        {#each stops as _, i}
          <span class="count" class:zero={deltas[i] === 0} class:on={i === index} style:left={at(i)}>{count(deltas[i])}</span>
        {/each}
      </div>
      <input
        type="range"
        min="0"
        max={last}
        step="1"
        bind:this={range}
        bind:value={index}
        aria-label="Gap"
        aria-valuetext="{label(stops[index])},{index === 0 ? ` ${gapName},` : ""} {delta < 0 ? "removes" : "adds"} {Math.abs(delta)} {noun(delta)}"
      />
      <div class="ticks">
        {#each stops as s, i}
          <button class="tick" class:on={i === index} style:left={at(i)} tabindex="-1" onclick={() => {
              index = i;
              range.focus();
            }}>{label(s)}</button>
        {/each}
      </div>
    </div>
    <p class="delta">{delta === 0 ? "No change" : `${count(delta)} ${noun(delta)}`}</p>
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
    background: rgba(0, 0, 0, 0.55);
    display: flex;
    align-items: center;
    justify-content: center;
    z-index: 100;
    /* The larger of the safe-area inset and the shared edge margin keeps a gutter on phones. */
    padding: max(var(--inset-top), var(--dialog-edge-margin))
      max(var(--inset-right), var(--dialog-edge-margin))
      max(var(--inset-bottom), var(--dialog-edge-margin))
      max(var(--inset-left), var(--dialog-edge-margin));
    box-sizing: border-box;
  }

  .dialog {
    background: var(--surface-2);
    border: 1px solid var(--border-strong);
    border-radius: var(--r-lg);
    padding: 16px 20px;
    width: 380px;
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

  .counts,
  .ticks {
    position: relative;
    height: 18px;
    font-size: var(--fs-xs);
  }

  .count,
  .tick {
    position: absolute;
    transform: translateX(-50%);
    white-space: nowrap;
  }

  .count {
    top: 0;
    opacity: 0.8;
  }

  .count.zero {
    color: var(--text-faint);
    opacity: 1;
  }

  .count.on {
    color: var(--accent);
    opacity: 1;
    font-weight: 600;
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

  /* The ring sits on the thumb: a ring on the whole row would run into the counts. */
  .scale input:focus-visible {
    outline: none;
  }

  .scale input:focus-visible::-webkit-slider-thumb {
    outline: 2px solid var(--accent);
    outline-offset: 2px;
  }

  .tick {
    top: 0;
    padding: 2px 4px;
    border: none;
    background: none;
    font-size: var(--fs-xs);
    opacity: 0.7;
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

  .delta {
    opacity: 1;
    font-weight: 600;
  }

  .actions {
    display: flex;
    justify-content: flex-end;
    gap: 6px;
    margin-top: 10px;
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
