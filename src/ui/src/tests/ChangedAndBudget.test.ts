/* @vitest-environment jsdom */

// "Only changed files" (Sidebar, the rows of the tree) and the budget of tokens
// (StatusBar, the preview).
//
// The host owns both: the UI shows what the last snapshot says and sends one
// intent per edit. The tests play the host by hand, as `ConfigControls.test.ts`
// does: `hostAnswers()` is a snapshot of a host that has processed everything
// the UI has posted so far.

import { describe, it, expect, beforeEach, vi } from "vitest";
import { render, fireEvent } from "@testing-library/svelte";
import { tick } from "svelte";
import Sidebar from "$lib/components/Sidebar.svelte";
import StatusBar from "$lib/components/StatusBar.svelte";
import TreeItem from "$lib/components/TreeItem.svelte";
import BudgetNotice from "$lib/components/BudgetNotice.svelte";
import { get } from "svelte/store";
import { appState } from "$lib/stores/app";
import { canGenerate } from "$lib/stores/uiStores";
import {
  TreeRowSchema,
  UiStateSchema,
  type ChangedFiles,
} from "$lib/ipc/schema";
import type { AppState, Config } from "$lib/types";
import { makeValidTreeRow, makeValidUiState } from "./contracts/factories";
import { validateCommand } from "./contracts/helpers";

vi.mock("$lib/services/backend", () => ({
  post: vi.fn(),
}));
import { post } from "$lib/services/backend";

type Overrides = Partial<Omit<AppState, "config" | "changed_files">> & {
  config?: Partial<Config>;
  changed_files?: Partial<ChangedFiles>;
};

const SESSION = 4711;
let lastPosted = 0;
let processed = 0;

function snapshot(overrides: Overrides = {}): AppState {
  const base = UiStateSchema.parse(makeValidUiState());
  return {
    ...base,
    last_processed_session: processed === 0 ? 0 : SESSION,
    last_processed_seq: processed,
    ...overrides,
    config: { ...base.config, ...overrides.config },
    changed_files: { ...base.changed_files, ...overrides.changed_files },
  };
}

/** The host has processed every command posted so far and sends a snapshot. */
async function hostAnswers(overrides: Overrides = {}) {
  processed = lastPosted;
  appState.set(snapshot(overrides));
  await tick();
}

function input(id: string): HTMLInputElement {
  const el = document.getElementById(id);
  if (!(el instanceof HTMLInputElement)) throw new Error(`no input #${id}`);
  return el;
}

async function typeAndLeave(el: HTMLInputElement, value: string) {
  await fireEvent.input(el, { target: { value } });
  await fireEvent.change(el);
  await fireEvent.blur(el);
}

const posted = () => vi.mocked(post).mock.calls;

/** What was posted is what the schema of its command takes. */
function expectValidCommands() {
  for (const [command, payload] of posted()) {
    expect(() =>
      validateCommand(command as never, (payload ?? null) as never),
    ).not.toThrow();
  }
}

const SUMMARY = {
  added: 1,
  modified: 2,
  renamed: 1,
  untracked: 0,
  deleted: 3,
  deleted_files: ["docs/old.md", "src/gone.rs"],
  left_out: 0,
};

beforeEach(() => {
  lastPosted = 0;
  processed = 0;
  vi.mocked(post).mockReset();
  vi.mocked(post).mockImplementation(() => ({
    session: SESSION,
    seq: ++lastPosted,
  }));
  appState.set(snapshot());
});

