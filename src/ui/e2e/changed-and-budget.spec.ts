import { test, expect, type Page } from "@playwright/test";
import {
  fileNode,
  renderAsHost,
  waitForBridge,
  type AppState,
  type ChangedFiles,
  type TreeNode,
} from "./support/tree";

/**
 * "Only changed files" and the budget of tokens, from the controls to what the
 * host is sent and back to what its answers show.
 *
 * There is no host in these tests: a spec records what the UI posts and plays
 * the snapshots and calls of the host by hand (`renderAsHost`, which validates
 * them like the real ones).
 */

type Posted = { command: string; payload: unknown };

function directory(path: string, children: TreeNode[]): TreeNode {
  return {
    ...fileNode(path, 0),
    is_directory: true,
    is_expanded: true,
    has_children: children.length > 0,
    children,
  };
}

const NO_CHANGED_FILES: ChangedFiles = {
  enabled: false,
  since: "",
  include_diff: false,
  is_pending: false,
  error: null,
  summary: null,
};

/** A directory with four files; nothing is said about changes. */
function withRepo(): AppState {
  return {
    is_scanning: false,
    is_generating: false,
    is_fully_scanned: true,
    patterns_need_rescan: false,
    tree: [
      directory("/repo/src", [
        fileNode("/repo/src/index.ts", 512),
        fileNode("/repo/src/library.ts", 2048),
        fileNode("/repo/src/util.ts", 420),
      ]),
      fileNode("/repo/README.md", 256),
    ],
    current_path: "/repo",
    current_config_filename: null,
    status_message: "Status: Indexing complete. Found 5 visible items.",
    selected_files_count: 0,
    tree_files_count: 4,
    tree_dirs_count: 1,
    search_query: "",
    extension_filter: "",
    content_search_query: "",
    active_ignore_patterns: [],
    config: {
      ignore_patterns: [],
      case_sensitive_search: false,
      include_tree_by_default: true,
      use_relative_paths: true,
      remove_empty_directories: false,
      output_directory: "",
      output_filename: "output.txt",
      token_budget: null,
    },
    changed_files: { ...NO_CHANGED_FILES },
  };
}

/** The same directory as git tells it: two changed files, one that is gone. */
function withChanges(since: string): AppState {
  const state = withRepo();
  state.tree = [
    directory("/repo/src", [
      {
        ...fileNode("/repo/src/index.ts", 640),
        selection_state: "full",
        change: { kind: "modified", renamed_from: null },
      },
      {
        ...fileNode("/repo/src/lib.ts", 2048),
        selection_state: "full",
        change: { kind: "renamed", renamed_from: "src/library.ts" },
      },
    ]),
  ];
  state.tree[0].selection_state = "full";
  state.tree_files_count = 2;
  state.selected_files_count = 2;
  state.status_message = "Status: 3 changed files, 1 of them deleted.";
  state.changed_files = {
    ...NO_CHANGED_FILES,
    enabled: true,
    since,
    summary: {
      added: 0,
      modified: 1,
      renamed: 1,
      untracked: 0,
      deleted: 1,
      deleted_files: ["src/util.ts"],
      left_out: 0,
    },
  };
  return state;
}

/** Records what the UI posts, and opens the app. */
async function open(page: Page): Promise<void> {
  await page.addInitScript(() => {
    const w = window as unknown as {
      __posted: string[];
      ipc: { postMessage: (message: string) => void };
    };
    w.__posted = [];
    w.ipc = { postMessage: (message) => w.__posted.push(message) };
  });
  await page.goto("/?e2e=1");
  await waitForBridge(page);
}

/** The commands posted since this was last asked, without their envelopes. */
async function posted(page: Page): Promise<Posted[]> {
  return page.evaluate(() => {
    const w = window as unknown as { __posted: string[] };
    return w.__posted.splice(0).map((message) => {
      const { command, payload } = JSON.parse(message) as Posted;
      return { command, payload };
    });
  });
}

/** Only the commands a test is about: the tree reports its viewport as well. */
async function postedOf(page: Page, command: string): Promise<unknown[]> {
  return (await posted(page))
    .filter((message) => message.command === command)
    .map((message) => message.payload);
}

const rows = (page: Page) => page.locator(".tree .tree-item-container");

