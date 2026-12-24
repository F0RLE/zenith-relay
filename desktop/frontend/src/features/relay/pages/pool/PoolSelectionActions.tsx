import { ListMinus, Loader, Pause, Play, RefreshCw, X } from "@shared/ui/Icons";
import { useTranslation } from "react-i18next";
import { relayCommands } from "@/features/relay/api/commands";
import { IconButton, useConfirm } from "@/features/relay/components/Ui";
import type { PoolMember } from "@/features/relay/poolHelpers";
import { updatePoolMembership } from "@/features/relay/poolMembership";
import { useRelayState } from "@/features/relay/state/relayStateContext";
import { poolRefreshTargets } from "./poolSelectionModel";
import { hasPendingCard } from "@shared/accounts/useCardRefreshes";

export function PoolSelectionActions({ members, onClear, onRemoved, onRefresh }: {
  members: readonly PoolMember[];
  onClear: () => void;
  onRemoved: (members: readonly PoolMember[]) => void;
  onRefresh: (targets: ReturnType<typeof poolRefreshTargets>) => Promise<void>;
}) {
  const { t } = useTranslation();
  const { mode, busy, perform, cardRefreshes } = useRelayState();
  const confirm = useConfirm();
  const disabled = Boolean(busy) || mode !== "local";
  const targets = poolRefreshTargets(members);
  const run = (key: string, action: () => Promise<void>, successKey?: string) =>
    perform(key, action, successKey, { backgroundRefresh: true, refreshOnError: true });
  const setEnabled = async (enabled: boolean) => {
    if (disabled) return;
    await run("pool-selected-enabled", async () => {
      for (const member of members.filter((member) => member.enabled !== enabled)) {
        if (member.kind === "account") await relayCommands.setAccountEnabled(member.id, enabled);
        else await relayCommands.setSourceEnabled(member.id, enabled);
      }
    }, "feedback.saved");
  };
  const refreshSelected = async () => {
    if (disabled) return;
    await run("pool-selected-refresh", () => onRefresh(targets));
  };
  const removeSelected = async () => {
    if (disabled || !await confirm(t("pool.removeSelectedConfirm", { count: members.length }), {
      danger: true, confirmLabel: t("pool.removeMember"),
    })) return;
    const ok = await run("pool-selected-remove", async () => {
      await updatePoolMembership(mode, {
        accountIds: members.filter((member) => member.kind === "account").map((member) => member.id),
        sourceIds: members.filter((member) => member.kind === "source").map((member) => member.id),
        inPool: false,
      });
    }, "feedback.saved");
    if (ok) onRemoved(members);
  };
  return <div className="pool-quota-actions pool-selection-actions">
    <IconButton label={t("pool.refreshSelected")} icon={busy === "pool-selected-refresh" ? <Loader className="spin" /> : <RefreshCw aria-hidden />}
      disabled={disabled || hasPendingCard(cardRefreshes, targets.accountIds) || !targets.accountIds.length && !targets.sourceIds.length}
      onClick={() => void refreshSelected()} />
    <IconButton label={t("common.enable")} icon={<Play aria-hidden />} disabled={disabled || members.every((member) => member.enabled)} onClick={() => void setEnabled(true)} />
    <IconButton label={t("common.disable")} icon={<Pause aria-hidden />} disabled={disabled || members.every((member) => !member.enabled)} onClick={() => void setEnabled(false)} />
    <IconButton label={t("pool.removeMember")} icon={<ListMinus aria-hidden />} disabled={disabled} onClick={() => void removeSelected()} />
    <IconButton label={t("accounts.clearSelection")} icon={<X aria-hidden />} disabled={Boolean(busy)} onClick={onClear} />
  </div>;
}
