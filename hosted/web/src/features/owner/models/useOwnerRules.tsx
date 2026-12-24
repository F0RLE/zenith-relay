import { useEffect, useRef, useState } from "react";
import { changeRule, readRules, setPoolModelAccess, type ModelAccessEdit, type Rule, type RuleAction, type RuleFields } from "@/api/models/catalog";
import { ControlError, inventoryPollMs, observeControl } from "@/api/control";
import { changeFailure, readFailure } from "@/features/changeFailure";
import { FailureNotice } from "@shared/ui/FailureNotice";
import { useWorkspaceFeedback, WorkspaceChangeFailure, WorkspaceReadFailure } from "@/features/app/WorkspaceFeedback";
import { redirectOnOwnerUnauthorized } from "@/api/owner/ownerNavigation";
import { previewPriceDrafts, savePriceDrafts, type PriceDraftActions } from "@/api/models/priceDrafts";
import { readPublications } from "@/api/models/publications";
import { useLocale } from "@/i18n/LocaleProvider";
import type { MessageKey } from "@/i18n/types";
import { useControlEdits } from "./useControlEdits";
import { WorkspacePending } from "@/components/WorkspacePending";
import { rememberRead, useWorkspaceReads } from "@/features/app/WorkspaceReads";
import { useSourceServingSession } from "../sources/SourceServing";

type ChangeResult = "applied" | "unconfirmed" | "rejected";
type Rejection = (reason: MessageKey) => void;
type RuleEdits = readonly [Rule, RuleAction, fields?: RuleFields | undefined][];
export type ApplyRule = (row: Rule, action: RuleAction, fields?: RuleFields, reject?: Rejection) => Promise<ChangeResult>;
export type SetPoolAccess = (models: readonly ModelAccessEdit[], enabled: boolean, reject: Rejection) => Promise<ChangeResult>;
export type Publications = Awaited<ReturnType<typeof readPublications>>;

async function readPricing(signal?: AbortSignal) {
  const [rows, publications] = await Promise.all([readRules(signal), readPublications(signal)]);
  return { rows, publications };
}

