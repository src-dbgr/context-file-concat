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

/** How many digits of a number `k` and `M` stand for. */
const DIGITS: Record<string, number> = { k: 3, m: 6 };

/** Digits, or digits in groups of three: `100000`, `100 000`, `100'000`, `100,000`, `100.000`. */
const PLAIN = /^(?:\d+|\d{1,3}(?:[ _'\u2019.,]\d{3})+)$/;

/** A number with an optional fraction and `k` or `M`: `100k`, `1.5M`, `1,5 M`. */
const SHORT = /^(\d+)(?:[.,](\d+))?\s*([km])$/i;

/** The most tokens the field takes: what a JSON number holds exactly. */
const MAX_TOKENS = Number.MAX_SAFE_INTEGER;

/**
 * Reads a budget. An empty text is no budget. A budget is written one of two
 * ways, and what a point or a comma means follows from which:
 *
 * - **As its digits** (`100000`), which may stand in groups of three, divided
 *   by a space, an underscore, an apostrophe, a comma or a point (`100 000`,
 *   `100'000`, `100,000`, `100.000`). Without `k` or `M` a point or a comma can
 *   only divide such groups: there is no fraction of a token, so `100,000` is
 *   a hundred thousand in every notation, and `1.5` or `100,00` is nothing.
 * - **With `k` or `M`** in either case (`100k`, `1.5M`), where a point or a
 *   comma begins a fraction (`1,5M` is `1.5M`). The number has to come to
 *   whole tokens: `1.5k` does, `0.0001k` does not. A fraction of exactly three
 *   digits is refused: `100,000k` and `1.500k` look like groups of thousands
 *   as much as like fractions, and the two readings differ by a factor of a
 *   thousand.
 *
 * Anything else, a budget of less than one token included, is not a budget:
 * the field says so instead of guessing.
 */
export function parseTokenBudget(text: string): ParsedTokenBudget {
  const trimmed = text.trim();
  if (trimmed === "") return { ok: true, tokens: null };

  let tokens: number;
  const short = SHORT.exec(trimmed);
  if (short) {
    const [, whole, fraction = "", unit] = short;
    // Three digits behind the sign: a fraction, or a group of thousands?
    if (fraction.length === 3) return { ok: false };
    // In whole tokens from the start: no rounding of a decimal fraction.
    const digits = DIGITS[unit.toLowerCase()];
    if (fraction.length > digits && /[1-9]/.test(fraction.slice(digits))) {
      return { ok: false };
    }
    tokens = Number(whole + fraction.padEnd(digits, "0").slice(0, digits));
  } else if (PLAIN.test(trimmed)) {
    tokens = Number(trimmed.replace(/\D/g, ""));
  } else {
    return { ok: false };
  }
  if (!Number.isSafeInteger(tokens) || tokens < 1 || tokens > MAX_TOKENS) {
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
  // Millions with at most two digits behind the point: with three, the text
  // would be one the field refuses (`1.234M`), so those are thousands.
  if (tokens >= 1_000_000 && tokens % 10_000 === 0) {
    return `${tokens / 1_000_000}M`;
  }
  if (tokens >= 1_000 && tokens % 1_000 === 0) return `${tokens / 1_000}k`;
  return String(tokens);
}
