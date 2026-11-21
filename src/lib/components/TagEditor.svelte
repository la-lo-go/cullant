<script lang="ts">
  import { api, type TaskTag } from "../api";
  import { tags } from "../stores/tags.svelte";
  import Trash2 from "@lucide/svelte/icons/trash-2";
  import Pencil from "@lucide/svelte/icons/pencil";
  import SettingsPanel from "./SettingsPanel.svelte";
  import { COMMANDS, formatKey, isModifierKey, normalizeKey } from "../keyboard/keymap";
  import { keymap } from "../keyboard/dispatcher.svelte";
  import ScrollArea from "./ScrollArea.svelte";

  let { onclose, onback }: { onclose: () => void; onback?: () => void } = $props();

  let newName = $state("");
  let newScope = $state(2);
  let newColor = $state("#7a9bd6");
  let error = $state("");
  let recording = $state<number | null>(null);
  let editing = $state<number | null>(null);
  let editName = $state("");
  let editColor = $state("#888888");
  let saving = $state(false);

  const scopeNames = ["Photos", "Videos", "Both"];

  async function create() {
    const name = newName.trim();
    if (!name) return;
    error = "";
    try {
      await api.createTaskTag(name, null, newScope, newColor);
      newName = "";
      await tags.refresh();
    } catch (e) {
      error = String(e);
    }
  }

  async function remove(tag: TaskTag) {
    error = "";
    try {
      await api.deleteTaskTag(tag.id);
      await tags.refresh();
    } catch (e) {
      error = String(e);
    }
  }

  function edit(tag: TaskTag) {
    recording = null;
    editing = tag.id;
    editName = tag.name;
    editColor = tag.color ?? "#888888";
    error = "";
  }

  function focusName(input: HTMLInputElement) {
    input.focus();
    input.select();
  }

  async function saveEdit() {
    const tag = tags.byId.get(editing ?? -1);
    const name = editName.trim();
    if (!tag || !name || saving) return;
    saving = true;
    error = "";
    try {
      await api.updateTaskTag({ ...tag, name, color: editColor });
      await tags.refresh();
      editing = null;
    } catch (e) {
      error = String(e);
    } finally {
      saving = false;
    }
  }

  async function setScope(tag: TaskTag, e: Event) {
    error = "";
    try {
      await api.updateTaskTag({ ...tag, scope: Number((e.target as HTMLSelectElement).value) });
      await tags.refresh();
    } catch (err) {
      error = String(err);
    }
  }

  function recordShortcut(tag: TaskTag) {
    error = "";
    recording = tag.id;
  }

  /** Menu titles end in an ellipsis; inside a sentence it reads as a typo. */
  function commandName(id: string): string {
    return (COMMANDS.find((item) => item.id === id)?.title ?? id).replace(/…$/, "");
  }

  function shortcutConflict(tag: TaskTag, shortcut: string, fallback: string): string {
    const command = keymap.bindings.get(shortcut) ?? keymap.bindings.get(fallback);
    if (command) {
      return `${formatKey(shortcut)} is used by ${commandName(command)}. Choose another key.`;
    }
    const owner = tags.all.find((item) => item.id !== tag.id && item.shortcut === shortcut);
    return owner ? `${formatKey(shortcut)} is used by task tag "${owner.name}". Choose another key.` : "";
  }

  /** The dispatcher lets a tag win over a default command key, so say which one it hides. */
  function overrides(tag: TaskTag): string {
    const shortcut = tag.shortcut;
    const command = shortcut && (keymap.bindings.get(shortcut) ?? keymap.bindings.get(shortcut.replace("shift+", "")));
    if (!command || keymap.overrides[command] !== undefined) return "";
    return `Overrides ${commandName(command)} (${formatKey(shortcut)})`;
  }

  async function onKeydown(e: KeyboardEvent) {
    if (recording === null) return;
    e.preventDefault();
    e.stopPropagation();
    // A lone modifier press is not a shortcut on its own — keep listening for
    // the next real key so we never store "ctrl+control".
    if (isModifierKey(e)) return;
    const tag = tags.all.find((t) => t.id === recording);
    recording = null;
    if (!tag || e.key === "Escape") return;
    const shortcut = e.key === "Backspace" ? null : normalizeKey(e);
    error = shortcut === null ? "" : shortcutConflict(tag, shortcut, normalizeKey(e, false));
    if (error) return;
    try {
      await api.updateTaskTag({ ...tag, shortcut });
      await tags.refresh();
    } catch (e) {
      error = String(e);
    }
  }

  // The capture handler cancels a recording before Escape can close the dialog.
  function onDialogKeydown(e: KeyboardEvent) {
    e.stopPropagation();
    if (e.key === "Escape") (onback ?? onclose)();
  }
</script>

<SettingsPanel
  title="Task tags"
  {onback}
  {onclose}
  modalOptions={{ isRecording: () => recording !== null }}
  onfocusin={(e) => {
      if (e.target instanceof HTMLInputElement || e.target instanceof HTMLSelectElement) recording = null;
    }}
    onkeydowncapture={(e) => recording !== null && void onKeydown(e)}
  onkeydown={onDialogKeydown}
