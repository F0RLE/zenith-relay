import { useCallback, useEffect, useRef, useState } from "react";
import { changeRule, readRules, type Rule, type RuleAction, type RuleFields } from "../../api/catalog";
import { ControlError, observeControl } from "../../api/control";
import { previewPriceDrafts, publishPriceDrafts, savePriceDrafts, type PriceDraftActions } from "../../api/priceDrafts";
import {
  changePublication, readPublicationReceipt, readPublications, type ModelPublication,
  type PublicationChange, type PublicationCommand,
} from "../../api/publications";
import { useLocale } from "../../i18n/LocaleProvider";
import type { MessageKey } from "../../i18n/types";

type ChangeResult = "applied" | "unconfirmed" | "rejected";
export type ApplyRule = (row: Rule, action: RuleAction, fields?: RuleFields) => Promise<ChangeResult>;
export type ApplyPublication = (model: ModelPublication, change: PublicationChange) => Promise<ChangeResult>;
export type Publications = Awaited<ReturnType<typeof readPublications>>;

async function readPricing() {
  const [rows, publications] = await Promise.all([readRules(), readPublications()]);
  return { rows, publications };
}

const conflicts = {
  price_notice_required: "catalog.noticeRequired",
  purchase_prices_required: "catalog.purchaseRequired",
  rule_changed: "catalog.changed",
  price_review_stale: "catalog.reviewStale",
  no_price_proposal: "catalog.noProposal",
  unrepresentable_markup: "catalog.markupPrecision",
  model_publication_changed: "catalog.publicationChanged",
  model_publication_pending: "catalog.publicationPending",
  model_publication_due: "catalog.publicationDue",
  model_publication_notice_period: "catalog.publicationMinimum",
  model_publication_capacity: "catalog.publicationCapacity",
  invalid_model_publication: "catalog.publicationInvalid",
} satisfies Record<string, MessageKey>;
const refreshConflicts = new Set(["purchase_prices_required", "rule_changed", "price_review_stale",
  "model_publication_changed", "model_publication_pending", "model_publication_due", "model_publication_notice_period"]);

export function useOwnerRules(csrf: string) {
  const { t } = useLocale();
  const [pricing, setPricing] = useState<Awaited<ReturnType<typeof readPricing>>>();
  const [failedRead, setFailedRead] = useState(false);
  const [error, setError] = useState<MessageKey>();
  const [busy, setBusy] = useState(false);
  const [reload, setReload] = useState(0);
  const [retryRule, setRetryRule] = useState<Parameters<ApplyRule>>();
  const [unconfirmed, setUnconfirmed] = useState<PublicationCommand>();
  const op = useRef<{ signature: string; id: string } | undefined>(undefined);
  const flight = useRef(false);
  const epoch = useRef(0);
  const refresh = useCallback(() => {
    epoch.current++;
    setReload(v => v + 1);
  }, []);
  useEffect(() => observeControl(async () => {
    const version = epoch.current;
    return flight.current ? null : { version, pricing: await readPricing() };
  }, result => {
    if (result && result.version === epoch.current && !flight.current) {
      setPricing(result.pricing);
      setFailedRead(false);
    }
  }, e => {
    if (flight.current) return;
    if (e instanceof ControlError && e.status === 401) location.replace("/admin/login");
    else setFailedRead(true);
  }), [reload]);

  async function mutatePricing<T>(run: () => Promise<T>): Promise<T> {
    flight.current = true; epoch.current++; setBusy(true);
    try {
      const value = await run();
      try { setPricing(await readPricing()); setFailedRead(false); }
      catch { setFailedRead(true); refresh(); }
      return value;
    } finally { flight.current = false; setBusy(false); }
  }
  async function execute(run: () => Promise<void>, recover?: () => void, receiptOnly = false): Promise<ChangeResult> {
    if (flight.current || !receiptOnly && (failedRead || unconfirmed)) return "rejected";
    setError(undefined); setRetryRule(undefined);
    try {
      await mutatePricing(run);
      return "applied";
    } catch (e) {
      if (e instanceof ControlError && e.status === 401) location.replace("/admin/login");
      else if (receiptOnly && e instanceof ControlError && e.code === "model_publication_not_applied") {
        setError("catalog.publicationNoReceipt"); refresh();
      }
      else if (e instanceof ControlError && e.code && Object.hasOwn(conflicts, e.code)) {
        setError(conflicts[e.code as keyof typeof conflicts]);
        if (refreshConflicts.has(e.code)) refresh();
      } else {
        setError("catalog.retry");
        if (!(e instanceof ControlError) || e.status >= 500) {
          recover?.();
          return "unconfirmed";
        }
      }
    }
    return "rejected";
  }
  const apply: ApplyRule = (row, action, fields) =>
    execute(async () => {
      const signature = JSON.stringify([row.id, row.revision, action, fields]);
      if (op.current?.signature !== signature) op.current = { signature, id: crypto.randomUUID() };
      await changeRule(csrf, row, action, op.current.id, fields);
      op.current = undefined;
    }, () => setRetryRule([row, action, fields]));
  const applyPublication: ApplyPublication = (model, change) => {
    const command = { operation_id: crypto.randomUUID(), model: model.model, expected_revision: model.revision, change };
    return execute(() => changePublication(csrf, command), () => {
      setUnconfirmed(command); refresh();
    });
  };
  async function applyPriceBatch(run: () => Promise<number>) {
    if (flight.current || failedRead || unconfirmed) throw new ControlError(409, "price_drafts_changed");
    setError(undefined); setRetryRule(undefined);
    try { return await mutatePricing(run); }
    catch (error) { refresh(); throw error; }
  }
  const priceActions: PriceDraftActions = {
    preview: (publisher, discount) => previewPriceDrafts(csrf, publisher, discount),
    save: (publisher, discount, revision) => applyPriceBatch(() => savePriceDrafts(csrf, publisher, discount, revision)),
    publish: (publisher, discount, revision) => applyPriceBatch(() => publishPriceDrafts(csrf, publisher, discount, revision)),
  };
  async function checkReceipt(command: PublicationCommand) {
    if (flight.current) return;
    const result = await execute(() => readPublicationReceipt(csrf, command), undefined, true);
    if (result !== "unconfirmed") setUnconfirmed(undefined);
  }

  return {
    rows: pricing?.rows, publications: pricing?.publications, apply, applyPublication, priceActions, busy,
    blocked: busy || failedRead || !!unconfirmed, refresh,
    clearError: () => { if (!retryRule && !unconfirmed) setError(undefined); },
    feedback: <>
      {unconfirmed ? <div className="catalog-actions">
        <small role="alert">{t("catalog.publicationUnconfirmed", { model: unconfirmed.model })}</small>
        <button className="key-button key-secondary" type="button" disabled={busy}
          onClick={() => void checkReceipt(unconfirmed)}>{t("catalog.publicationCheckReceipt")}</button>
      </div> : error && <p role="alert">{t(error)}</p>}
      {failedRead && <div className="catalog-actions">
        <small role="alert">{t("unavailable.server")}</small>
        <button className="key-button key-secondary" type="button" onClick={refresh}>{t("common.retry")}</button>
      </div>}
      {retryRule && !failedRead && <button type="button" className="key-button key-secondary" disabled={busy}
        onClick={() => void apply(...retryRule)}>{t("common.retry")}</button>}
      {!pricing && !failedRead && <p role="status">{t("unavailable.connecting")}</p>}
    </>,
  };
}
