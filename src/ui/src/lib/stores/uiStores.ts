import { derived } from "svelte/store";
import { appState } from "./app";
import { previewMode } from "./preview";

/**
 * Small, explicit derived stores for commonly-used UI flags.
 * Keeps components declarative and avoids duplicating logic.
 */

export const isScanning = derived(appState, (s) => s.is_scanning);
export const isGenerating = derived(appState, (s) => s.is_generating);
export const isBusy = derived(
  [isScanning, isGenerating],
  ([scan, gen]) => scan || gen,
);

export const hasSelection = derived(
  appState,
  (s) => (s.selected_files_count ?? 0) > 0,
);
/**
 * Whether a document can be asked for: there is something it would be made
 * of, and the host knows what. While the tree is that of the changed files,
 * the files that are gone are part of a document without being selected (it
 * names them, and shows them in the diff), and a document is not made while
 * git is still being asked which files those are: the host would refuse.
 */
export const canGenerate = derived(appState, (s) => {
  const changed = s.changed_files;
  const deleted = changed.enabled ? (changed.summary?.deleted ?? 0) : 0;
  const waitsForGit = changed.enabled && changed.is_pending;
  return (
    !s.is_scanning &&
    !waitsForGit &&
    ((s.selected_files_count ?? 0) > 0 || deleted > 0)
  );
});
export const canSave = derived(previewMode, (m) => m === "generated");

// Optional extras that are useful across the UI
export const isFullyScanned = derived(appState, (s) => s.is_fully_scanned);
export const patternsNeedRescan = derived(
  appState,
  (s) => s.patterns_need_rescan,
);
