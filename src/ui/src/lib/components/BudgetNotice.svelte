<script lang="ts">
  /**
   * What a budget of tokens has made of a generated document: how many of the
   * selected files fit, and which were left out. Shown above the document it
   * belongs to; the host sends it once, with that document.
   */
  import type { GenerationSummary } from "$lib/ipc/schema";
  import { formatFileSize } from "$lib/utils";
  import { formatTokenBudget } from "$lib/modules/tokenBudget";
  import { appState } from "$lib/stores/app";
  import { t } from "$lib/i18n";

  type Props = { summary: GenerationSummary };
  let { summary }: Props = $props();

  const budget = $derived(formatTokenBudget(summary.token_budget));
  const total = $derived(summary.embedded_files + summary.over_budget_files);
  const notNamed = $derived(
    summary.over_budget_files - summary.over_budget.length
  );
</script>

<div
  id="budget-notice"
  class="budget-notice"
  class:over={summary.over_budget_files > 0}
  role="status"
>
  {#if summary.over_budget_files === 0}
    <span>{$t("preview.budget.fit", { budget, count: total })}</span>
  {:else}
    <details>
      <summary>
        {$t("preview.budget.over", {
          budget,
          omitted: summary.over_budget_files,
          total,
          size: formatFileSize(summary.over_budget_bytes),
        })}
      </summary>
      <ul id="over-budget-list">
        {#each summary.over_budget as file (file.path)}
          <li title={file.path}>
            <span class="path">{file.path}</span>
            {#if file.size !== null}
              <span class="size">{formatFileSize(file.size)}</span>
            {/if}
          </li>
        {/each}
        {#if notNamed > 0}
          <li class="more">{$t("common.andMore", { count: notNamed })}</li>
        {/if}
      </ul>
    </details>
  {/if}
  <!-- The one thing such a document says otherwise than any other. -->
  {#if $appState.config.include_tree_by_default}
    <p id="budget-tree-note" class="tree-note">{$t("preview.budget.tree")}</p>
  {/if}
</div>

<style>
  .budget-notice {
    margin: var(--space-3) 0;
    padding: var(--space-3) var(--space-5);
    border: 1px solid var(--color-border);
    border-radius: var(--radius-md);
    font-size: var(--text-size-sm);
    color: var(--color-muted);
  }
  .budget-notice.over {
    border-color: var(--alpha-warning-70);
    color: var(--color-warning-text);
  }
  summary {
    cursor: pointer;
  }
  ul {
    margin: var(--space-3) 0 0;
    padding: 0;
    list-style: none;
    max-height: 9em;
    overflow-y: auto;
    color: var(--color-text);
  }
  li {
    display: flex;
    gap: var(--space-5);
    justify-content: space-between;
  }
  .path {
    font-family: var(--font-mono);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .tree-note {
    margin: var(--space-2) 0 0;
    color: var(--color-muted);
  }
  .size,
  .more {
    color: var(--color-muted);
    flex-shrink: 0;
  }
</style>
