import { control, controlResponse, isUuid } from "../control";
import { isNonnegativeI64 } from "../wireDecimal";

export const validProbeInterval = (value: unknown): value is number => typeof value === "number"
  && Number.isInteger(value) && value >= 60 && value <= 7 * 86400 && value % 60 === 0;

const probePath = (source: string) => {
  if (!isUuid(source)) throw new Error("Invalid source ID");
  return `admin/connections/${source}/probe`;
};

export async function readSourceProbe(source: string, signal: AbortSignal) {
  const data = await control(probePath(source), { signal });
  const { interval_s, revision } = data;
  if (data.source_id !== source || !isNonnegativeI64(revision) || !(interval_s === null || validProbeInterval(interval_s)))
    throw new Error("Invalid health-check settings");
  return { interval_s, revision };
}

export async function saveSourceProbe(source: string, csrf: string, revision: string, interval: number | null) {
  if (!isNonnegativeI64(revision) || !(interval === null || validProbeInterval(interval)))
    throw new Error("Invalid health-check interval");
  await controlResponse(probePath(source), {
    method: "PUT", headers: { "X-Relay-CSRF": csrf, "Content-Type": "application/json" },
    body: JSON.stringify({ expected_revision: revision, interval_s: interval }),
  });
}