describe("Sidebar: only changed files", () => {
  it("is off and shows no further control until it is switched on", () => {
    render(Sidebar);

    expect(input("changed-only").checked).toBe(false);
    expect(input("changed-only").disabled).toBe(false);
    expect(document.getElementById("changed-since")).toBeNull();
    expect(document.getElementById("changed-diff")).toBeNull();
  });

  it("cannot be switched on without a directory", async () => {
    render(Sidebar);
    await hostAnswers({ current_path: "" });

    expect(input("changed-only").disabled).toBe(true);
  });

  it("sends the one setting that has changed, one intent per edit", async () => {
    render(Sidebar);

    await fireEvent.click(input("changed-only"));
    expect(posted()).toEqual([["setChangedFiles", { enabled: true }]]);

    // Nothing is shown as on before the host says so.
    await hostAnswers({ changed_files: { enabled: true, is_pending: true } });
    expect(input("changed-only").checked).toBe(true);

    await fireEvent.click(input("changed-diff"));
    await hostAnswers({
      changed_files: { enabled: true, include_diff: true },
    });
    await typeAndLeave(input("changed-since"), "  main ");
    await hostAnswers({
      changed_files: { enabled: true, include_diff: true, since: "main" },
    });
    await fireEvent.click(input("changed-only"));

    expect(posted().slice(1)).toEqual([
      ["setChangedFiles", { includeDiff: true }],
      ["setChangedFiles", { since: "main" }],
      ["setChangedFiles", { enabled: false }],
    ]);
    expectValidCommands();
  });

  it("does not send a revision of an outdated snapshot along with a click", async () => {
    render(Sidebar);
    await hostAnswers({ changed_files: { enabled: true, since: "v1" } });

    // The revision is typed and committed, and before the host has answered
    // (its snapshot still says `v1`) a checkbox is clicked.
    const since = input("changed-since");
    await fireEvent.input(since, { target: { value: "main" } });
    await fireEvent.change(since);
    await fireEvent.click(input("changed-diff"));
    await fireEvent.click(input("changed-only"));

    expect(posted()).toEqual([
      ["setChangedFiles", { since: "main" }],
      ["setChangedFiles", { includeDiff: true }],
      ["setChangedFiles", { enabled: false }],
    ]);
    // None of them says anything about what it did not change.
    for (const [, payload] of posted().slice(1)) {
      expect(payload).not.toHaveProperty("since");
    }
  });

  it("asks for a revision when its field is left, not per keystroke", async () => {
    render(Sidebar);
    await hostAnswers({ changed_files: { enabled: true } });
    const since = input("changed-since");

    for (const text of ["m", "ma", "mai", "main"]) {
      await fireEvent.input(since, { target: { value: text } });
    }
    expect(posted()).toEqual([]);

    await fireEvent.change(since);
    expect(posted()).toEqual([["setChangedFiles", { since: "main" }]]);
  });

  it("does not send a text that is no revision, and says so at the field", async () => {
    render(Sidebar);
    await hostAnswers({ changed_files: { enabled: true, since: "main" } });
    const since = input("changed-since");

    for (const text of ["x".repeat(257), "main\u0007"]) {
      await typeAndLeave(since, text);
      expect(posted()).toEqual([]);
      expect(since.value).toBe(text);
      expect(since.getAttribute("aria-invalid")).toBe("true");
      expect(since.getAttribute("aria-describedby")).toBe(
        "changed-since-error",
      );
      const error = document.getElementById("changed-since-error")!;
      expect(error.getAttribute("role")).toBe("alert");
      expect(error.textContent).toContain("at most 256 characters");
    }

    // Corrected: the message goes with the first key, the revision is sent.
    await fireEvent.input(since, { target: { value: "v1" } });
    expect(document.getElementById("changed-since-error")).toBeNull();
    expect(since.getAttribute("aria-invalid")).toBeNull();
    await fireEvent.change(since);
    expect(posted()).toEqual([["setChangedFiles", { since: "v1" }]]);
  });

  it("keeps the place of the answer in the accessibility tree while it is empty", () => {
    render(Sidebar);
    const status = document.getElementById("changed-summary")!;
    expect(status.classList.contains("blank")).toBe(true);
    expect(getComputedStyle(status).display).not.toBe("none");
    expect(status.hasAttribute("hidden")).toBe(false);
  });

  it("shows that git is being asked", async () => {
    render(Sidebar);
    await hostAnswers({ changed_files: { enabled: true, is_pending: true } });

    const controls = document.querySelector(".changed-files")!;
    expect(controls.getAttribute("aria-busy")).toBe("true");
    expect(controls.querySelector(".cfc-spinner")).not.toBeNull();
    // Beside the label of the switch, not part of its name.
    expect(controls.querySelector("label .cfc-spinner")).toBeNull();

    await hostAnswers({ changed_files: { enabled: true, summary: SUMMARY } });
    expect(controls.getAttribute("aria-busy")).toBe("false");
    expect(controls.querySelector(".cfc-spinner")).toBeNull();
  });

  it("says what git has answered, and names the files that are gone", async () => {
    render(Sidebar);
    await hostAnswers({ changed_files: { enabled: true, summary: SUMMARY } });

    const summary = document.getElementById("changed-summary")!;
    expect(summary.textContent!.replace(/\s+/g, " ").trim()).toBe(
      "7 changed: 2 modified, 1 added, 1 renamed, 3 deleted",
    );
    const deleted = Array.from(
      document.querySelectorAll("#changed-deleted-list li"),
    ).map((item) => item.textContent!.trim());
    // The host names some of them and counts all of them.
    expect(deleted).toEqual(["docs/old.md", "src/gone.rs", "and 1 more"]);
    expect(document.getElementById("changed-error")).toBeNull();
  });

  it("has the place of the answer before there is one", async () => {
    render(Sidebar);
    // A live region that appears with its text is not read out: it is there
    // from the start, empty.
    const status = () => document.getElementById("changed-summary")!;
    expect(status().getAttribute("role")).toBe("status");
    expect(status().textContent!.trim()).toBe("");

    await hostAnswers({ changed_files: { enabled: true, is_pending: true } });
    expect(status().textContent!.trim()).toBe("");
    await hostAnswers({ changed_files: { enabled: true, summary: SUMMARY } });
    expect(status().textContent).toContain("7 changed:");
  });

  it("counts the changed files that are too large for a row apart", async () => {
    render(Sidebar);
    await hostAnswers({
      changed_files: { enabled: true, summary: { ...SUMMARY, left_out: 2 } },
    });

    expect(
      document
        .getElementById("changed-summary")!
        .textContent!.replace(/\s+/g, " ")
        .trim(),
    ).toBe(
      "7 changed: 2 modified, 1 added, 1 renamed, 3 deleted (2 more too large to embed)",
    );
  });

  it("says where git is run, on the switch", () => {
    render(Sidebar);
    const label = input("changed-only").closest("label")!;
    expect(label.getAttribute("title")).toContain("in the opened directory");
  });

  it("says that nothing has changed", async () => {
    render(Sidebar);
    await hostAnswers({
      changed_files: {
        enabled: true,
        summary: { ...SUMMARY, added: 0, modified: 0, renamed: 0, deleted: 0 },
      },
    });

    expect(document.getElementById("changed-summary")!.textContent).toContain(
      "No changed files.",
    );
    expect(document.getElementById("changed-deleted-list")).toBeNull();
  });

  it("shows why the changed files are not known, beside the field", async () => {
    render(Sidebar);
    const reason =
      "Not a revision the changes can be told from: `nope` (it names no commit)";
    await hostAnswers({
      changed_files: {
        enabled: true,
        since: "nope",
        error: { kind: "invalid_revision", message: reason },
      },
    });

    const error = document.getElementById("changed-error")!;
    expect(error.getAttribute("role")).toBe("alert");
    expect(error.textContent).toContain("Changed files are not available.");
    expect(error.textContent).toContain(reason);
    const since = input("changed-since");
    expect(since.value).toBe("nope");
    expect(since.getAttribute("aria-invalid")).toBe("true");
    expect(since.getAttribute("aria-describedby")).toBe("changed-error");
    expect(
      document.getElementById("changed-summary")!.textContent!.trim(),
    ).toBe("");

    // Without a repository, or without git, the revision is not what is wrong.
    await hostAnswers({
      changed_files: {
        enabled: true,
        since: "nope",
        error: { kind: "git", message: "fatal: not a git repository" },
      },
    });
    expect(document.getElementById("changed-error")!.textContent).toContain(
      "not a git repository",
    );
    expect(input("changed-since").getAttribute("aria-invalid")).toBeNull();
    expect(input("changed-since").getAttribute("aria-describedby")).toBeNull();

    // The next question takes the reason away.
    await hostAnswers({
      changed_files: { enabled: true, since: "main", is_pending: true },
    });
    expect(document.getElementById("changed-error")).toBeNull();
    expect(input("changed-since").getAttribute("aria-invalid")).toBeNull();
  });
});

