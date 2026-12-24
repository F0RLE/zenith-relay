import { isHostedModelId } from "@shared/hosted/hostedModels";
import { sourceWireApis, type GroupProtocols, type SourceWireApi } from "@shared/sources/sourceProtocolBindings";
import { control, isUuid, record } from "../control";
import { isNonnegativeI64 } from "../wireDecimal";

const isWire = (value: unknown): value is SourceWireApi => sourceWireApis.some(wire => wire === value);
const wireList = (value: unknown): value is SourceWireApi[] =>
  Array.isArray(value) && value.length <= sourceWireApis.length && value.every(isWire)
  && new Set(value).size === value.length;
const groupKey = (value: unknown): value is string => typeof value === "string" && /^[a-z0-9][a-z0-9_-]{0,63}$/.test(value);

export type GenerationCatalog = {
  revision: string | null;
  saved: GroupProtocols;
  items: { model: string; group: string | null; wires: SourceWireApi[]; verified_wires?: SourceWireApi[] }[];
};

const path = (source: string) => {
  if (!isUuid(source)) throw new Error("Invalid source ID");
  return `admin/connections/${source}/generation`;
};

export async function readSourceGeneration(source: string, signal: AbortSignal): Promise<GenerationCatalog> {
  const data = await control(path(source), { signal });
  const { group_overrides: saved, revision, items } = data;
  if (data.source_id !== source || !(revision === null || isNonnegativeI64(revision))
    || !record(saved) || !Object.entries(saved).every(([key, wire]) => groupKey(key) && isWire(wire))
    || !Array.isArray(items) || items.length > 512) throw new Error("Invalid source protocols");
  const seen = new Set<string>();
  const rows = items.map((row: unknown) => {
    if (!record(row) || !isHostedModelId(row.model) || seen.has(row.model)
      || !(row.group === null || groupKey(row.group)) || !wireList(row.wires)) throw new Error("Invalid source protocol row");
    const { wires, verified_wires } = row;
    if (verified_wires !== undefined && (!wireList(verified_wires) || !verified_wires.every(wire => wires.includes(wire)))) {
      throw new Error("Invalid verified source protocols");
    }
    seen.add(row.model);
    return { model: row.model, group: row.group, wires, ...(verified_wires !== undefined && { verified_wires }) };
  });
  return { revision, saved: saved as GroupProtocols, items: rows };
}

export async function saveSourceGeneration(source: string, csrf: string, revision: string, choices: GroupProtocols) {
  const data = await control(path(source), {
    method: "POST", headers: { "X-Relay-CSRF": csrf, "Content-Type": "application/json" },
    body: JSON.stringify({ expected_revision: revision, group_overrides: choices }),
  });
  if (data.state !== "saved") throw new Error("Source protocols not saved");
}
