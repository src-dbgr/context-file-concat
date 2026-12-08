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

  it("reads digits in groups of three, whatever divides them", () => {
    for (const text of [
      "100 000",
      "100_000",
      "100'000",
      "100\u2019000",
      "100,000",
      "100.000",
    ]) {
      expect(tokens(text), text).toBe(100_000);
    }
    expect(tokens("1'234'567")).toBe(1_234_567);
    expect(tokens("1,234,567")).toBe(1_234_567);
    expect(tokens("1.000")).toBe(1000);
  });

  it("takes a point or a comma for a fraction only before k or M", () => {
    // Without a unit there is no fraction of a token: not rounded, refused.
    for (const text of [
      "1.5",
      "1,5",
      "100,00",
      "100.0",
      "1.0000",
      "12,34,567",
    ]) {
      expect(tokens(text), text).toBe("not a budget");
    }
    expect(tokens("1.5k")).toBe(1500);
    expect(tokens("1,5k")).toBe(1500);
    expect(tokens("1.25M")).toBe(1_250_000);
    expect(tokens("0.01k")).toBe(10);
    expect(tokens("1.234567M")).toBe(1_234_567);
    // A fraction that comes to no whole number of tokens is none.
    for (const text of ["1.2345k", "0.0001k", "1.2345678M"]) {
      expect(tokens(text), text).toBe("not a budget");
    }
    // Exactly three digits behind the sign and a unit: a fraction (1500) or a
    // group of thousands (1,500,000)? Refused rather than guessed.
    for (const text of ["1.500k", "100,000k", "1.234M", "0.001k", "1,000 M"]) {
      expect(tokens(text), text).toBe("not a budget");
    }
    // Groups divided by a space and a unit do not go together either.
    expect(tokens("1 000k")).toBe("not a budget");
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
    expect(formatTokenBudget(1_234_000)).toBe("1234k");
    expect(formatTokenBudget(1_230_000)).toBe("1.23M");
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
