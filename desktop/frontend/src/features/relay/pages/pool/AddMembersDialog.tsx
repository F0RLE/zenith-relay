import { useMemo, useRef } from "react";
import { Plus } from "@shared/ui/Icons";
import { useTranslation } from "react-i18next";
import { AccountBadges, Button, Dialog, EmptyState, OptionMenu, accountErrorLabel } from "@/features/relay/components/Ui";
import { PoolPickerRow, PoolPickerTabs, PoolPickerToolbar, usePoolPicker } from "@shared/pool/PoolPicker";
import { accountDisplayPlan } from "@/features/relay/accountRoutes";
import { accountStatusPresentation } from "@/features/relay/accountStatus";
import { sourceErrorDetails } from "@/features/relay/components/sources/sourceError";
import { isPoolAccountCandidate, updatePoolMembership } from "@/features/relay/poolMembership";
import { useRelayState } from "@/features/relay/state/RelayStateProvider";
import { sourcePickerStatus } from "./memberPickerStatus";
import type { TFunction } from "i18next";

function accountPickerStatusLabel({ status, recoveryRequired, clientAuthRequired, displayedErrorCode, quotaStatusLabelKey }: ReturnType<typeof accountStatusPresentation>, t: TFunction) {
  if (recoveryRequired) return t("accounts.recoveryRequiredHint");
  if (displayedErrorCode) return accountErrorLabel(displayedErrorCode, t);
  const operationalLabel = status === "rotation" ? "" : t(`pool.memberStatus.${status}`);
  const detail = quotaStatusLabelKey ? t(quotaStatusLabelKey) : clientAuthRequired ? t("accounts.clientAuthWarning") : "";
  return [detail, operationalLabel].filter(Boolean).join(" · ") || t("sources.status.ready");
}

