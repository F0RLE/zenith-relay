import { control, record } from "../control";
import { parseCatalogIdentity, parseCatalogItems } from "../models/catalog";
import { parseAvailability, parseCurrentStatus, parseStatusWindow, type StatusHours } from "../models/modelStatus";

// Reject extra fields at every level, including workspace-only metrics.
function availability(value: unknown, span: number) {
  if (!record(value) || Object.keys(value).length !== 4) throw new Error("Invalid public availability");
  return parseAvailability(value, span);
}

export function parsePublicStatus(data: unknown, hours: StatusHours) {
  if (!record(data) || Object.keys(data).length !== 4) throw new Error("Invalid public status");
  const { span, step, windows, asOf } = parseStatusWindow(data, hours);
  const items = parseCatalogItems(data.items, row => {
    const history = row.history;
    if (Object.keys(row).length !== 6 || !Array.isArray(history) || history.length !== windows.length)
      throw new Error("Invalid public status row");
    const metrics = availability(row.metrics, span);
    const intervals = windows.map((w, i) => ({ ...w, metrics: availability(history[i], step) }));
    for (const key of ["monitoredMs", "operationalMs"] as const)
      if (intervals.reduce((sum, item) => sum + item.metrics[key], 0) !== metrics[key])
        throw new Error("Inconsistent public status coverage");
    return { ...parseCatalogIdentity(row), current: parseCurrentStatus(row, asOf), metrics, intervals };
  }, row => row.model);
  return { items };
}

export const readPublicStatus = async (hours: StatusHours, signal: AbortSignal) =>
  parsePublicStatus(await control(`public/status?hours=${hours}`, { credentials: "omit", signal }), hours);
