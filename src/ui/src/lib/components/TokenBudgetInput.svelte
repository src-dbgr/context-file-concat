<script lang="ts">
  /**
   * The field of the budget of tokens: the most tokens a generated document
   * may hold, written as the user likes ("100k", "1.5M", "100000"); empty for
   * no budget.
   *
   * The host owns the value (a number of tokens, or none). The field sends
   * what the text means when it is left or Enter is pressed. A text that is
   * no budget is not sent: the field says so and keeps the text, so that it
   * can be corrected.
   */
  import HostTextInput from "$lib/components/HostTextInput.svelte";
  import { appState } from "$lib/stores/app";
  import { post } from "$lib/services/backend";
  import { formatTokenBudget, parseTokenBudget } from "$lib/modules/tokenBudget";
  import type { CommandId } from "$lib/ipc/schema";
  import { t } from "$lib/i18n";

  type Props = { id: string };
  let { id }: Props = $props();

  let invalid = $state(false);

  function commit(text: string): CommandId | null | false {
    const parsed = parseTokenBudget(text);
    invalid = !parsed.ok;
    // Not sent, and not given up: the text stays to be corrected.
    if (!parsed.ok) return false;
    return post("setConfigOption", {
      option: "token_budget",
      value: parsed.tokens,
    });
  }
</script>

<span class="token-budget" class:invalid title={$t("status.tokenBudgetTitle")}>
  <HostTextInput
    {id}
    value={formatTokenBudget($appState.config.token_budget)}
    oncommit={commit}
    placeholder={$t("status.tokenBudgetPlaceholder")}
    {invalid}
    describedby={invalid ? `${id}-error` : undefined}
    onedit={() => (invalid = false)}
  />
  {#if invalid}
    <span id="{id}-error" class="token-budget-error" role="alert"
      >{$t("status.tokenBudgetInvalid")}</span
    >
  {/if}
</span>

<style>
  .token-budget {
    display: flex;
    flex: 1;
    align-items: center;
    gap: var(--space-4);
    min-width: 0;
  }
  .token-budget-error {
    color: var(--color-error-text);
    font-size: var(--text-size-sm);
    white-space: nowrap;
  }
</style>
