<script lang="ts">
  /**
   * "Only changed files": the tree and the generated document are those of
   * the files git tells as changed, in the working tree or since a revision.
   *
   * The host owns all of it (`changed_files` of the snapshot): the settings,
   * whether git is being asked, its answer in numbers and, if there is none,
   * the reason. Every edit is one intent (`setChangedFiles`) that names the
   * one setting that has changed; the host asks git when the settings ask
   * another question, never per keystroke: the revision is sent when its
   * field is left or Enter is pressed.
   */
  import { appState } from "$lib/stores/app";
  import { post } from "$lib/services/backend";
  import { isRevisionText } from "$lib/ipc/schema";
  import HostTextInput from "$lib/components/HostTextInput.svelte";
  import Spinner from "$lib/components/Spinner.svelte";
  import { t } from "$lib/i18n";

  const changed = $derived($appState.changed_files);
  const hasDirectory = $derived(Boolean($appState.current_path));
  const summary = $derived(changed.summary);

  /** The kinds a row can show, in the order they are counted. */
  const KINDS = ["modified", "added", "renamed", "untracked", "deleted"] as const;

  const counted = $derived(
    summary ? KINDS.filter((kind) => summary[kind] > 0) : []
  );
  const total = $derived(
    summary ? KINDS.reduce((sum, kind) => sum + summary[kind], 0) : 0
  );
  const deletedNotNamed = $derived(
    summary ? summary.deleted - summary.deleted_files.length : 0
  );

  // An edit names the one thing that has changed, and the host puts it into
  // its settings. The values of the other two in the last snapshot may be
  // outdated by an edit that is still on its way (a revision that was typed a
  // moment before a checkbox is clicked), so they are not sent along.
  type Edit = { enabled?: boolean; since?: string; includeDiff?: boolean };
  const send = (edit: Edit) => post("setChangedFiles", edit);

  const checked = (e: Event) => (e.currentTarget as HTMLInputElement).checked;

  // Only a revision that names no commit is the fault of what the field
  // holds; without a repository or without git the field is as good as any.
  const invalidRevision = $derived(changed.error?.kind === "invalid_revision");

  // A text the host would refuse as a revision (too long, a control character)
  // is not sent: the field says so and keeps it, as the field of the budget
  // does with a text that is no budget.
  let refusedRevision = $state(false);
  function commitSince(text: string) {
    const since = text.trim();
    refusedRevision = !isRevisionText(since);
    return refusedRevision ? false : send({ since });
  }
</script>

<div class="changed-files" aria-busy={changed.is_pending}>
  <div class="changed-toggle">
    <label title={$t("sidebar.changed.onlyTitle")}>
      <input
        type="checkbox"
        id="changed-only"
        checked={changed.enabled}
        disabled={!hasDirectory}
        onchange={(e) => send({ enabled: checked(e) })}
      />
      {$t("sidebar.changed.only")}
    </label>
    <!-- Beside the label, not in it: the name of the switch stays its name. -->
    {#if changed.is_pending}
      <Spinner size={14} ariaLabel={$t("sidebar.changed.asking")} />
    {/if}
  </div>

  {#if changed.enabled}
    <div class="changed-options">
      <label for="changed-since">{$t("sidebar.changed.since")}</label>
      <HostTextInput
        id="changed-since"
        value={changed.since}
        placeholder={$t("sidebar.changed.sincePlaceholder")}
        invalid={invalidRevision || refusedRevision}
        describedby={refusedRevision
          ? "changed-since-error"
          : invalidRevision
            ? "changed-error"
            : undefined}
        oncommit={commitSince}
        onedit={() => (refusedRevision = false)}
      />
    </div>
    {#if refusedRevision}
      <p id="changed-since-error" class="changed-error" role="alert">
        {$t("sidebar.changed.sinceInvalid")}
      </p>
    {/if}
    <label class="changed-diff">
      <input
        type="checkbox"
        id="changed-diff"
        checked={changed.include_diff}
        onchange={(e) => send({ includeDiff: checked(e) })}
      />
      {$t("sidebar.changed.includeDiff")}
    </label>
  {/if}

  {#if changed.enabled && changed.error}
    <p id="changed-error" class="changed-error" role="alert">
      <strong>{$t("sidebar.changed.unavailable")}</strong>
      {changed.error.message}
    </p>
  {/if}

  <!--
    Always there, so that what git answers is announced when it arrives: a
    live region that appears together with its text is not read out.
  -->
  <p
    id="changed-summary"
    class="changed-summary"
    class:blank={!(changed.enabled && !changed.error && summary)}
    role="status"
  >
    {#if changed.enabled && !changed.error && summary}
      {#if total === 0}
        {$t("sidebar.changed.none")}
      {:else}
        {$t("sidebar.changed.total", { count: total })}
        {counted
          .map((kind) => `${summary[kind]} ${$t(`change.${kind}`)}`)
          .join(", ")}
      {/if}
      {#if summary.left_out > 0}
        {$t("sidebar.changed.leftOut", { count: summary.left_out })}
      {/if}
    {/if}
  </p>

  {#if changed.enabled && !changed.error && summary && summary.deleted > 0}
    <details class="changed-deleted">
      <summary>
        {$t("sidebar.changed.deleted", { count: summary.deleted })}
      </summary>
      <p class="changed-deleted-note">{$t("sidebar.changed.deletedNote")}</p>
      <ul id="changed-deleted-list">
        {#each summary.deleted_files as path (path)}
          <li title={path}>{path}</li>
        {/each}
        {#if deletedNotNamed > 0}
          <li class="more">
            {$t("common.andMore", { count: deletedNotNamed })}
          </li>
        {/if}
      </ul>
    </details>
  {/if}
</div>

<style>
  .changed-files {
    display: flex;
    flex-direction: column;
    gap: var(--space-3);
    margin-top: var(--space-4);
    padding-top: var(--space-4);
    border-top: 1px solid var(--color-border);
  }
  .changed-toggle,
  .changed-toggle label,
  .changed-diff {
    display: flex;
    align-items: center;
    gap: var(--space-3);
  }
  /* Without text it takes no room, and stays what it is: a live region that
     `display: none` would take out of the accessibility tree. The negative
     margin takes back the gap the container puts before it. */
  .changed-summary.blank {
    height: 0;
    margin-top: calc(-1 * var(--space-3));
    overflow: hidden;
  }
  .changed-deleted-note {
    margin: var(--space-2) 0 0;
    color: var(--color-muted);
  }
  .changed-options {
    display: flex;
    align-items: center;
    gap: var(--space-4);
  }
  .changed-options :global(input[type="text"]) {
    flex: 1;
    min-width: 0;
  }
  .changed-error,
  .changed-summary {
    margin: 0;
    font-size: var(--text-size-sm);
    overflow-wrap: anywhere;
  }
  .changed-error {
    color: var(--color-error-text);
  }
  .changed-error strong {
    display: block;
  }
  .changed-summary {
    color: var(--color-muted);
  }
  .changed-deleted {
    font-size: var(--text-size-sm);
  }
  .changed-deleted summary {
    cursor: pointer;
  }
  .changed-deleted ul {
    margin: var(--space-2) 0 0;
    padding-left: var(--space-7);
    max-height: 8em;
    overflow-y: auto;
  }
  .changed-deleted li {
    font-family: var(--font-mono);
    text-decoration: line-through;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .changed-deleted li.more {
    font-family: inherit;
    text-decoration: none;
    color: var(--color-muted);
  }
</style>
