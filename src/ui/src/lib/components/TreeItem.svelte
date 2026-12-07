<script lang="ts">
  import type { TreeRow } from "$lib/types";
  import { post } from "$lib/services/backend";
  import { formatFileSize } from "$lib/utils";
  import { toggleDirectory } from "$lib/modules/treeExpansion";
  import { t } from "$lib/i18n";
  import { isMac } from "$lib/platform";

  // Runes props (no `export let` in Svelte 5)
  // A pure row: it shows the row the host sent and posts commands, nothing
  // else. `index` is the position of the row in the list of all rows.
  type Props = {
    node: TreeRow;
    index?: number;
    focused?: boolean;
  };
  let { node, index = 0, focused = false }: Props = $props();

  const level = $derived(node.depth);

  // The key that ignores the row (`Delete`), as the keyboard at hand calls it.
  const deleteKey = $derived(isMac() ? $t("key.deleteMac") : $t("key.delete"));
  const indentWidth = () => level * 21;

  // What became of the file, while the tree is that of the changed files: a
  // letter on the row, spelled out for the pointer and for a screen reader.
  const CHANGE_LETTERS = {
    added: "A",
    modified: "M",
    deleted: "D",
    renamed: "R",
    untracked: "U",
  } as const;
  const changeText = $derived(
    node.change
      ? node.change.renamed_from
        ? $t("change.renamedFrom", { path: node.change.renamed_from })
        : $t(`change.${node.change.kind}`)
      : ""
  );

  // Auswahl-Zustände (nur für Directory relevant)
  const isDirPartial = $derived(
    node.is_directory && node.selection_state === "partial"
  );
  const isDirFull = $derived(
    node.is_directory && node.selection_state === "full"
  );

  function toggleDir() {
    // Expansion is owned by the backend; the next render shows the result.
    toggleDirectory(node);
  }
  function openFile() {
    post("loadFilePreview", node.path);
  }
  function toggleDirCheckbox(e: Event) {
    e.preventDefault();
    post("toggleDirectorySelection", node.path);
  }
  function toggleFileCheckbox(e: Event) {
    e.preventDefault();
    post("toggleSelection", node.path);
  }
  function addIgnore(e: Event) {
    e.stopPropagation();
    post("addIgnorePath", node.path);
  }

  // The row is the one thing of it the keyboard stops at (roving tabindex,
  // see FileTree): its controls have `tabindex="-1"`. They are for the
  // pointer; each has its key on the row (Enter, ArrowRight/ArrowLeft, Space,
  // Delete), which the tree handles.
  //
  // Pointer only. Keys are handled once, by the tree (FileTree's key handler
  // with the roving focus): a key pressed on a focused arrow or name bubbles
  // up to it and acts on the row. A key handler here would act a second time.
  // The checkbox and the ignore button are activated by the browser (Space,
  // and Enter on the button), which arrives here as their click; the tree
  // leaves those keys alone.
</script>