const conflicts = {
  price_notice_required: "catalog.noticeRequired",
  price_time_past: "catalog.futureTime",
  purchase_prices_required: "catalog.purchaseRequired",
  price_below_purchase: "catalog.belowCost",
  rule_changed: "catalog.changed",
  model_pool_access_changed: "catalog.changed",
  model_price_required: "ownerCatalog.priceRequired",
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
const refreshConflicts = new Set(["purchase_prices_required", "rule_changed", "price_review_stale", "model_pool_access_changed",
  "model_publication_changed", "model_publication_pending", "model_publication_due", "model_publication_notice_period"]);

export function useOwnerRules(csrf: string, onAdmitted?: () => void, inDialog = true) {
  const { t } = useLocale();
  const { success } = useWorkspaceFeedback();
  const reads = useWorkspaceReads();
  const { inventoryVersion } = useSourceServingSession();
  type Pricing = Awaited<ReturnType<typeof readPricing>>;
  const [current, setPricing] = useState<{ pricing: Pricing; inventoryVersion: number }>();
  const pricing = current?.pricing ?? reads?.get("pool-pricing") as Pricing | undefined;
  const fresh = current?.inventoryVersion === inventoryVersion;
  const [readProblem, setReadProblem] = useState<MessageKey>();
  const failedRead = !!readProblem;
  const acknowledged = useRef(false);
  const [partial, setPartial] = useState(false);
  const [error, setError] = useState<MessageKey>();
  const [retryRules, setRetryRules] = useState<RuleEdits>();
  const op = useRef<{ signature: string; id: string } | undefined>(undefined);
  const { gate, reload, busy, refresh, startWrite, finishWrite } = useControlEdits();
  useEffect(() => {
    if (gate.readVersion === undefined) {
      refresh();
      return;
    }
    return observeControl(readPricing, result => {
      rememberRead(reads, "pool-pricing", result);
      setPricing({ pricing: result, inventoryVersion });
      acknowledged.current = false;
      setReadProblem(undefined);
    }, e => {
      reads?.delete("pool-pricing");
      if (!redirectOnOwnerUnauthorized(e)) setReadProblem(acknowledged.current ? "change.stale" : readFailure(e));
    }, { gate, pollMs: inventoryPollMs });
  }, [gate, reload, reads, inventoryVersion, refresh]);

  async function mutatePricing<T>(run: () => Promise<T>): Promise<T> {
    try {
      const value = await run();
      acknowledged.current = true;
      try {
        const updated = await readPricing();
        rememberRead(reads, "pool-pricing", updated);
        setPricing({ pricing: updated, inventoryVersion });
        acknowledged.current = false;
        setReadProblem(undefined);
      }
      catch (e) {
        reads?.delete("pool-pricing");
        if (!redirectOnOwnerUnauthorized(e)) { setReadProblem("change.stale"); refresh(); }
      }
      return value;
    } finally { finishWrite(); }
  }
  async function execute(run: () => Promise<void>, { recover, retrying, reject = setError }: {
    recover?: () => void; retrying?: boolean; reject?: Rejection | undefined;
  } = {}): Promise<ChangeResult> {
    if (!fresh || retryRules && !retrying || failedRead || !startWrite()) return "rejected";
    setError(undefined); setPartial(false); setRetryRules(undefined);
    try {
      await mutatePricing(run);
      success(t("feedback.saved"));
      return "applied";
    } catch (e) {
      if (redirectOnOwnerUnauthorized(e)) return "rejected";
      if (e instanceof ControlError && e.code && Object.hasOwn(conflicts, e.code)) {
        reject(conflicts[e.code as keyof typeof conflicts]);
        if (refreshConflicts.has(e.code)) refresh();
      } else {
        if (!(e instanceof ControlError) || e.status >= 500) {
          // Keep the recovery action visible when the original receipt is unknown.
          setError(recover ? "catalog.retry" : changeFailure(e, "change.unknown"));
          recover?.();
          return "unconfirmed";
        }
        reject(changeFailure(e, "change.unknown"));
      }
    }
    return "rejected";
  }
  async function applyRules(commands: RuleEdits, reject?: Rejection) {
    if (!commands.length) return "rejected";
    let completed = 0;
    const result = await execute(async () => {
      try {
        for (const [row, action, fields] of commands) {
          const signature = JSON.stringify([row.id, row.revision, action, fields]);
          if (op.current?.signature !== signature) op.current = { signature, id: crypto.randomUUID() };
          await changeRule(csrf, row, action, op.current.id, fields);
          op.current = undefined;
          completed++;
        }
      } catch (error) {
        if (completed) {
          setPartial(true);
          reads?.delete("pool-pricing");
          setPricing(undefined);
          refresh();
        }
        throw error;
      }
    }, { recover: () => setRetryRules(commands.slice(completed)), retrying: commands === retryRules, reject });
    if (commands[0]?.[1] === "admit" && result === "applied") onAdmitted?.();
    return result;
  }
  const apply: ApplyRule = (row, action, fields, reject) => applyRules([[row, action, fields]], reject);
  const setPoolAccess: SetPoolAccess = (models, enabled, reject) =>
    execute(async () => {
      try { await setPoolModelAccess(csrf, models, enabled); }
      catch (error) { refresh(); throw error; }
    }, { reject });
  const admit = (rules: readonly Rule[]) => applyRules(rules.map(row => [row, "admit"]));
  async function editPricing<T>(run: () => Promise<T>) {
    if (!fresh || failedRead || retryRules || !startWrite()) throw new ControlError(409, "price_drafts_changed");
    setError(undefined); setPartial(false); setRetryRules(undefined);
    try { return await mutatePricing(run); }
    catch (error) { refresh(); throw error; }
  }
  const priceActions: PriceDraftActions = {
    preview: (...args) => previewPriceDrafts(csrf, ...args),
    save: (...args) => editPricing(() => savePriceDrafts(csrf, ...args)),
  };

  return {
    rows: pricing?.rows, publications: pricing?.publications, apply, admit, setPoolAccess, priceActions, editPricing, busy, failedRead,
    blocked: !fresh || busy || failedRead || !!retryRules, refresh,
    clearError: () => { if (!retryRules) { setError(undefined); setPartial(false); } },
    feedback: <>
      {(error || partial) && !inDialog && <WorkspaceChangeFailure partial={partial}
        brief={retryRules ? t("feedback.unconfirmed") : undefined} message={t(error ?? "read.changed")}
        keep={retryRules ? "check" : undefined} action={retryRules && !failedRead && !busy && fresh
          ? { label: t("common.retry"), run: () => void applyRules(retryRules) } : undefined} />}
      {(error || partial) && inDialog && <FailureNotice title={partial ? t("change.partialTitle") : undefined}
        message={error ? t(error) : t("read.changed")}>
        {retryRules && !failedRead && <button type="button" className="key-button key-secondary" disabled={busy || !fresh}
          onClick={() => void applyRules(retryRules)}>{t("common.retry")}</button>}
      </FailureNotice>}
      {readProblem && pricing && !inDialog && <WorkspaceReadFailure message={t(readProblem)} retry={refresh} />}
      {readProblem && (!pricing || inDialog) && <FailureNotice message={t(readProblem)}>
        <button className="key-button key-secondary" type="button" onClick={refresh}>{t("common.retry")}</button>
      </FailureNotice>}
      {!pricing && !failedRead && <WorkspacePending />}
    </>,
  };
}
