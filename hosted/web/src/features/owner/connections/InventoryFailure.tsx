import { FailureNotice } from "@shared/ui/FailureNotice";
import { WorkspaceReadFailure } from "@/features/app/WorkspaceFeedback";
import { ControlFailureDetails } from "@/features/ControlFailureDetails";
import { useLocale } from "@/i18n/LocaleProvider";
import type { useOwnerInventory } from "./useOwnerInventory";

type ReadState = Pick<ReturnType<typeof useOwnerInventory>, "inventory" | "readError" | "refreshing" | "refresh">;

export function InventoryFailure({ state: { inventory, readError, refreshing, refresh } }: { state: ReadState }) {
  const { t } = useLocale();
  if (!readError) return null;
  const message = t(readError.key);
  if (inventory !== undefined) return <WorkspaceReadFailure message={message}
    cause={readError.cause} retry={refresh} busy={refreshing} />;
  return <FailureNotice message={message} details={<ControlFailureDetails error={readError.cause} />}>
    <button type="button" className="key-button key-secondary" disabled={refreshing} onClick={refresh}>{t("common.retry")}</button>
  </FailureNotice>;
}