describe("Generate: what a document of the changed files needs", () => {
  const can = () => get(canGenerate);

  it("needs a selection, as ever", async () => {
    await hostAnswers({ selected_files_count: 0 });
    expect(can()).toBe(false);
    await hostAnswers({ selected_files_count: 2 });
    expect(can()).toBe(true);
  });

  it("waits for git: a question that is open has no answer to make a document of", async () => {
    await hostAnswers({
      selected_files_count: 2,
      changed_files: { enabled: true, is_pending: true, summary: SUMMARY },
    });
    expect(can()).toBe(false);

    await hostAnswers({
      selected_files_count: 2,
      changed_files: { enabled: true, summary: SUMMARY },
    });
    expect(can()).toBe(true);
  });

  it("is offered for files that are gone, which no row can select", async () => {
    const onlyDeleted = {
      ...SUMMARY,
      added: 0,
      modified: 0,
      renamed: 0,
      deleted: 1,
      deleted_files: ["src/gone.rs"],
    };
    await hostAnswers({
      selected_files_count: 0,
      changed_files: { enabled: true, summary: onlyDeleted },
    });
    expect(can()).toBe(true);

    // Not without the switch, and not for nothing at all.
    await hostAnswers({
      selected_files_count: 0,
      changed_files: { enabled: true, summary: { ...onlyDeleted, deleted: 0 } },
    });
    expect(can()).toBe(false);
    await hostAnswers({ selected_files_count: 0 });
    expect(can()).toBe(false);
  });
});

