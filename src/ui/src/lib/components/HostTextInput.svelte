<script lang="ts">
  /**
   * A text field for a value that the host owns.
   *
   * It shows the host's value, but the text being typed is local: snapshots
   * that arrive while the user is editing do not reset it, and neither do
   * those from before the host has processed the edit (see `HostDraft`).
   * The edit is handed to `oncommit` when the field is left or Enter is
   * pressed (the `change` event); the caller sends it as an intent command
   * and returns the name of that command (what `post()` returns). A caller
   * that does not send the text because it is not a value (`false`) leaves
   * it in the field, to be corrected.
   */
  import { untrack } from "svelte";
  import { HostDraft } from "$lib/modules/hostDraft";
  import { appState } from "$lib/stores/app";
  import type { CommandId } from "$lib/ipc/schema";

  type Props = {
    id: string;
    /** The value the host reports. */
    value: string;
    /**
     * Sends the edit; returns what `post()` returned for its command, or
     * `false` if the text was not sent and is to stay as it is.
     */
    oncommit: (value: string) => CommandId | null | false;
    /** Called when the user changes the text. */
    onedit?: () => void;
    placeholder?: string;
    /** The text is not a value (`aria-invalid`). */
    invalid?: boolean;
    /** The id of what describes the field (`aria-describedby`). */
    describedby?: string;
  };
  let {
    id,
    value,
    oncommit,
    onedit,
    placeholder,
    invalid = false,
    describedby,
  }: Props = $props();

  const draft = new HostDraft();
  let text = $state(untrack(() => value));
  /** The text was refused by `oncommit` and stays until it is edited. */
  let refused = false;

  // Runs for every snapshot of the host: shows the host's value unless the
  // draft holds it back.
  $effect(() => {
    const snapshot = $appState;
    void value;
    untrack(() => {
      if (draft.accepts(snapshot)) text = value;
    });
  });

  function commit() {
    const sent = oncommit(text);
    refused = sent === false;
    // A refused text is still being edited: no snapshot replaces it.
    if (sent !== false) draft.sent(sent);
  }

  function onInput() {
    refused = false;
    draft.edit();
    onedit?.();
  }

  // Left without a `change` event: the text is what it was when the field was
  // entered, so there is nothing to send and the host's value applies again.
  function onBlur() {
    if (!draft.isEditing || refused) return;
    draft.reset();
    text = value;
  }
</script>

<input
  type="text"
  {id}
  bind:value={text}
  {placeholder}
  aria-invalid={invalid ? "true" : undefined}
  aria-describedby={describedby}
  oninput={onInput}
  onchange={commit}
  onblur={onBlur}
/>
