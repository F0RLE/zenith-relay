import { control, isUnixMillis, isUuid, record } from "../control";
import type { AutomationAccount, AutomationDraft } from "@shared/automations/automationModels";

const root = "admin/local-accounts/automations";
const kinds = ["quota_full", "weekly"] as const;
const outcomes = ["confirmed", "unconfirmed", "failed"] as const;
export type AutomationSettings = AutomationDraft & { enabled: boolean };
export type AutomationEvent = { atMs: number; outcome: typeof outcomes[number]; model: string | null };
export type AutomationRule = AutomationSettings & { id: string; revision: number; lastEvent?: AutomationEvent };
type Inventory = { rules: AutomationRule[]; accounts: AutomationAccount[] };
type Edit = { revision: number } & ({ action: "edit"; settings: AutomationSettings } | { action: "enable"; enabled: boolean });

async function request(path: string, init: RequestInit): Promise<Inventory> {
  const data = await control(path, init);
  if (!Array.isArray(data.rules) || !Array.isArray(data.accounts)) throw new Error("Invalid automation inventory");
  const rules = data.rules.map((row: unknown): AutomationRule => {
    const kind = record(row) ? kinds.find(value => value === row.kind) : undefined;
    if (!record(row) || !isUuid(row.id) || !isUnixMillis(row.revision) || typeof row.enabled !== "boolean"
      || !kind || !(row.accounts === null || Array.isArray(row.accounts) && row.accounts.every(isUuid))
      || !(row.model === null || typeof row.model === "string")
      || !(row.thresholdBasisPoints === null || typeof row.thresholdBasisPoints === "number"
        && Number.isInteger(row.thresholdBasisPoints) && row.thresholdBasisPoints >= 0 && row.thresholdBasisPoints <= 10_000)) {
      throw new Error("Invalid automation rule");
    }
    const event = row.lastEvent;
    const outcome = record(event) ? outcomes.find(value => value === event.outcome) : undefined;
    const lastEvent = outcome && record(event) && isUnixMillis(event.atMs) && (typeof event.model === "string" || event.model === null)
      ? { outcome, atMs: event.atMs, model: event.model } : undefined;
    return { id: row.id, revision: row.revision, enabled: row.enabled, kind,
      accounts: row.accounts, model: row.model, thresholdBasisPoints: row.thresholdBasisPoints, ...(lastEvent && { lastEvent }) };
  });
  const accounts = data.accounts.map((row: unknown): AutomationAccount => {
    if (!record(row) || !isUuid(row.id) || typeof row.name !== "string" || typeof row.weekly !== "boolean"
      || !Array.isArray(row.models) || !row.models.every((model: unknown) => typeof model === "string")) {
      throw new Error("Invalid automation account");
    }
    return { id: row.id, name: row.name, models: row.models, weekly: row.weekly };
  });
  return { rules, accounts };
}

function mutate(csrf: string, method: string, path: string, payload: AutomationSettings | Edit | { revision: number }) {
  return request(path, { method, headers: { "Content-Type": "application/json", "X-Relay-CSRF": csrf }, body: JSON.stringify(payload) });
}

export const readLocalAutomations = (signal: AbortSignal) => request(root, { signal });
export const createLocalAutomation = (csrf: string, settings: AutomationSettings) => mutate(csrf, "POST", root, settings);
export const updateLocalAutomation = (csrf: string, id: string, edit: Edit) => mutate(csrf, "PUT", `${root}/${id}`, edit);
export const removeLocalAutomation = (csrf: string, { id, revision }: AutomationRule) => mutate(csrf, "DELETE", `${root}/${id}`, { revision });
