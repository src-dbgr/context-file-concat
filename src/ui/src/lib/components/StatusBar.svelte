<script lang="ts">
  import { appState } from "$lib/stores/app";
  import { post } from "$lib/services/backend";
  import Spinner from "$lib/components/Spinner.svelte";
  import HostTextInput from "$lib/components/HostTextInput.svelte";
  import TokenBudgetInput from "$lib/components/TokenBudgetInput.svelte";
  import { t } from "$lib/i18n";

  // Runes: derived indexing indicator
  const isIndexingInProgress = $derived(
    $appState.is_scanning && !$appState.is_fully_scanned
  );

  // Every edit is an intent that names the one option the user changed; the
  // host applies it and answers with a snapshot.
  function setFlag(
    option: "include_tree_by_default" | "use_relative_paths",
    e: Event
  ) {
    const value = (e.currentTarget as HTMLInputElement).checked;
    post("setConfigOption", { option, value });
  }
</script>

<!-- A landmark (contentinfo): the bar is outside of <main>. -->
<footer id="status-bar" class:indexing={isIndexingInProgress}>
  <details class="status-output-settings">
    <summary>
      <svg
        class="icon icon-closed"
        viewBox="0 0 24 24"
        fill="none"
        stroke="currentColor"
        stroke-width="2"
        stroke-linecap="round"
        stroke-linejoin="round"
      >
        <path
          d="M12.52 20.924c-.87 .262 -1.93 -.152 -2.195 -1.241a1.724 1.724 0 0 0 -2.573 -1.066c-1.543 .94 -3.31 -.826 -2.37 -2.37a1.724 1.724 0 0 0 -1.065 -2.572c-1.756 -.426 -1.756 -2.924 0 -3.35a1.724 1.724 0 0 0 1.066 -2.573c-.94 -1.543 .826 -3.31 2.37 -2.37c1 .608 2.296 .07 2.572 -1.065c.426 -1.756 2.924 -1.756 3.35 0a1.724 1.724 0 0 0 2.573 1.066c1.543 -.94 3.31 .826 2.37 2.37a1.724 1.724 0 0 0 1.065 2.572c1.088 .264 1.502 1.323 1.242 2.192"
        />
        <path d="M19 16v6" /><path d="M22 19l-3 3l-3 -3" /><path
          d="M9 12a3 3 0 1 0 6 0a3 3 0 0 0 -6 0"
        />
      </svg>
      <svg
        class="icon icon-opened"
        viewBox="0 0 24 24"
        fill="none"
        stroke="currentColor"
        stroke-width="2"
        stroke-linecap="round"
        stroke-linejoin="round"
      >
        <path
          d="M12.501 20.93c-.866 .25 -1.914 -.166 -2.176 -1.247a1.724 1.724 0 0 0 -2.573 -1.066c-1.543 .94 -3.31 -.826 -2.37 -2.37a1.724 1.724 0 0 0 -1.065 -2.572c-1.756 -.426 -1.756 -2.924 0 -3.35a1.724 1.724 0 0 0 1.066 -2.573c-.94 -1.543 .826 -3.31 2.37 -2.37c1 .608 2.296 .07 2.572 -1.065c.426 -1.756 2.924 -1.756 3.35 0a1.724 1.724 0 0 0 2.573 1.066c1.543 -.94 3.31 .826 2.37 2.37a1.724 1.724 0 0 0 1.065 2.572c1.074 .26 1.49 1.296 1.252 2.158"
        />
        <path d="M19 22v-6" /><path d="M22 19l-3 -3l-3 3" /><path
          d="M9 12a3 3 0 1 0 6 0a3 3 0 0 0 -6 0"
        />
      </svg>
      {$t("common.output")}
    </summary>

    <div class="settings-content">
      <div class="setting-row">
        <label for="output-dir">{$t("status.dir")}</label>
        <HostTextInput
          id="output-dir"
          value={$appState.config.output_directory ?? ""}
          oncommit={(text) =>
            post("setConfigOption", {
              option: "output_directory",
              value: text === "" ? null : text,
            })}
        />
        <button onclick={() => post("pickOutputDirectory")}
          >{$t("action.browse")}</button
        >
      </div>

      <div class="setting-row">
        <label for="output-filename">{$t("status.filename")}</label>
        <HostTextInput
          id="output-filename"
          value={$appState.config.output_filename}
          oncommit={(value) =>
            post("setConfigOption", { option: "output_filename", value })}
        />
      </div>

      <div class="setting-row">
        <label for="token-budget">{$t("status.tokenBudget")}</label>
        <TokenBudgetInput id="token-budget" />
      </div>

      <div class="setting-row">
        <label>
          <input
            type="checkbox"
            id="include-tree"
            checked={$appState.config.include_tree_by_default}
            onchange={(e) => setFlag("include_tree_by_default", e)}
          />
          {$t("status.includeTree")}
        </label>
        <label>
          <input
            type="checkbox"
            id="relative-paths"
            checked={$appState.config.use_relative_paths}
            onchange={(e) => setFlag("use_relative_paths", e)}
          />
          {$t("status.relativePaths")}
        </label>
      </div>
    </div>
  </details>

  <span class="status-text" role="status" aria-live="polite"
    >{$appState.status_message}</span
  >

  <div
    class="indexing-status"
    style:display={isIndexingInProgress ? "flex" : "none"}
  >
    <Spinner size={16} ariaLabel={$t("status.indexing")} />
    <span>{$t("status.indexing")}</span>
  </div>
</footer>
