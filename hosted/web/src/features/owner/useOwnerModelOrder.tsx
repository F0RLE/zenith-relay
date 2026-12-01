import { useEffect, useMemo, useState } from "react";
import { groupModels } from "../../../../../shared/frontend/modelCatalog";
import { readModelDisplayOrder, saveModelDisplayOrder, type ModelDisplayOrder, type Rule } from "../../api/catalog";
import { ControlError, observeControl } from "../../api/control";
import { useLocale } from "../../i18n/LocaleProvider";
import { moveCatalogBlock, type CatalogMove } from "../models/catalogOrder";
import { useControlEdits } from "./useControlEdits";

type OrderIntent = { type: "move"; move: CatalogMove; after: boolean } | { type: "reset" };

export function useOwnerModelOrder({ rows, csrf, blocked, editable, active }: {
  rows: Rule[]; csrf: string; blocked: boolean; editable: boolean; active: boolean;
}) {
  const { t } = useLocale();
  const [layout, setLayout] = useState<ModelDisplayOrder>();
  const [failed, setFailed] = useState(false);
  const [intent, setIntent] = useState<OrderIntent>();
  const [announcement, setAnnouncement] = useState("");
  const { gate, reload, busy, refresh, startWrite, finishWrite } = useControlEdits();
  useEffect(() => active ? observeControl(readModelDisplayOrder, result => {
    setLayout(result);
    setFailed(false);
  }, error => {
    if (error instanceof ControlError && error.status === 401) location.replace("/admin/login");
    else setFailed(true);
  }, { gate }) : undefined, [active, rows, gate, reload]);

  const inventory = useMemo(() => groupModels(
    layout?.items.map(item => ({ id: item.model, publisher: item.publisher })) ?? [],
    { metadata: item => ({ catalogProvider: item.publisher }) },
  ), [layout]);
  const available = active && editable && !!layout && !failed;
  const position = (move: CatalogMove) => {
    const peers = move.kind === "group" ? inventory
      : inventory.find(group => group.models.some(model => model.id === move.source))?.models ?? [];
    const from = peers.findIndex(item => item.id === move.source);
    const to = peers.findIndex(item => item.id === move.target);
    return from >= 0 && to >= 0 ? { after: from > to } : null;
  };
  const retryMove = intent?.type === "move" ? position(intent.move) : null;
  const needsReview = intent?.type === "reset" ? layout?.has_custom_order : intent && retryMove?.after !== intent.after;

  async function save(next: string[], pending: OrderIntent) {
    if (!layout || !available || blocked || !startWrite()) return;
    const focused = document.activeElement;
    setIntent(undefined);
    try {
      setLayout(await saveModelDisplayOrder(csrf, layout.revision, next));
      setAnnouncement(t(pending.type === "reset" ? "modelRules.orderReset" : "modelRules.orderSaved"));
      if (focused instanceof HTMLButtonElement) requestAnimationFrame(() => {
        if (!focused.isConnected || document.activeElement !== document.body && document.activeElement !== focused) return;
        focused.focus({ preventScroll: true });
        focused.scrollIntoView({ block: "nearest" });
      });
    } catch (error) {
      if (error instanceof ControlError && error.status === 401) location.replace("/admin/login");
      else { setIntent(pending); setFailed(true); refresh(); }
    } finally { finishWrite(); }
  }
  function move(item: CatalogMove) {
    const next = moveCatalogBlock(inventory, item);
    const prior = position(item);
    if (next && prior) void save(next, { type: "move", move: item, after: !prior.after });
  }
  function reset() {
    if (layout?.has_custom_order) void save([], { type: "reset" });
  }

  return {
    layout, loaded: !!layout || failed, inventory, move, reset, announcement,
    hasCustomOrder: !!layout?.has_custom_order, blocked: !available || blocked || busy,
    feedback: (failed || needsReview) && <div className="catalog-actions">
      <small role="alert">{t(failed ? "modelRules.orderUnavailable" : "modelRules.orderChanged")}</small>
      {failed ? <button className="key-button key-secondary" type="button" onClick={refresh}>{t("common.retry")}</button>
        : intent && <>
          {(intent.type === "reset" || retryMove) && <button className="key-button key-secondary" type="button"
            disabled={!available || blocked || busy}
            onClick={() => { if (intent.type === "reset") reset(); else move(intent.move); }}>{t("common.retry")}</button>}
          <button className="key-button key-secondary" type="button" onClick={() => setIntent(undefined)}>{t("common.close")}</button>
        </>}
    </div>,
  };
}
