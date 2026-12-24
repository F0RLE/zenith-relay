import { useCallback, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { accountMoveStatus, moveAccounts, type AccountMoveStatus } from "@/features/relay/api/accountMove";
import { useConfirm } from "@/features/relay/components/Ui";
import { useRelayState } from "@/features/relay/state/RelayStateProvider";

const operation = "move-local-accounts";

export function useAccountMove() {
  const { mode, busy, perform } = useRelayState();
  const { t } = useTranslation();
  const confirm = useConfirm();
  const [status, setStatus] = useState<AccountMoveStatus>();
  const revision = useRef(0);
  const submitting = useRef(false);
  const reload = useCallback(async () => {
    const ticket = ++revision.current;
    try {
      const result = await accountMoveStatus();
      if (ticket === revision.current) setStatus(result);
    } catch {
      if (ticket === revision.current) setStatus(undefined);
    }
  }, []);
  useEffect(() => {
    if (mode !== "local") return;
    void reload();
    const focus = () => void reload();
    window.addEventListener("focus", focus);
    return () => {
      revision.current++;
      window.removeEventListener("focus", focus);
    };
  }, [mode, reload]);
  const target = mode === "local" ? status?.target : undefined;
  const pending = status?.pending;
  const canResume = !!pending && target?.workspace === pending.workspace && target.origin === pending.origin;

  async function run(ids: string[]) {
    if (!target || submitting.current || busy || (ids.length ? pending : !canResume)) return false;
    submitting.current = true;
    try {
      if (ids.length && !await confirm(t("accountMove.toServerEffect", { count: ids.length, server: target.origin }), {
        title: t("accountMove.toServer"), confirmLabel: t("accountMove.move"),
      })) return false;
      return await perform(operation, () => moveAccounts(target, ids), "accountMove.done", {
        refreshOnError: true, backgroundRefresh: true,
      });
    } finally {
      submitting.current = false;
      void reload();
    }
  }
  return { available: !!target && !pending, pending, canResume, moving: busy === operation, run, reload };
}