describe("TreeItem: what became of a changed file", () => {
  const row = (change?: NonNullable<AppState["rows"][number]["change"]>) =>
    TreeRowSchema.parse({
      ...makeValidTreeRow("/repo/src/lib.rs"),
      ...(change ? { change } : {}),
    }) as AppState["rows"][number];

  it("shows nothing on a row without a change", () => {
    render(TreeItem, { node: row() });

    expect(document.querySelector(".change-badge")).toBeNull();
    expect(
      document.querySelector('[role="treeitem"]')!.getAttribute("aria-label"),
    ).toBe("lib.rs");
  });

  it.each([
    ["modified", "M", "modified"],
    ["added", "A", "added"],
    ["untracked", "U", "untracked"],
  ] as const)("marks a file that is %s", (kind, letter, text) => {
    render(TreeItem, { node: row({ kind, renamed_from: null }) });

    const badge = document.querySelector(".change-badge")!;
    expect(badge.textContent).toBe(letter);
    expect(badge.getAttribute("title")).toBe(text);
    expect(badge.getAttribute("data-change")).toBe(kind);
    // The letter is for the eye; the row says it in words.
    expect(badge.getAttribute("aria-hidden")).toBe("true");
    expect(
      document.querySelector('[role="treeitem"]')!.getAttribute("aria-label"),
    ).toBe(`lib.rs, ${text}`);
  });

  it("names the path a renamed file had before", () => {
    render(TreeItem, {
      node: row({ kind: "renamed", renamed_from: "src/library.rs" }),
    });

    const badge = document.querySelector(".change-badge")!;
    expect(badge.textContent).toBe("R");
    expect(badge.getAttribute("title")).toBe("renamed from src/library.rs");
    expect(
      document.querySelector('[role="treeitem"]')!.getAttribute("aria-label"),
    ).toBe("lib.rs, renamed from src/library.rs");
  });
});