test("only changed files: the switch, the answer of git, a revision, a failure", async ({
  page,
}) => {
  await open(page);
  await renderAsHost(page, withRepo());
  await expect(rows(page)).toHaveCount(5);
  await posted(page);

  // The switch is one intent. Nothing is shown as on before the host says so.
  const only = page.locator("#changed-only");
  await expect(only).not.toBeChecked();
  await only.click();
  expect(await postedOf(page, "setChangedFiles")).toEqual([{ enabled: true }]);

  // The host answers at once: git is being asked, the list is as it was.
  const asking = withRepo();
  asking.changed_files = {
    ...NO_CHANGED_FILES,
    enabled: true,
    is_pending: true,
  };
  await renderAsHost(page, asking);
  await expect(only).toBeChecked();
  await expect(page.locator(".changed-files")).toHaveAttribute(
    "aria-busy",
    "true",
  );
  await expect(rows(page)).toHaveCount(5);

  // The answer: the tree of the changed files, selected, each row with what
  // became of its file; the file that is gone is named beside the switch.
  await renderAsHost(page, withChanges(""));
  await expect(page.locator(".changed-files")).toHaveAttribute(
    "aria-busy",
    "false",
  );
  await expect(rows(page)).toHaveCount(3);
  const index = page.locator('.file-item[data-path="/repo/src/index.ts"]');
  await expect(index.locator(".change-badge")).toHaveText("M");
  await expect(index.locator(".change-badge")).toHaveAttribute(
    "title",
    "modified",
  );
  await expect(index.locator('input[type="checkbox"]')).toBeChecked();
  const renamed = page.locator('.file-item[data-path="/repo/src/lib.ts"]');
  await expect(renamed.locator(".change-badge")).toHaveText("R");
  await expect(renamed).toHaveAttribute(
    "aria-label",
    "lib.ts, renamed from src/library.ts",
  );
  await expect(page.locator("#changed-summary")).toHaveText(
    /3 changed:\s+1 modified, 1 renamed, 1 deleted/,
  );
  await page.locator(".changed-deleted summary").click();
  await expect(page.locator("#changed-deleted-list li")).toHaveText([
    "src/util.ts",
  ]);
  await expect(page.locator("#status-bar .status-text")).toHaveText(
    "Status: 3 changed files, 1 of them deleted.",
  );

  // A revision: git is asked when the field is left, not per key.
  const since = page.locator("#changed-since");
  await since.click();
  await since.pressSequentially("mian");
  expect(await postedOf(page, "setChangedFiles")).toEqual([]);
  await since.press("Enter");
  expect(await postedOf(page, "setChangedFiles")).toEqual([{ since: "mian" }]);

  // It names no commit: the reason stands beside the field, and the list is
  // the whole one again, not an empty one.
  const failed = withRepo();
  failed.status_message = "Status: Changed files not available: no commit";
  failed.changed_files = {
    ...NO_CHANGED_FILES,
    enabled: true,
    since: "mian",
    error: {
      kind: "invalid_revision",
      message:
        "Not a revision the changes can be told from: `mian` (it names no commit of the repository, or one without a common history)",
    },
  };
  await renderAsHost(page, failed);
  const error = page.locator("#changed-error");
  await expect(error).toBeVisible();
  await expect(error).toContainText("Changed files are not available.");
  await expect(error).toContainText("`mian`");
  await expect(since).toHaveAttribute("aria-invalid", "true");
  await expect(since).toHaveValue("mian");
  await expect(rows(page)).toHaveCount(5);
  await expect(page.locator(".change-badge")).toHaveCount(0);
  await expect(page.locator(".toast-list .toast")).toHaveCount(0);

  // Corrected, and at once, before the host has answered, the diff: each edit
  // is one intent that names what has changed and nothing else, so the click
  // does not send the revision of the last snapshot (`mian`) along.
  await since.fill("main");
  await page.locator("#changed-diff").click();
  expect(await postedOf(page, "setChangedFiles")).toEqual([
    { since: "main" },
    { includeDiff: true },
  ]);

  // No document while git is asked: the host has no answer to make it of.
  const askingAgain = withChanges("main");
  askingAgain.changed_files = {
    ...askingAgain.changed_files!,
    include_diff: true,
    is_pending: true,
  };
  await renderAsHost(page, askingAgain);
  await expect(page.locator("#generate-btn")).toBeDisabled();
  const answered = withChanges("main");
  answered.changed_files!.include_diff = true;
  await renderAsHost(page, answered);
  await expect(error).toHaveCount(0);
  await expect(page.locator("#generate-btn")).toBeEnabled();

  // Nothing but a file that is gone: there is no row to select, and a document
  // of it can be asked for all the same.
  const onlyDeleted = withChanges("main");
  onlyDeleted.tree = [];
  onlyDeleted.tree_files_count = 0;
  onlyDeleted.tree_dirs_count = 0;
  onlyDeleted.selected_files_count = 0;
  onlyDeleted.changed_files!.summary = {
    added: 0,
    modified: 0,
    renamed: 0,
    untracked: 0,
    deleted: 1,
    deleted_files: ["src/util.ts"],
    left_out: 0,
  };
  await renderAsHost(page, onlyDeleted);
  await expect(rows(page)).toHaveCount(0);
  await expect(page.locator("#generate-btn")).toBeEnabled();
  await renderAsHost(page, answered);

  // Off again.
  await only.click();
  expect(await postedOf(page, "setChangedFiles")).toEqual([{ enabled: false }]);
  await renderAsHost(page, withRepo());
  await expect(only).not.toBeChecked();
  await expect(page.locator("#changed-since")).toHaveCount(0);
  await expect(rows(page)).toHaveCount(5);
});

