import { isHostedModelId } from "@shared/hosted/hostedModels";
import { control, isUuid, record } from "../control";
import { isOrderedPoolMode, isPoolMode, type PoolMode } from "./poolRotation";

interface Dispatches {
  source_id: string;
  source: string;
  model: string;
  requests: number;
}

export interface PoolActivity {
  strategy: PoolMode | null;
  member_order: string[];
  items: Dispatches[];
}

const invalid = (): never => { throw new Error("Invalid pool activity"); };

export function parsePoolActivity(value: unknown): PoolActivity {
  if (!record(value) || (!isPoolMode(value.strategy) && value.strategy !== null)
    || !Array.isArray(value.member_order) || value.member_order.length > 128
    || !value.member_order.every(isUuid)
    || new Set(value.member_order).size !== value.member_order.length || (!isOrderedPoolMode(value.strategy) && value.member_order.length)
    || !Array.isArray(value.items) || value.items.length > 128 || (value.strategy === null && value.items.length))
    return invalid();
  const seen = new Set<string>();
  const items = value.items.map((row: unknown): Dispatches => {
    if (!record(row) || !isUuid(row.source_id)
      || typeof row.source !== "string" || !row.source.trim() || row.source.length > 96 || /\p{Cc}/u.test(row.source)
      || !isHostedModelId(row.model)
      || typeof row.requests !== "number" || !Number.isSafeInteger(row.requests) || row.requests < 1 || row.requests > 128)
      return invalid();
    const key = `${row.source_id}:${row.model}`;
    if (seen.has(key)) return invalid();
    seen.add(key);
    return { source_id: row.source_id, source: row.source, model: row.model, requests: row.requests };
  });
  return { strategy: value.strategy, member_order: value.member_order, items };
}

export async function readPoolActivity(signal: AbortSignal) {
  return parsePoolActivity(await control("admin/pools/activity", { signal }));
}
