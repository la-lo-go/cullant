<script lang="ts">
  import { session } from "../stores/session.svelte";
  import { catalog } from "../stores/catalog.svelte";
  import { backdropDismiss } from "../backdrop";
  import { modalFocus } from "../modal";
  import { BURST_OVERRIDE_CHOICES, overrideDelta } from "../bursts";

  let { anchor }: { anchor: number } = $props();

  const close = () => (session.burstGapDialogFor = null);
  const dismiss = backdropDismiss(close);

  const gap = session.burstGap.seconds;
  // Settings names the fixed value "Fixed gap"; in adaptive mode the gap comes from the shoot.
  const gapName = session.burstGap.adaptive ? "adaptive gap" : "fixed gap";
  const choices = BURST_OVERRIDE_CHOICES.filter((s) => s > gap);
  const current = session.burstOverrides.find((o) => o.anchor === anchor)?.seconds ?? null;
  const start = choices.findIndex((s) => s >= (current ?? 0));

  let index = $state(Math.max(start, 0));
  const seconds = $derived(choices[index]);
  const delta = $derived(
    overrideDelta(catalog.items, gap, session.burstOverrides, anchor, seconds),
  );

  async function apply() {
    // A no-op on a photo with no override would save an entry that does nothing.
    if (delta !== 0 || current !== null) await session.setBurstOverride(anchor, seconds);
    close();
  }

  async function reset() {
    await session.setBurstOverride(anchor, null);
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
    <label class="row">
      <span>Gap</span>
      <input type="range" min="0" max={choices.length - 1} step="1" bind:value={index} />
      <output>{seconds}&nbsp;s</output>
    </label>
    <p class="delta" aria-live="polite">
      {delta === 0 ? "No change" : `${delta > 0 ? "+" : ""}${delta} ${Math.abs(delta) === 1 ? "photo" : "photos"}`}
    </p>
    <div class="actions">
      {#if current !== null}
        <button class="reset" onclick={reset}>Reset to {gapName}</button>
      {/if}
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

  .row {
    display: flex;
    align-items: center;
    gap: 10px;
    font-size: 13px;
  }

  .row input {
    flex: 1;
    accent-color: var(--accent);
  }

  .row input:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: 2px;
  }

  output {
    min-width: 3ch;
    text-align: right;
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

  .reset {
    margin-right: auto;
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
