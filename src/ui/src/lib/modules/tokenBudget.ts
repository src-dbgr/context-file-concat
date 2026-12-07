/**
 * The budget of tokens as the user writes it and as the field shows it.
 *
 * The host works with a number of tokens; "100k" is a way to write one. Both
 * directions are here, pure, so that what the field shows is read back as the
 * number it stands for.
 */

/** What a text of the budget field means. */
export type ParsedTokenBudget =
  /** A budget of `tokens` tokens; `null`: no budget (the field is empty). */
  | { ok: true; tokens: number | null }
  /** Not a number of tokens. */
  | { ok: false };

const MULTIPLIERS: Record<string, number> = { "": 1, k: 1_000, m: 1_000_000 };

/** A number with an optional fraction and an optional `k` or `M`. */
const BUDGET = /^(\d+(?:[.,]\d+)?)\s*([km]?)$/i;

/** The most tokens the field takes: what a JSON number holds exactly. */
const MAX_TOKENS = Number.MAX_SAFE_INTEGER;

/**
 * Reads a budget: a number of tokens, with `k` for thousands and `M` for
 * millions in either case (`100k`, `1.5M`, `100000`). Digits may be grouped
 * with spaces, underscores or apostrophes (`100 000`). An empty text is no
 * budget. Anything else, a budget of less than one token included, is not a
 * budget.
 */
export function parseTokenBudget(text: string): ParsedTokenBudget {
  const trimmed = text.trim();
  if (trimmed === "") return { ok: true, tokens: null };

  // No lookbehind: the WebView of an older macOS does not know it.
  const match = BUDGET.exec(trimmed.replace(/(\d)[ _'](?=\d)/g, "$1"));
  if (!match) return { ok: false };

  const number = Number(match[1].replace(",", "."));
  const tokens = Math.round(number * MULTIPLIERS[match[2].toLowerCase()]);
  if (!Number.isFinite(tokens) || tokens < 1 || tokens > MAX_TOKENS) {
    return { ok: false };
  }
  return { ok: true, tokens };
}

/**
 * Writes a budget the short way where that is exact (`100k`, `1.5M`) and as
 * its digits otherwise, so that `parseTokenBudget` reads it back as the same
 * number. No budget is the empty text.
 */
export function formatTokenBudget(tokens: number | null): string {
  if (tokens === null) return "";
  if (tokens >= 1_000_000 && tokens % 1_000 === 0) {
    return `${tokens / 1_000_000}M`;
  }
  if (tokens >= 1_000 && tokens % 1_000 === 0) return `${tokens / 1_000}k`;
  return String(tokens);
}