export function AddMembersDialog({ onClose, onAddSource }: { onClose: () => void; onAddSource: () => void }) {
  const { t, i18n } = useTranslation();
  const { mode, runtime, perform, busy } = useRelayState();
  const addPending = useRef(false);
  const canAddSource = mode === "local";
  const inventory = runtime?.accounts;
  const sourcesInventory = runtime?.sources;
  const unknownPlan = t("common.unknown");
  const entries = useMemo(() => [
    ...(inventory ?? []).filter(isPoolAccountCandidate).map(account => {
      const status = accountStatusPresentation(account);
      return { kind: "account" as const, id: `account:${account.id}`, name: account.label, account, status,
        tone: status.tone, plan: accountDisplayPlan(account, inventory ?? []).planType, search: [account.identityHint] };
    }),
    ...(sourcesInventory ?? []).filter(source => !source.inPool).map(source => ({
      kind: "api" as const, id: `source:${source.id}`, name: source.name, source, search: [source.baseUrl], ...sourcePickerStatus(source),
    })),
  ], [inventory, sourcesInventory]);
  const picker = usePoolPicker(entries, { unknownPlan, locale: i18n.resolvedLanguage ?? i18n.language });
  const { query, setQuery, view, setView, plans, activePlan, accounts, sources, listRef, selected } = picker;
  const selectedCount = selected.length;
  const add = async () => {
    if (addPending.current || !selectedCount) return;
    addPending.current = true;
    try {
      const accountIds = selected.flatMap(item => item.kind === "account" ? [item.account.id] : []);
      const sourceIds = selected.flatMap(item => item.kind === "api" ? [item.source.id] : []);
      const ok = await perform("pool-add-members", () => updatePoolMembership(mode, { accountIds, sourceIds, inPool: true }), "feedback.saved", { backgroundRefresh: true });
      if (ok) onClose();
    } finally {
      addPending.current = false;
    }
  };
  const saving = busy === "pool-add-members";
  const requestClose = () => {
    if (!addPending.current) onClose();
  };
  return <Dialog className="pool-add-dialog" title={t("pool.addMembersTitle")} onClose={requestClose} footer={<>
    <Button variant="secondary" disabled={saving} onClick={requestClose}>{t("common.cancel")}</Button>
    <Button
      variant="primary"
      busy={saving}
      disabled={!selectedCount}
      aria-label={t("pool.addSelected", { count: selectedCount })}
      onClick={() => void add()}
    >
      {t("pool.confirmAdd")}
    </Button>
  </>}>
    <div className="pool-member-picker">
      <aside className="pool-picker-sidebar">
        <PoolPickerTabs label={t("pool.memberTypes")} active={view} select={setView}
          selectedCount={selectedCount ? String(selectedCount) : null} items={{
            all: t("pool.allConnections"), accounts: t("connections.accounts"),
            sources: t("connections.sources"), selected: t("pool.selectedMembers"),
          }} />
        <span className="sr-only" role="status">{t("pool.selectionCount", { count: selectedCount })}</span>
        <Button
          className="pool-picker-new"
          variant="ghost"
          icon={<Plus aria-hidden />}
          aria-label={t("sources.addToPool")}
          disabled={!canAddSource || saving}
          title={!canAddSource ? t("common.unsupported") : undefined}
          onClick={onAddSource}
        >
          {t("pool.newSource")}
        </Button>
      </aside>
      <div className="pool-picker-content">
        <PoolPickerToolbar
          health={picker.health} healthLabel={key => t(`poolHealth.${key}`)}
          search={{ label: t("pool.searchMembers"), placeholder: t("pool.searchMembersPlaceholder"),
            query, onQuery: setQuery }}
          filter={view === "accounts" && plans.length > 1 && <OptionMenu className="pool-picker-plan" label={t("accounts.filterByPlan")} value={activePlan} options={[
            { value: "all", label: t("accounts.allPlans") },
            ...plans.map((plan) => ({ value: plan.id, label: plan.label })),
          ]} onChange={picker.setPlan} />}
          selection={{ ...picker.shown, label: t("pool.selectVisible"), disabled: !picker.canToggleShown || saving, toggle: picker.toggleShown,
            clear: selectedCount > 0 && <Button variant="ghost" disabled={saving} onClick={picker.clear}>{t("accounts.clearSelection")}</Button> }} />
        <div ref={listRef} className="pool-picker-list">
          {accounts.length ? <section aria-label={t("connections.accounts")} className="pool-member-options">
            {accounts.map(item => (
              <PoolPickerRow key={item.id} kind={item.kind}
                status={item.tone}
                statusLabel={accountPickerStatusLabel(item.status, t)}
                name={item.name}
                badge={<AccountBadges planType={item.plan} oauthClientKind={item.account.oauthClientKind} unknown={unknownPlan} />}
                checked={picker.checked(item)}
                disabled={saving}
                onChange={() => picker.toggle(item.id)}
              />
            ))}
          </section> : null}
          {sources.length ? <section aria-label={t("connections.sources")} className="pool-member-options">
            {sources.map(item => (
              <PoolPickerRow key={item.id} kind={item.kind}
                status={item.tone}
                statusLabel={sourceErrorDetails(item.errorCode, t, item.source.catalogIssue)?.summary ?? t(item.tone === "ready" ? "sources.status.ready" : `pool.memberStatus.${item.source.operationalStatus}`)}
                name={item.name}
                detail={item.source.baseUrl}
                checked={picker.checked(item)}
                disabled={saving}
                onChange={() => picker.toggle(item.id)}
              />
            ))}
          </section> : null}
          {!entries.length ? (
            <EmptyState title={t("pool.noAvailableMembers")} description={t("pool.noAvailableMembersHint")} />
          ) : !picker.visibleCount ? (
            <EmptyState
              title={t(view === "selected" && !selectedCount ? "pool.noSelectedMembers" : "pool.noMatchingMembers")}
              description={t(view === "selected" && !selectedCount ? "pool.noSelectedMembersHint" : "pool.noMatchingMembersHint")}
            />
          ) : null}
        </div>
      </div>
    </div>
  </Dialog>;
}
