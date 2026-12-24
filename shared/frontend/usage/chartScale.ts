/** Display scales only: source counters, money and bucket boundaries stay exact. */
export function chartCeiling(values: readonly (number | null)[], unit: string) {
  const maximum = Math.max(0, ...values.filter((value): value is number => value !== null && Number.isFinite(value)));
  const minimumStep = unit === "USD" ? .000001 : unit === "requests" || unit === "tokens" ? 1 : 0;
  if (maximum === 0) return minimumStep ? minimumStep * 2 : 1;
  const rawStep = maximum / 2;
  const magnitude = 10 ** Math.floor(Math.log10(rawStep));
  const factor = [1, 2, 2.5, 5, 10].find(value => value * magnitude >= rawStep)!;
  let step = factor * magnitude;
  if (minimumStep) step = Math.ceil(Number((step / minimumStep).toPrecision(12))) * minimumStep;
  return step * 2;
}

export function chartLinePath(values: readonly (number | null)[], ceiling: number, floor = 0, connectGaps = false) {
  let path = "", connected = false;
  values.forEach((value, index) => {
    if (value === null) {
      if (!connectGaps) connected = false;
      return;
    }
    const x = (index + .5) / values.length * 100;
    const y = (1 - (value - floor) / (ceiling - floor)) * 100;
    path += `${path ? " " : ""}${connected ? "L" : "M"}${x.toFixed(2)} ${y.toFixed(2)}`;
    connected = true;
  });
  return path;
}

/** A signed amount and its percentage must cross zero on the same grid line. */
export function chartScale(series: readonly { values: readonly (number | null)[]; percentage?: boolean }[], unit: string) {
  const measurements = (percentage: boolean) => series.filter(item => !!item.percentage === percentage)
    .flatMap(item => item.values.filter((value): value is number => value !== null));
  const amounts = measurements(false), rates = measurements(true);
  const ceiling = chartCeiling(amounts.map(Math.abs), unit);
  const percentMax = Math.max(100, Math.ceil(Math.max(0, ...rates.map(Math.abs)) / 100) * 100);
  const depth = Math.max(-Math.min(0, ...amounts) / ceiling, -Math.min(0, ...rates) / percentMax);
  const ticks = depth > .5 ? [1, .5, 0, -.5, -1] : depth > 0 ? [1, .5, 0, -.5] : [1, .5, 0];
  return { ceiling, percentMax, ticks, primary: !!amounts.length, rate: !!rates.length };
}
