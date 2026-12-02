import { control, record, uuidText } from "./control";
import { postOwnerOperation } from "./ownerSession";

export type ModelSupplyMode = "api" | "subscription";
export type SupplyPlan = { primary: ModelSupplyMode; backup_sources: string[] };
export type ApiSupplyOption = { id: string; label: string; budgeted: boolean; eligible: boolean; below_cost: boolean };
export type ModelSupplyView = SupplyPlan & { revision: string; subscription_qualified: boolean; api_sources: ApiSupplyOption[] };

function invalid(): never { throw new Error("Invalid supply policy"); }

export function parseModelSupply(data: Record<string, unknown>): ModelSupplyView {
  const { revision, primary, backup_sources, subscription_qualified, api_sources } = data;
  if (typeof revision !== "string" || !/^(0|[1-9]\d{0,18})$/.test(revision)
    || (primary !== "api" && primary !== "subscription") || typeof subscription_qualified !== "boolean"
    || !Array.isArray(backup_sources) || backup_sources.length > 128 || primary === "api" && backup_sources.length
    || !backup_sources.every(v => typeof v === "string" && uuidText.test(v)) || new Set(backup_sources).size !== backup_sources.length
    || !Array.isArray(api_sources) || api_sources.length > 128) return invalid();
  const options = api_sources.map((row): ApiSupplyOption => {
    if (!record(row) || typeof row.id !== "string" || !uuidText.test(row.id)
      || typeof row.label !== "string" || !row.label.trim() || row.label.length > 96 || /\p{Cc}/u.test(row.label)
      || typeof row.budgeted !== "boolean" || typeof row.eligible !== "boolean" || typeof row.below_cost !== "boolean") return invalid();
    return { id: row.id, label: row.label, budgeted: row.budgeted, eligible: row.eligible, below_cost: row.below_cost };
  });
  if (new Set(options.map(row => row.id)).size !== options.length) return invalid();
  return { revision, primary, subscription_qualified, backup_sources, api_sources: options };
}

const path = (id: string) => `admin/models/${id}/supply`;
export const readModelSupply = async (id: string, signal?: AbortSignal) =>
  parseModelSupply(await control(path(id), signal ? { signal } : undefined));
export const changeModelSupply = (id: string, csrf: string, command: SupplyPlan & { operation_id: string; expected_revision: string }) =>
  postOwnerOperation(path(id), csrf, command);
