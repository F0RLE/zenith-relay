export function knownTokenTotal(input: number | null, output: number | null): number | null {
  return input === null || output === null ? null : input + output;
}

export function uncachedInputTokens(input: number | null, read: number | null, written: number | null): number | null;
export function uncachedInputTokens(input: bigint | null, read: bigint | null, written: bigint | null): bigint | null;
export function uncachedInputTokens(input: UsageMeasure, read: UsageMeasure, written: UsageMeasure): UsageMeasure {
  if (input === null || read === null || written === null) return null;
  if (input < 0 || read < 0 || written < 0) return null;
  if (typeof input === "bigint" && typeof read === "bigint" && typeof written === "bigint") {
    const remainder = input - read - written;
    return remainder >= 0n ? remainder : null;
  }
  if (typeof input !== "number" || typeof read !== "number" || typeof written !== "number") return null;
  const cached = read + written;
  return cached <= input ? input - cached : null;
}

export type TokenCounters = {
  input: number | null; output: number | null;
  cacheRead: number | null; cacheWrite: number | null; reasoning: number | null;
};

/** Display quantities only. Reasoning and cache are parts of totals, not extra tokens. */
export function requestTokenCounts({ input, output, cacheRead, cacheWrite, reasoning }: TokenCounters) {
  return {
    inputTotal: input, output, cacheRead, cacheWrite, reasoning,
    input: uncachedInputTokens(input, cacheRead, cacheWrite),
    visible: output === null || reasoning === null || reasoning < 0 || reasoning > output ? null : output - reasoning,
    total: knownTokenTotal(input, output),
  };
}

/** Visible output after the first token, excluding buffered bursts above one token per ms. */
export function measuredGenerationOutputTokens(
  output: number | null, reasoning: number, durationMs: number | null,
): number | null {
  if (output === null || reasoning < 0 || durationMs === null || !Number.isFinite(durationMs)) return null;
  const visible = output - reasoning - 1;
  return visible > 0 && visible <= durationMs ? visible : null;
}

type UsageMeasure = number | bigint | null;

export function tokensPerSecond(output: UsageMeasure, durationMs: UsageMeasure): number | null {
  if (output === null || output < 0 || durationMs === null || durationMs <= 0) return null;
  const scaledOutput = typeof output === "bigint" ? Number(output * 1_000n) : output * 1_000;
  const duration = Number(durationMs);
  return Number.isFinite(scaledOutput) && Number.isFinite(duration) ? scaledOutput / duration : null;
}

/** Ratio of paired cache reads to input; missing evidence is not a zero hit rate. */
export function cacheHitRatio(input: UsageMeasure, cached: UsageMeasure): number | null {
  if (input == null || cached == null || input <= 0 || cached < 0 || cached > input) return null;
  const total = Number(input);
  const reads = Number(cached);
  return Number.isFinite(total) && Number.isFinite(reads) ? reads / total : null;
}