>
  <div class="content">
    <p class="hint">
      Task tags mark work to do after culling (retouch, trim…). Assign a direct
      shortcut, or use the chord: <b>T</b> then <b>1-9</b> (list order). Backspace
      while recording clears a shortcut.
    </p>

    <ScrollArea>
      <div class="list">
        {#each tags.all as tag, i}
          <span class="dot" style="background: {tag.color ?? '#888'}"></span>
          <span class="name">{i + 1}. {tag.name}</span>
          <select aria-label={`Scope for ${tag.name}`} value={String(tag.scope)} disabled={saving} onchange={(e) => setScope(tag, e)}>
            {#each scopeNames as s, v}
              <option value={String(v)}>{s}</option>
            {/each}
          </select>
          <button class="key" aria-label={`Change ${tag.name} shortcut`} title={`Change shortcut for ${tag.name}`} class:waiting={recording === tag.id} disabled={saving} onclick={() => recordShortcut(tag)}>
            {recording === tag.id ? "press key…" : (tag.shortcut ? formatKey(tag.shortcut) : "—")}
          </button>
          <button class="edit" title="Edit tag" aria-label={`Edit ${tag.name}`} disabled={saving} onclick={() => edit(tag)}><Pencil size={14} /></button>
          <button class="del" title="Delete tag" aria-label={`Delete ${tag.name}`} disabled={saving} onclick={() => remove(tag)}><Trash2 size={14} /></button>
          {#if overrides(tag)}
            <span class="note">{overrides(tag)}</span>
          {/if}
          {#if editing === tag.id}
            <form class="edit-row" onsubmit={(e) => { e.preventDefault(); void saveEdit(); }}>
              <input aria-label="Tag name" use:focusName bind:value={editName} disabled={saving} />
              <input type="color" aria-label="Tag color" bind:value={editColor} disabled={saving} />
              <button type="submit" disabled={!editName.trim() || saving}>{saving ? "Saving…" : "Save"}</button>
              <button type="button" disabled={saving} onclick={() => { editing = null; error = ""; }}>Cancel</button>
            </form>
          {/if}
        {/each}
      </div>
    </ScrollArea>

    <div class="create">
      <input aria-label="New tag name" placeholder="New tag name…" bind:value={newName} onkeydown={(e) => e.key === "Enter" && create()} />
      <select aria-label="New tag scope" bind:value={newScope}>
        {#each scopeNames as s, v}
          <option value={v}>{s}</option>
        {/each}
      </select>
      <input type="color" aria-label="New tag color" bind:value={newColor} title="Tag color" />
      <button onclick={create}>Add</button>
    </div>
    {#if error}<p class="error" role="alert">{error}</p>{/if}
  </div>
</SettingsPanel>

<style>
  .content {
    display: flex;
    flex-direction: column;
    gap: 8px;
    min-height: 0;
    padding: 12px 16px 22px;
    overflow: hidden;
  }

  .hint {
    font-size: 12px;
    opacity: 0.6;
    margin: 0;
  }

  .list {
    display: grid;
    grid-template-columns: auto minmax(0, 1fr) auto auto auto auto;
    gap: 6px 10px;
    align-items: center;
  }

  .dot {
    width: 12px;
    height: 12px;
    border-radius: 50%;
  }

  /* Own row: inside the truncated name cell it vanished on a phone. */
  .note {
    grid-column: 2 / -1;
    font-size: var(--fs-xs);
    opacity: 0.6;
  }

  .name {
    font-size: 13px;
    /* Truncate long tag names instead of forcing the row wider than the panel. */
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .key {
    font-family: Consolas, monospace;
    font-size: 12px;
    min-width: 70px;
  }

  .key.waiting {
    border-color: var(--accent);
    color: var(--accent);
  }

  .create {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    align-items: center;
    border-top: 1px solid var(--border);
    padding-top: 10px;
  }

  .edit-row {
    grid-column: 1 / -1;
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    padding-bottom: 6px;
  }

  .edit-row input:not([type="color"]) {
    flex: 1;
    min-width: 0;
  }

  .create input:not([type="color"]) {
    flex: 1;
    /* Allow the text field to shrink below its content width so the row can
       fit (or wrap cleanly) on a narrow phone rather than overflowing. */
    min-width: 0;
  }

  input,
  select,
  button {
    border-radius: var(--r-md);
    border: 1px solid var(--border-strong);
    padding: 4px 8px;
    font-size: 13px;
    font-family: inherit;
    color: #e8e8e8;
    background-color: var(--control);
  }

  select {
    padding-right: 28px;
  }

  button {
    cursor: pointer;
  }

  button:hover {
    border-color: var(--accent);
  }

  .del,
  .edit {
    display: inline-flex;
    align-items: center;
    opacity: 0.6;
  }

  .error {
    color: var(--danger);
    font-size: 12px;
    margin: 0;
  }

  input[type="color"] {
    padding: 1px 2px;
    width: 34px;
    height: 26px;
  }
</style>