test("a token budget: the field, and what a document says was left out", async ({
  page,
}) => {
  await open(page);
  const state = withRepo();
  state.selected_files_count = 4;
  await renderAsHost(page, state);
  await page.locator(".status-output-settings summary").click();
  const budget = page.locator("#token-budget");
  await expect(budget).toHaveValue("");
  await posted(page);

  // A text that is no budget is not sent; the field says so and keeps it.
  await budget.fill("a lot");
  await budget.press("Enter");
  expect(await postedOf(page, "setConfigOption")).toEqual([]);
  await expect(page.locator("#token-budget-error")).toBeVisible();
  await expect(budget).toHaveAttribute("aria-invalid", "true");
  await expect(budget).toHaveValue("a lot");

  // "100k" is a number of tokens for the host.
  await budget.fill("100k");
  await expect(page.locator("#token-budget-error")).toHaveCount(0);
  await budget.press("Enter");
  expect(await postedOf(page, "setConfigOption")).toEqual([
    { option: "token_budget", value: 100000 },
  ]);
  state.config.token_budget = 100000;
  await renderAsHost(page, state);
  await expect(budget).toHaveValue("100k");

  // Generate: the host shows the document with what the budget has left out.
  await page.locator("#generate-btn").click();
  expect(await postedOf(page, "generatePreview")).toEqual([null]);
  await page.evaluate(() => {
    (
      window as unknown as {
        showGeneratedContent: (
          content: string,
          tokens: number,
          id: number,
          summary: unknown,
        ) => void;
      }
    ).showGeneratedContent("# CFC Output\n\n// what fit\n", 98_700, 3, {
      token_budget: 100000,
      embedded_files: 2,
      over_budget_files: 2,
      over_budget_bytes: 3 * 1024 * 1024,
      over_budget: [
        { path: "repo/src/library.ts", size: 2 * 1024 * 1024 },
        { path: "repo/README.md", size: 1024 * 1024 },
      ],
    });
  });
  state.status_message =
    "Status: Token budget 100k: 2 of 4 selected files left out.";
  await renderAsHost(page, state);

  await expect(page.locator("#preview-title")).toContainText(
    /Preview generated/i,
  );
  await expect(page.locator("#preview-panel")).toContainText("98.7K tokens");
  const notice = page.locator("#budget-notice");
  await expect(notice.locator("summary")).toHaveText(
    "Token budget 100k: 2 of 4 selected files left out (3 MB).",
  );
  await notice.locator("summary").click();
  await expect(page.locator("#over-budget-list li .path")).toHaveText([
    "repo/src/library.ts",
    "repo/README.md",
  ]);
  await expect(page.locator("#status-bar .status-text")).toHaveText(
    "Status: Token budget 100k: 2 of 4 selected files left out.",
  );
  await expect(page.locator("#budget-tree-note")).toHaveText(
    "The tree shows the files of the document, not the whole project.",
  );
  // The document is still shown below the open notice.
  await expect(
    page.locator("#editor-container .view-line").first(),
  ).toBeVisible();

  // A document without a budget says nothing about one, and a file preview
  // is no document.
  await page.evaluate(() => {
    (
      window as unknown as {
        showGeneratedContent: (
          content: string,
          tokens: number,
          id: number,
          summary: null,
        ) => void;
      }
    ).showGeneratedContent("// everything\n", 12, 4, null);
  });
  await expect(notice).toHaveCount(0);

  // The budget is cleared with an empty field.
  await budget.fill("");
  await budget.press("Enter");
  expect(await postedOf(page, "setConfigOption")).toEqual([
    { option: "token_budget", value: null },
  ]);
});
