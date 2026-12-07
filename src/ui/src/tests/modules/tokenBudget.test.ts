import { describe, it, expect } from "vitest";
import { formatTokenBudget, parseTokenBudget } from "$lib/modules/tokenBudget";

const tokens = (text: string) => {
  const parsed = parseTokenBudget(text);
  return parsed.ok ? parsed.tokens : "not a budget";
};

describe("the budget of tokens as text", () => {
  it("reads a number of tokens, with k and M in either case", () => {
    expect(tokens("100000")).toBe(100_000);
    expect(tokens("100k")).toBe(100_000);
    expect(tokens("100K")).toBe(100_000);
    expect(tokens("1M")).toBe(1_000_000);
    expect(tokens("1.5m")).toBe(1_500_000);
    expect(tokens("1,5 M")).toBe(1_500_000);
    expect(tokens("0.5k")).toBe(500);
    expect(tokens("  32 k ")).toBe(32_000);
    expect(tokens("1")).toBe(1);
  });

  it("reads grouped digits", () => {
    expect(tokens("100 000")).toBe(100_000);
    expect(tokens("100_000")).toBe(100_000);
    expect(tokens("100'000")).toBe(100_000);
  });

  it("reads an empty text as no budget", () => {
    expect(tokens("")).toBeNull();
    expect(tokens("   ")).toBeNull();
  });

  it("refuses what is no number of tokens", () => {
    for (const text of [
      "many",
      "100kb",
      "1MiB",
      "k",
      "-5",
      "1e5",
      "1.2.3",
      "0",
      "0k",
      "0.0001",
      "100 k tokens",
      "99999999999999999999",
    ]) {
      expect(tokens(text), text).toBe("not a budget");
    }
  });

  it("writes a budget so that it is read back as the same number", () => {
    expect(formatTokenBudget(null)).toBe("");
    expect(formatTokenBudget(100_000)).toBe("100k");
    expect(formatTokenBudget(1_000_000)).toBe("1M");
    expect(formatTokenBudget(1_500_000)).toBe("1.5M");
    expect(formatTokenBudget(1_234_000)).toBe("1.234M");
    expect(formatTokenBudget(1_234_567)).toBe("1234567");
    expect(formatTokenBudget(1500)).toBe("1500");
    expect(formatTokenBudget(999)).toBe("999");

    for (const budget of [
      1, 999, 1000, 1500, 32_000, 100_000, 128_000, 1_000_000, 1_234_000,
      1_234_567, 200_000_000, 4_096,
    ]) {
      expect(tokens(formatTokenBudget(budget)), String(budget)).toBe(budget);
    }
  });
});
