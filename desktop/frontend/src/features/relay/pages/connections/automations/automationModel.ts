import type { AccountSummary, RuntimeSnapshot, WakeAutomationInput, WakeTask } from "@/features/relay/api/types";
import type { AutomationAccount, AutomationDraft } from "@shared/automations/automationModels";
import { uniqueModelIds } from "@shared/models/modelCatalog";
import { enabledMemberModels } from "@shared/models/modelSelection";
import { orderModelIdsBySnapshot } from "@/features/relay/modelCatalogSnapshot";

export function automationAccounts(accounts: readonly AccountSummary[]): AutomationAccount[] {
  return accounts.filter(account => account.inPool && account.enabled && !account.draining).map(account => ({
    id: account.id, name: account.label, weekly: true,
    models: enabledMemberModels(account.models, account.allowedModels, account.excludedModels),
  }));
}

export function automationPoolModels(gateway: RuntimeSnapshot["gateway"]) {
  const rawModels = gateway.visibleModelIds.length
    ? gateway.visibleModelIds
    : (gateway.models ?? []).filter((model) => model.enabled).map((model) => model.id);
  return orderModelIdsBySnapshot(uniqueModelIds(rawModels), gateway.models ?? [], gateway.modelCatalog);
}

export function automationSettings(task: WakeTask) {
  return {
    kind: task.trigger.kind, enabled: task.enabled,
    accounts: task.accountSelector.kind === "account_ids" ? task.accountSelector.values : null,
    model: task.modelPolicy.kind === "explicit" ? task.modelPolicy.value : null,
    thresholdBasisPoints: task.weeklyResetRemainingBasisPoints ?? null,
  };
}

export function buildAutomationSubmission(task: WakeTask | null, draft: AutomationDraft): { operationId: string; base: WakeAutomationInput } {
  const weekly = draft.kind === "weekly";
  return {
    operationId: task ? `automation-update-${task.id}` : "automation-create",
    base: {
      enabled: task?.enabled ?? true,
      accountSelector: draft.accounts == null ? { kind: "all_eligible" } : { kind: "account_ids", values: draft.accounts },
      modelPolicy: weekly || !draft.model ? { kind: "lightest_supported" } : { kind: "explicit", value: draft.model },
      trigger: { kind: draft.kind },
      weeklyResetRemainingBasisPoints: weekly ? draft.thresholdBasisPoints : null,
      jitterSeconds: task?.jitterSeconds ?? 0,
      maxAttemptsPerCycle: task?.maxAttemptsPerCycle ?? 1,
    },
  };
}
