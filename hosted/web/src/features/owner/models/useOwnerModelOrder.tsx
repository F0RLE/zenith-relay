import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { FailureNotice } from "@shared/ui/FailureNotice";
import { sameSnapshot } from "@shared/collections/sameSnapshot";
import { maxCatalogOrderModels, readModelDisplayOrder, saveModelDisplayOrder, type ModelDisplayOrder, type OwnerCatalogModel } from "@/api/models/catalog";
import { readControlOnce } from "@/api/control";
import { redirectOnOwnerUnauthorized } from "@/api/owner/ownerNavigation";
import { useLocale } from "@/i18n/LocaleProvider";
import { useWorkspaceFeedback, WorkspaceReadFailure } from "@/features/app/WorkspaceFeedback";
import { groupCatalogCompanies, moveCatalogBlock, type CatalogMove } from "@/features/models/catalogOrder";
import { useControlEdits } from "./useControlEdits";

type OrderIntent = { type: "move"; move: CatalogMove; after: boolean } | { type: "reset" };

function orderGroups(items: readonly OwnerCatalogModel[]) {
  return groupCatalogCompanies(items.map(({ model, publisher }) => ({ id: model, publisher })));
}

export function useOwnerModelOrder({ paidModels, localAccounts, csrf, blocked, editable, active }: {
  paidModels: ReadonlySet<string>; localAccounts: boolean;
  csrf: string; blocked: boolean; editable: boolean; active: boolean;
}) {
  const { t } = useLocale();
  const [layout, setLayout] = useState<ModelDisplayOrder>();
  const [failed, setFailed] = useState(false);
  const [intent, setIntent] = useState<OrderIntent>();
  const { success } = useWorkspaceFeedback();
  const { gate, reload, busy, refresh, startWrite, finishWrite } = useControlEdits();
  const restoreFocus = useRef<HTMLButtonElement | null>(null);
  // Wait for React to re-enable the trigger, not just the next browser frame.
  useLayoutEffect(() => {
    if (busy) return;
    const button = restoreFocus.current;
    restoreFocus.current = null;
    if (!active || !button?.isConnected || button.disabled ||
      document.activeElement !== document.body && document.activeElement !== button) return;
    button.focus({ preventScroll: true });
    button.scrollIntoView({ block: "nearest" });
  }, [active, busy, layout]);
  // Each refreshed pricing snapshot supplies a new paidModels set. Follow
  // that read instead of polling layout separately with stale access rules.
  useEffect(() => {
    const version = gate.readVersion;
    if (!active || version === undefined) return;
    return readControlOnce(readModelDisplayOrder, result => {
      if (version !== gate.readVersion) return;
      setLayout(previous => sameSnapshot(previous, result) ? previous : result);
      setFailed(false);
    }, error => {
      if (version === gate.readVersion && !redirectOnOwnerUnauthorized(error)) setFailed(true);
    });
  }, [active, paidModels, gate, reload]);

  const visibleItems = useMemo(() => layout?.items.filter(item => item.local || paidModels.has(item.model)) ?? [], [layout, paidModels]);
  const inventory = useMemo(() => orderGroups(visibleItems), [visibleItems]);
  const available = active && !!layout && !failed;
  const localOnly = localAccounts && paidModels.size === 0;
  const canReorder = localOnly || editable;
  const canMove = canReorder && (layout?.items.length ?? 0) <= maxCatalogOrderModels;
  const localBlocked = !available || busy;
  const orderBlocked = localBlocked || !canReorder || !localOnly && blocked;
  const position = (move: CatalogMove) => {
    const peers = move.kind === "group" ? inventory
      : inventory.find(group => group.models.some(model => model.id === move.source))?.models ?? [];
    const from = peers.findIndex(item => item.id === move.source);
    const to = peers.findIndex(item => item.id === move.target);
    return from >= 0 && to >= 0 ? { after: from > to } : null;
  };
  const retryMove = intent?.type === "move" ? position(intent.move) : null;
  const needsReview = intent?.type === "reset" ? layout?.has_custom_order : intent && retryMove?.after !== intent.after;

  async function update(run: (revision: string) => Promise<ModelDisplayOrder>, pending?: OrderIntent) {
    if (!layout || localBlocked || !startWrite()) return false;
    const focused = document.activeElement;
    setIntent(undefined);
    try {
      setLayout(await run(layout.revision));
      if (pending) success(t(pending.type === "reset" ? "modelRules.orderReset" : "modelRules.orderSaved"));
      if (focused instanceof HTMLButtonElement) restoreFocus.current = focused;
      return true;
    } catch (error) {
      if (!redirectOnOwnerUnauthorized(error)) { setIntent(pending); setFailed(true); refresh(); }
      return false;
    } finally { finishWrite(); }
  }
  function save(next: string[], pending: OrderIntent) {
    if (!orderBlocked) void update(revision => saveModelDisplayOrder(csrf, revision, next), pending);
  }
  function move(item: CatalogMove) {
    if (!canMove || !layout) return;
    // Only visible rows are move targets; a save still includes the full order.
    const next = moveCatalogBlock(orderGroups(layout.items), item);
    const prior = position(item);
    if (next && prior) void save(next, { type: "move", move: item, after: !prior.after });
  }
  function reset() {
    if (layout?.has_custom_order) void save([], { type: "reset" });
  }

  return {
    layout, visibleItems, loaded: !!layout || failed, inventory, move, reset, update,
    localOnly, canReorder, canMove, localBlocked, hasCustomOrder: !!layout?.has_custom_order, blocked: orderBlocked,
    feedback: failed && layout ? <WorkspaceReadFailure message={t("modelRules.orderUnavailable")} retry={refresh} />
      : (failed || needsReview) && <FailureNotice message={t(failed ? "modelRules.orderUnavailable" : "modelRules.orderChanged")}>
      {failed ? <button className="key-button key-secondary" type="button" onClick={refresh}>{t("common.retry")}</button>
        : intent && <>
          {(intent.type === "reset" || retryMove && canMove) && <button className="key-button key-secondary" type="button"
            disabled={orderBlocked}
            onClick={() => { if (intent.type === "reset") reset(); else move(intent.move); }}>{t("common.retry")}</button>}
          <button className="key-button key-secondary" type="button" onClick={() => setIntent(undefined)}>{t("common.close")}</button>
        </>}
    </FailureNotice>,
  };
}
