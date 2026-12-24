import { useEffect, useState } from "react";
import { ControlError } from "@/api/control";
import { changeFailure } from "@/features/changeFailure";
import { useWorkspaceFeedback } from "@/features/app/WorkspaceFeedback";
import { createLocalAutomation, readLocalAutomations, removeLocalAutomation, updateLocalAutomation,
  type AutomationRule, type AutomationSettings } from "@/api/accounts/localAutomations";
import { redirectOnOwnerUnauthorized } from "@/api/owner/ownerNavigation";
import { useLocale } from "@/i18n/LocaleProvider";
import type { MessageKey } from "@/i18n/types";
import { useOwnerInventory } from "../connections/useOwnerInventory";

const cacheKey = "connections:automations";
type Inventory = Awaited<ReturnType<typeof readLocalAutomations>>;

export function useLocalAutomations(csrf: string, active: boolean) {
  const { t } = useLocale();
  const { success } = useWorkspaceFeedback();
  const { inventory, readError, refreshing, unavailable, busy, refresh, startWrite, finishWrite, acceptSnapshot } =
    useOwnerInventory(readLocalAutomations, { active, cacheKey, pollMs: 15_000 });
  const [error, setError] = useState<MessageKey>();
  useEffect(() => {
    if (!active) setError(undefined);
  }, [active]);

  async function mutate(run: () => Promise<Inventory>) {
    if (unavailable || !startWrite()) return false;
    setError(undefined);
    try {
      acceptSnapshot(await run());
      success(t("feedback.saved"));
      return true;
    } catch (cause) {
      const code = cause instanceof ControlError ? cause.code : undefined;
      if (!redirectOnOwnerUnauthorized(cause)) setError(code === "local_automation_targets_changed" ? "automations.targetsChanged"
        : code === "local_automation_changed" || cause instanceof ControlError && cause.status === 404 ? "automations.changed"
          : code === "local_automation_limit" ? "automations.limit" : changeFailure(cause, "automations.changeFailed"));
      refresh();
      return false;
    } finally {
      finishWrite();
    }
  }

  return {
    rules: inventory?.rules, accounts: inventory?.accounts ?? [], refresh: { run: refresh, disabled: refreshing || busy },
    busy, unavailable, readState: { inventory, readError, refreshing: refreshing || busy, refresh },
    error: error && t(error), clearError: () => setError(undefined),
    onSave: (rule: AutomationRule | undefined, settings: AutomationSettings) => mutate(() => rule
      ? updateLocalAutomation(csrf, rule.id, { action: "edit", revision: rule.revision, settings })
      : createLocalAutomation(csrf, settings)),
    onEnable: (rule: AutomationRule, enabled: boolean) => mutate(() =>
      updateLocalAutomation(csrf, rule.id, { action: "enable", revision: rule.revision, enabled })),
    onRemove: (rule: AutomationRule) => mutate(() => removeLocalAutomation(csrf, rule)),
  };
}
