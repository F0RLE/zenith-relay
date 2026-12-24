export function weeklyResetThresholdBasisPoints(percent: string): number | null {
  const normalized = percent.trim() || "0";
  return /^(?:100|[1-9]?\d)$/.test(normalized) ? Number(normalized) * 100 : null;
}
