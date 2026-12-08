import { describe, it, expect } from "vitest";
import { validateCommand } from "./helpers";
import { AnyCommandMessageSchema, ConfigOptionSchema } from "$lib/ipc/schema";

const rejects = (command: string, payload: unknown) =>
  expect(
    AnyCommandMessageSchema.safeParse({ command, payload }).success,
    `${command} ${JSON.stringify(payload)}`,
  ).toBe(false);

describe("[IPC Contracts] minimal happy path", () => {
  it("accepts expandCollapseAll with true", () => {
    const p = validateCommand("expandCollapseAll", true);
    expect(p.command).toBe("expandCollapseAll");
  });

  it("accepts expandCollapseAll with false", () => {
    const p = validateCommand("expandCollapseAll", false);
    expect(p.command).toBe("expandCollapseAll");
  });
});

describe("[IPC Contracts] config intents", () => {
  it("accepts one ignore pattern per command", () => {
    for (const name of ["addIgnorePattern", "removeIgnorePattern"] as const) {
      expect(validateCommand(name, { pattern: "node_modules/" })).toEqual({
        command: name,
        payload: { pattern: "node_modules/" },
      });
    }
    expect(validateCommand("clearIgnorePatterns", null).payload).toBeNull();
  });

  it("rejects pattern payloads the backend would not accept", () => {
    for (const name of ["addIgnorePattern", "removeIgnorePattern"]) {
      for (const payload of [
        "*.log",
        null,
        {},
        { pattern: 7 },
        { pattern: "*.log", extra: true },
        { ignore_patterns: ["*.log"] },
      ]) {
        rejects(name, payload);
      }
    }
  });

  it("rejects adding a blank pattern", () => {
    rejects("addIgnorePattern", { pattern: "" });
    rejects("addIgnorePattern", { pattern: "   " });
  });

  it("accepts removing a blank pattern (it can come from an imported config)", () => {
    for (const pattern of ["", "   ", "\t"]) {
      expect(validateCommand("removeIgnorePattern", { pattern })).toEqual({
        command: "removeIgnorePattern",
        payload: { pattern },
      });
    }
  });

  it("accepts every user-editable option with its value type", () => {
    const options = [
      { option: "case_sensitive_search", value: true },
      { option: "remove_empty_directories", value: false },
      { option: "include_tree_by_default", value: true },
      { option: "use_relative_paths", value: false },
      { option: "output_filename", value: "out.txt" },
      { option: "output_directory", value: "/out" },
      { option: "output_directory", value: null },
      { option: "token_budget", value: 100_000 },
      { option: "token_budget", value: null },
    ] as const;

    for (const payload of options) {
      expect(validateCommand("setConfigOption", payload).payload).toEqual(
        payload,
      );
    }
    // Every option of the schema is exercised above.
    expect(new Set(options.map((o) => o.option))).toEqual(
      new Set(ConfigOptionSchema.options.map((o) => o.shape.option.value)),
    );
  });

  it("rejects options the UI must not set and wrong value types", () => {
    for (const payload of [
      null,
      {},
      { option: "case_sensitive_search" },
      { option: "case_sensitive_search", value: "true" },
      { option: "case_sensitive_search", value: true, extra: 1 },
      { option: "output_filename", value: null },
      { option: "output_directory", value: 7 },
      // A budget is a whole number of tokens, at least one, or none.
      { option: "token_budget", value: 0 },
      { option: "token_budget", value: -5 },
      { option: "token_budget", value: 1.5 },
      { option: "token_budget", value: "100k" },
      // Owned by the host: not settable through IPC.
      { option: "window_size", value: [800, 600] },
      { option: "window_position", value: [0, 0] },
      { option: "last_directory", value: "/elsewhere" },
      { option: "max_file_size_mb", value: 1 },
      { option: "tree_ignore_patterns", value: [] },
      { option: "ignore_patterns", value: [] },
    ]) {
      rejects("setConfigOption", payload);
    }
  });

  it("knows no command that replaces the whole config", () => {
    rejects("updateConfig", {
      ignore_patterns: [],
      output_directory: null,
      output_filename: "output.txt",
      case_sensitive_search: false,
      include_tree_by_default: false,
      use_relative_paths: false,
      remove_empty_directories: false,
    });
  });
});

describe("[IPC Contracts] negatives", () => {
  it("rejects expandCollapseAll with non-boolean", () => {
    // @ts-expect-error intentionally invalid
    expect(() => validateCommand("expandCollapseAll", "yes")).toThrowError();
  });
});

describe("[IPC Contracts] only changed files", () => {
  it("accepts an edit of any of the settings, and of none", () => {
    for (const payload of [
      { enabled: true },
      { since: "main" },
      { since: "" },
      { includeDiff: false },
      { enabled: false, since: "v1.2.0", includeDiff: true },
      { since: "x".repeat(256) },
      { since: "feature/\u00fcber-\u{1f600}" },
      {},
    ]) {
      expect(validateCommand("setChangedFiles", payload).payload).toEqual(
        payload,
      );
    }
  });

  it("rejects what the host would: a revision that is none, anything else", () => {
    for (const payload of [
      null,
      "main",
      { enabled: "yes" },
      { since: 7 },
      { since: null },
      { includeDiff: 1 },
      { enabled: true, path: "/elsewhere" },
      // A revision is short and holds no control character.
      { since: "x".repeat(257) },
      { since: "main\n--upload-pack=x" },
      { since: "a\u0000b" },
      { since: "a\tb" },
      { since: "a\u007fb" },
      { since: "a\u0085b" },
    ]) {
      rejects("setChangedFiles", payload);
    }
  });
});