describe("StatusBar: the budget of tokens", () => {
  it("shows the budget of the host the short way, and none as empty", async () => {
    render(StatusBar);
    expect(input("token-budget").value).toBe("");

    await hostAnswers({ config: { token_budget: 100_000 } });
    expect(input("token-budget").value).toBe("100k");

    await hostAnswers({ config: { token_budget: 1_234_567 } });
    expect(input("token-budget").value).toBe("1234567");
  });

  it("sends the number of tokens the text stands for", async () => {
    render(StatusBar);
    const budget = input("token-budget");

    await typeAndLeave(budget, "100k");
    await hostAnswers({ config: { token_budget: 100_000 } });
    await typeAndLeave(budget, "1.5M");
    await hostAnswers({ config: { token_budget: 1_500_000 } });
    await typeAndLeave(budget, "");

    expect(posted()).toEqual([
      ["setConfigOption", { option: "token_budget", value: 100_000 }],
      ["setConfigOption", { option: "token_budget", value: 1_500_000 }],
      ["setConfigOption", { option: "token_budget", value: null }],
    ]);
    expectValidCommands();
  });

  it("does not send a text that is no budget, and keeps it to be corrected", async () => {
    render(StatusBar);
    await hostAnswers({ config: { token_budget: 100_000 } });
    const budget = input("token-budget");

    await typeAndLeave(budget, "a lot");

    expect(posted()).toEqual([]);
    expect(budget.value).toBe("a lot");
    expect(budget.getAttribute("aria-invalid")).toBe("true");
    const error = document.getElementById("token-budget-error")!;
    expect(error.getAttribute("role")).toBe("alert");
    expect(budget.getAttribute("aria-describedby")).toBe("token-budget-error");
    // A snapshot that arrives meanwhile does not take the text away.
    await hostAnswers({ config: { token_budget: 100_000 } });
    expect(budget.value).toBe("a lot");

    // Corrected: the message goes with the first key, the budget is sent.
    await fireEvent.input(budget, { target: { value: "200k" } });
    expect(document.getElementById("token-budget-error")).toBeNull();
    await fireEvent.change(budget);
    expect(posted()).toEqual([
      ["setConfigOption", { option: "token_budget", value: 200_000 }],
    ]);
  });
});

describe("BudgetNotice: what a budget has left out", () => {
  const summary = {
    token_budget: 100_000,
    embedded_files: 12,
    over_budget_files: 3,
    over_budget_bytes: 5 * 1024 * 1024,
    over_budget: [
      { path: "repo/data/large.csv", size: 4 * 1024 * 1024 },
      { path: "repo/gone.rs", size: null },
    ],
  };

  it("says how many files were left out and names them", () => {
    render(BudgetNotice, { summary });

    const notice = document.getElementById("budget-notice")!;
    expect(notice.getAttribute("role")).toBe("status");
    expect(notice.classList.contains("over")).toBe(true);
    expect(notice.querySelector("summary")!.textContent!.trim()).toBe(
      "Token budget 100k: 3 of 15 selected files left out (5 MB).",
    );
    const files = Array.from(
      document.querySelectorAll("#over-budget-list li"),
    ).map((item) => item.textContent!.replace(/\s+/g, " ").trim());
    expect(files).toEqual([
      "repo/data/large.csv 4 MB",
      "repo/gone.rs",
      "and 1 more",
    ]);
  });

  it("says that the tree of such a document is that of its files", async () => {
    await hostAnswers({ config: { include_tree_by_default: true } });
    render(BudgetNotice, { summary });
    expect(document.getElementById("budget-tree-note")!.textContent).toBe(
      "The tree shows the files of the document, not the whole project.",
    );
  });

  it("says nothing about a tree the document does not have", async () => {
    await hostAnswers({ config: { include_tree_by_default: false } });
    render(BudgetNotice, { summary });
    expect(document.getElementById("budget-tree-note")).toBeNull();
  });

  it("says that everything fit", () => {
    render(BudgetNotice, {
      summary: {
        ...summary,
        over_budget_files: 0,
        over_budget_bytes: 0,
        over_budget: [],
      },
    });

    const notice = document.getElementById("budget-notice")!;
    expect(notice.textContent!.trim()).toBe(
      "Token budget 100k: all 12 selected files fit.",
    );
    expect(notice.classList.contains("over")).toBe(false);
    expect(document.getElementById("over-budget-list")).toBeNull();
  });
});
