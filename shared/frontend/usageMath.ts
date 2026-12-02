export function knownTokenTotal(input: number | null, output: number | null): number | null {
  return input === null || output === null ? null : input + output;
}

export function uncachedInputTokens(input: number | null, read: number | null, written: number | null): number | null {
  if (input === null || read === null || written === null) return null;
  const cached = read + written;
  return cached <= input ? input - cached : null;
}

/** Visible output after the first token, excluding buffered bursts above one token per ms. */
export function measuredGenerationOutputTokens(
  output: number | null, reasoning: number, durationMs: number | null,
): number | null {
  if (output === null || reasoning < 0 || durationMs === null || !Number.isFinite(durationMs)) return null;
  const visible = output - reasoning - 1;
  return visible > 0 && visible <= durationMs ? visible : null;
}

export function tokensPerSecond(output: number | null, durationMs: number | null): number | null {
  if (output === null || output < 0 || !Number.isFinite(output)
    || durationMs === null || durationMs <= 0 || !Number.isFinite(durationMs)) return null;
  return output * 1_000 / durationMs;
}