{#if node.is_directory}
  <div
    class="tree-item-container directory-item"
    data-path={node.path}
    data-type="directory"
    data-index={index}
    role="treeitem"
    aria-label={node.name}
    aria-level={level + 1}
    aria-selected="false"
    aria-expanded={node.is_expanded ? "true" : "false"}
    tabindex={focused ? 0 : -1}
  >
    <span style="width: {indentWidth()}px; flex-shrink: 0;"></span>
    <!-- svelte-ignore a11y_click_events_have_key_events (keys: see the script) -->
    <span
      class="arrow {node.is_expanded ? 'expanded' : ''}"
      data-type="directory"
      role="button"
      tabindex="-1"
      aria-label={$t(
        node.is_expanded ? "aria.collapseDirectory" : "aria.expandDirectory",
        { name: node.name }
      )}
      onclick={toggleDir}
    ></span>
    <input
      type="checkbox"
      checked={isDirFull}
      indeterminate={isDirPartial}
      data-indeterminate={isDirPartial ? "true" : "false"}
      onclick={toggleDirCheckbox}
      data-path={node.path}
      data-type="dir-checkbox"
      tabindex="-1"
      aria-label={$t("aria.toggleDirectorySelection")}
    />
    <div class="name-and-button">
      <!-- svelte-ignore a11y_click_events_have_key_events (keys: see the script) -->
      <span
        class="file-name {node.is_match ? 'is-match' : ''}"
        data-path={node.path}
        data-type="label"
        role="button"
        tabindex="-1"
        onclick={toggleDir}
      >
        <svg class="icon" viewBox="0 0 24 24"
          ><path
            d="M4 20h16a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-7.93a2 2 0 0 1-1.66-.9l-.82-1.2A2 2 0 0 0 7.93 3H4a2 2 0 0 0-2 2v13c0 1.1.9 2 2 2Z"
          /></svg
        >
        {node.name}
      </span>
      <button
        class="ignore-btn"
        title={$t("filetree.ignoreDirectoryTitle", { key: deleteKey })}
        aria-label={$t("aria.ignoreDirectory")}
        onclick={addIgnore}
        data-path={node.path}
        data-type="ignore"
        tabindex="-1"
        aria-keyshortcuts="Delete"
      >
        <svg class="icon ignore-icon" viewBox="0 0 24 24"
          ><circle cx="12" cy="12" r="10" /><line
            x1="4.93"
            y1="4.93"
            x2="19.07"
            y2="19.07"
          /></svg
        >
      </button>
    </div>
  </div>
{:else}
  <div
    class="tree-item-container file-item {node.is_previewed ? 'previewed' : ''}"
    data-path={node.path}
    data-index={index}
    role="treeitem"
    aria-label={changeText ? `${node.name}, ${changeText}` : node.name}
    aria-level={level + 1}
    aria-selected={node.is_previewed ? "true" : "false"}
    tabindex={focused ? 0 : -1}
  >
    <span style="width: {indentWidth()}px; flex-shrink: 0;"></span>
    <span class="spacer"></span>
    <input
      type="checkbox"
      checked={node.selection_state === "full"}
      onclick={toggleFileCheckbox}
      data-path={node.path}
      data-type="file-checkbox"
      tabindex="-1"
      aria-label={$t("aria.toggleFileSelection")}
    />
    <div class="name-and-button">
      <!-- svelte-ignore a11y_click_events_have_key_events (keys: see the script) -->
      <span
        class="file-name {node.is_match ? 'is-match' : ''}"
        data-path={node.path}
        data-type="label"
        role="button"
        tabindex="-1"
        onclick={openFile}
      >
        {#if node.is_binary}
          <svg class="icon" viewBox="0 0 24 24"
            ><path
              d="M14.7 6.3a1 1 0 0 0 0 1.4l1.6 1.6a1 1 0 0 0 1.4 0l3.77-3.77a6 6 0 0 1-7.94 7.94l-6.91 6.91a2.12 2.12 0 0 1-3-3l6.91-6.91a6 6 0 0 1 7.94-7.94l-3.76 3.76z"
            /></svg
          >
        {:else}
          <svg class="icon" viewBox="0 0 24 24"
            ><path
              d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z"
            /><polyline points="14,2 14,8 20,8" /><line
              x1="16"
              y1="13"
              x2="8"
              y2="13"
            /><line x1="16" y1="17" x2="8" y2="17" /><polyline
              points="10,9 9,9 8,9"
            /></svg
          >
        {/if}
        {node.name}
      </span>
      <button
        class="ignore-btn"
        title={$t("filetree.ignoreFileTitle", { key: deleteKey })}
        aria-label={$t("aria.ignoreFile")}
        onclick={addIgnore}
        data-path={node.path}
        data-type="ignore"
        tabindex="-1"
        aria-keyshortcuts="Delete"
      >
        <svg class="icon ignore-icon" viewBox="0 0 24 24"
          ><circle cx="12" cy="12" r="10" /><line
            x1="4.93"
            y1="4.93"
            x2="19.07"
            y2="19.07"
          /></svg
        >
      </button>
    </div>
    {#if node.change}
      <span
        class="change-badge change-{node.change.kind}"
        data-change={node.change.kind}
        title={changeText}
        aria-hidden="true">{CHANGE_LETTERS[node.change.kind]}</span
      >
    {/if}
    <span class="file-size">{formatFileSize(node.size)}</span>
  </div>
{/if}
