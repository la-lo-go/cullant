<script lang="ts">
  import { session } from "../stores/session.svelte";
  import { backdropDismiss } from "../backdrop";
  import { modalFocus } from "../modal";

  let { groupId }: { groupId: number } = $props();

  const dismiss = backdropDismiss(() => (session.recoupleDialogFor = null));

  function onKeydown(e: KeyboardEvent) {
    e.stopPropagation();
    if (e.key === "Escape") session.recoupleDialogFor = null;
  }
</script>

<div
  class="backdrop"
  {...dismiss}
  onkeydown={(e) => e.key === "Escape" && (session.recoupleDialogFor = null)}
  role="presentation"
>
  <div
    class="dialog"
    use:modalFocus
    onclick={(e) => e.stopPropagation()}
    onkeydown={onKeydown}
    role="dialog"
    aria-labelledby="pair-sync-dialog-title"
    tabindex="-1"
  >
    <h2 id="pair-sync-dialog-title">Recouple RAW+JPEG pair</h2>
    <p>
      The two files may have diverged while decoupled. Which state should the
      reunited pair keep?
    </p>
    <div class="options">
      <button onclick={() => session.recouple(groupId, "raw")}>
        Use RAW's state
      </button>
      <button onclick={() => session.recouple(groupId, "jpeg")}>
        Use JPEG's state
      </button>
      <button onclick={() => session.recouple(groupId, "latest")}>
        Use the most recent edit
      </button>
      <button onclick={() => session.recouple(groupId, "none")}>
        Keep each as-is
      </button>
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
    /* Keep a gutter on phones: the larger of the safe-area inset and the shared edge margin. */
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

  .options {
    display: flex;
    flex-direction: column;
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
</style>
