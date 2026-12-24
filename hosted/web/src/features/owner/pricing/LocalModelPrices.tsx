import { useEffect, useLayoutEffect, useMemo, useState } from "react";
import { accountPlanOption } from "@shared/accounts/accountPlans";
import { sameSnapshot } from "@shared/collections/sameSnapshot";
import { modelEntry, previewAccountRates, quoteRateText, saleModelKey, type SaleDiscounts } from "@/pricing/accountSalePricing";
import { PriceQuoteCards, SaleDiscountForm, type PriceQuote } from "./PriceQuoteCards";
import { ControlError, createControlReadGate, inventoryPollMs, observeControl, readControlOnce } from "@/api/control";
import { changeFailure } from "@/features/changeFailure";
import type { MessageKey } from "@/i18n/types";
import {
  estimateSaleDiscount, readPoolSalePricing, saveSaleDiscount, type AccountSaleQuote, type DiscountScope,
} from "@/api/accounts/localAccounts";
import { redirectOnOwnerUnauthorized } from "@/api/owner/ownerNavigation";
import { ChevronDown, Search } from "@/components/Icons";
import { OptionMenu } from "@/components/OptionMenu";
import { placeAnchoredPanel } from "@/components/placeAnchoredPanel";
import { useAnchoredPopover } from "@/components/useAnchoredPopover";
import { WorkspacePending } from "@/components/WorkspacePending";
import { useLocale } from "@/i18n/LocaleProvider";
import { FailureNotice } from "@shared/ui/FailureNotice";
import { formatInteger, formatUsd } from "@/i18n/values";
import { AccountModelPriceDialog, AccountPriceTools } from "./AccountModelPriceDialog";
import { AccountSupply, supplyReason, type AccountSupplyContext } from "./AccountSupply";
import { useAccountModelAccess } from "./useAccountModelAccess";

type Snapshot = Awaited<ReturnType<typeof readPoolSalePricing>>;
type Preview = { revision: string; scope: DiscountScope; discount: number | undefined };

// Discovery and reference prices can change without an owner edit revision.
// Read one summary for the list and account quotes only for the open model.
export function useLocalDiscounts(revision: string | undefined, model?: string) {
  const [snapshot, setSnapshot] = useState<Snapshot>();
  const [preview, setPreview] = useState<Preview>();
  const [failed, setFailed] = useState(false);
  const [refreshing, setRefreshing] = useState(false);
  const [retry, setRetry] = useState(0);
  const [gate] = useState(() => createControlReadGate(() => setRetry(value => value + 1)));
  useEffect(() => {
    if (!revision) return;
    return observeControl(signal => readPoolSalePricing(model, signal), result => {
      setSnapshot(previous => sameSnapshot(previous, result) ? previous : result);
      setRefreshing(false);
      setFailed(false);
    }, error => { setRefreshing(false); if (!redirectOnOwnerUnauthorized(error)) setFailed(true); }, { gate, pollMs: inventoryPollMs });
  }, [model, revision, retry, gate]);
  const displayed = useMemo(() => {
    if (!preview || !snapshot || preview.revision !== snapshot.revision) return snapshot?.discounts;
    const { scope, discount } = preview;
    const section = "group" in scope ? "groups" : "models";
    const key = "group" in scope ? scope.group : scope.model;
    const entries = { ...snapshot.discounts[section] };
    if (discount === undefined) delete entries[key];
    else entries[key] = discount;
    return { ...snapshot.discounts, [section]: entries };
  }, [snapshot, preview]);
  return { snapshot, displayed, setPreview, failed, refreshing,
    reload: () => { setRefreshing(true); setFailed(false); gate.refresh(); }, setSnapshot, gate };
}

function DiscountEstimate({ csrf, revision, scope, discount, setPreview }: Preview & {
  csrf: string; setPreview: ReturnType<typeof useLocalDiscounts>["setPreview"];
}) {
  const { locale, t } = useLocale();
  const [estimate, setEstimate] = useState<Awaited<ReturnType<typeof estimateSaleDiscount>> | null>();
  // The open, valid draft owns the preview; dismissal, conflicts and invalid
  // input restore saved prices without waiting for the usage comparison.
  useLayoutEffect(() => {
    setPreview({ revision, scope, discount });
    return () => setPreview(undefined);
  }, [setPreview, revision, scope, discount]);
  useEffect(() => {
    let cancel: (() => void) | undefined;
    const timer = window.setTimeout(() => {
      cancel = readControlOnce(signal => estimateSaleDiscount(csrf, revision, scope, discount, signal), setEstimate,
        error => { if (!redirectOnOwnerUnauthorized(error)) setEstimate(null); });
    }, 300);
    return () => { window.clearTimeout(timer); cancel?.(); };
  }, [csrf, revision, scope, discount]);
  if (estimate === undefined || estimate?.count === 0) return null;
  return <small role="status" data-relay-tooltip={t("accountPricing.privateHint")}>
    {estimate === null ? t("unavailable.server")
      : t("accountPricing.privateEstimate", { count: formatInteger(estimate.count, locale),
        from: formatUsd(estimate.previous, locale), to: formatUsd(estimate.proposed, locale) })}
  </small>;
}

function placeDiscount(panel: HTMLDivElement, anchor: DOMRect) {
  const group = panel.dataset.scope === "group";
  placeAnchoredPanel(panel, anchor, {
    edge: 16, gap: 6, clampBottom: true, align: group ? "center" : "end", preferAbove: group,
  });
  panel.dataset.positioned = "true";
}

export function LocalDiscountAction({ scope, publisher, name, csrf, disabled, discounts, onChange }: {
  scope: DiscountScope; publisher?: string; name: string; csrf: string; disabled: boolean;
  discounts: ReturnType<typeof useLocalDiscounts>; onChange: () => void;
}) {
  const { t, locale } = useLocale();
  const { snapshot, setSnapshot, failed, reload, gate } = discounts;
  const { triggerProps, panelProps } = useAnchoredPopover(placeDiscount, "input:enabled");
  const [editing, setEditing] = useState<{ scope: DiscountScope; revision: string }>();
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<MessageKey>();
  const group = "group" in scope;
  const title = t(group ? "accountPricing.groupDiscount" : "accountPricing.modelDiscount");
  const current = group ? modelEntry(snapshot?.discounts.groups, scope.group) : modelEntry(snapshot?.discounts.models, scope.model);
  const inherited = publisher ? modelEntry(snapshot?.discounts.groups, publisher) : undefined;
  const percent = current === undefined ? undefined : `${(current / 100).toLocaleString(locale)}%`;
  const hint = current === undefined && inherited !== undefined
    ? `${t("accountPricing.groupDiscount")}: ${(inherited / 100).toLocaleString(locale)}%` : undefined;
  const conflict = editing && editing.revision !== snapshot?.revision;
  const feedback = conflict ? "accountPricing.changed" : error;
  const retry = failed || (!editing && !!error);
  function close() {
    const panel = panelProps.ref.current;
    if (!panel?.matches(":popover-open")) return;
    panel.hidePopover();
    triggerProps.ref.current?.focus({ preventScroll: true });
  }
  async function save(value: number | undefined) {
    if (!editing || saving || disabled || feedback || !gate.startWrite()) return;
    setSaving(true);
    try {
      setSnapshot(await saveSaleDiscount(csrf, editing.revision, editing.scope, value));
      close();
      onChange();
    } catch (error) {
      if (!redirectOnOwnerUnauthorized(error)) setError(error instanceof ControlError && error.status === 409
        ? "accountPricing.changed" : changeFailure(error, "change.unknown"));
    } finally { gate.finishWrite(); setSaving(false); }
  }
  return <>
    <button {...triggerProps} type="button" className="owner-model-group-action local-discount-action"
      popoverTarget={retry ? undefined : panelProps.id} aria-haspopup={retry ? undefined : "dialog"}
      data-applied={!!current || undefined} disabled={disabled || !snapshot && !failed || saving && !editing}
      data-relay-tooltip={retry ? t(error ?? "unavailable.server") : !editing ? hint : undefined}
      aria-label={`${retry ? t("common.retry") : title} · ${name}`} aria-description={percent ?? hint}
      onClick={retry ? () => { setError(undefined); reload(); } : undefined}>
      {retry ? t("common.retry") : <>
        <span>{group ? t("accountPricing.discountShort") : title}</span>
        {!group && current === undefined && <span className="local-discount-short">{t("accountPricing.discountShort")}</span>}
        {percent && <bdi>{percent}</bdi>}
        <ChevronDown aria-hidden="true" />
      </>}
    </button>
    <div {...panelProps} role="dialog" aria-label={`${title} · ${name}`} className="local-discount-panel"
      data-scope={group ? "group" : "model"}
      onBeforeToggle={event => {
        panelProps.onBeforeToggle(event);
        if (event.newState === "open" && snapshot) setEditing({ scope, revision: snapshot.revision });
        else { setEditing(undefined); }
      }}
      onKeyDown={event => {
        const back = event.key === "Tab" && event.shiftKey && event.target instanceof HTMLInputElement;
        if (event.key !== "Escape" && !back) return;
        event.preventDefault();
        event.stopPropagation();
        close();
      }}
      onBlur={event => {
        if (event.relatedTarget && event.relatedTarget !== triggerProps.ref.current
          && !event.currentTarget.contains(event.relatedTarget)) event.currentTarget.hidePopover();
      }}>
      {editing && <SaleDiscountForm current={current} placeholder={inherited ?? 0}
        label={t("accountPricing.discount")}
        saveLabel={t("common.save")}
        preview={discount => !feedback && <DiscountEstimate key={discount ?? "inherit"} csrf={csrf}
          revision={editing.revision} scope={editing.scope} discount={discount} setPreview={discounts.setPreview} />}
        disabled={disabled || saving || !!feedback} onSave={save} />}
      {feedback && <FailureNotice message={t(feedback)}>
        <button className="relay-button" type="button" onClick={() => { setError(undefined); close(); reload(); onChange(); }}>{t("change.check")}</button>
      </FailureNotice>}
    </div>
  </>;
}

export function ModelSourcePrices({ model, members, publisher, quotes, apiQuotes, accountRates, after, csrf, disabled, preview, onSaved, supply, perImage }: {
  model: string; members: number | undefined; publisher: string; quotes: ReturnType<typeof useLocalDiscounts>; after: number; csrf: string; disabled: boolean;
  supply: AccountSupplyContext; apiQuotes: PriceQuote[]; perImage?: boolean;
  accountRates: ReadonlyMap<string, PriceQuote["rates"]>;
  preview: { revision: string; discounts: SaleDiscounts } | undefined; onSaved: () => void;
}) {
  const { t, locale } = useLocale();
  const { reload } = quotes;
  const snapshot = members === undefined ? undefined : quotes.snapshot;
  const failed = members !== undefined && quotes.failed;
  const [search, setSearch] = useState("");
  const [kind, setKind] = useState("all");
  const [editing, setEditing] = useState<{ account: AccountSaleQuote; mode: "discount" | "rates" }>();
  const displayed = preview && preview.revision === snapshot?.revision ? preview.discounts : undefined;
  const discount = modelEntry(displayed?.models, saleModelKey(model)) ?? modelEntry(displayed?.groups, publisher) ?? null;
  const count = snapshot?.accounts.length ?? members ?? 0;
  const total = count + apiQuotes.length;
  const mixed = count > 0 && apiQuotes.length > 0;
  const filter = mixed ? kind : "all";
  const query = search.trim().toLocaleLowerCase(locale);
  const matches = (...fields: (string | null | undefined)[]) =>
    !query || fields.some(text => text?.toLocaleLowerCase(locale).includes(query));
  const api = filter === "account" ? [] : apiQuotes.filter(row => matches(row.name, row.detail));
  const accounts = filter === "api" ? [] : (snapshot?.accounts ?? [])
    .filter(row => matches(row.label, row.subscription, accountPlanOption(row.subscription, "").label))
    .map(account => displayed && account.inherited
      ? { ...account, discount_bps: discount, rates: previewAccountRates(account.rates, account.inherited, discount ?? 0) }
      : account);
  const refresh = () => { reload(); onSaved(); };
  const editor = { model, publisher, after, csrf, disabled: disabled || failed || quotes.refreshing || !!preview,
    close: () => setEditing(undefined), saved: () => { setEditing(undefined); refresh(); } };
  const access = useAccountModelAccess({ accounts, multiple: count > 1, model, csrf, gate: quotes.gate, editPricing: supply.editPricing,
    disabled: editor.disabled || !!editing, refresh });
  useEffect(() => {
    if (editing?.mode === "discount" && !accounts.some(row => row.id === editing.account.id)) setEditing(undefined);
  }, [editing, accounts]);
  const pending = members !== undefined && !snapshot && filter !== "api";
  const visible = api.length + accounts.length;
  const controls = <>
    {(total > 1 || !!search) && <label className="owner-catalog-search">
      <Search aria-hidden />
      <input type="search" aria-label={t("accountPricing.searchSources")} placeholder={t("common.search")}
        value={search} onChange={event => { access.clear(); setSearch(event.currentTarget.value); }} />
    </label>}
    {mixed && <OptionMenu label={t("accountPricing.sourceType")} value={filter}
      options={[{ value: "all", label: t("connections.filterAll") }, { value: "account", label: t("accountPricing.localAccounts") },
        { value: "api", label: t("accountPricing.supplierSources") }]}
      onChange={value => { access.clear(); setKind(value); }} />}
  </>;
  return <>
    <PriceQuoteCards total={total} filtered={!!query || filter !== "all"} selection={access.selection} controls={controls} perImage={!!perImage}
      quotes={[...api, ...accounts.map(account => ({
        id: `account:${account.id}`, name: account.label,
        available: perImage ? account.available : !!account.supply,
        status: t((perImage ? account.available : account.supply) ? "accountPricing.ready" : supplyReason(account)),
        rates: (displayed && account.inherited ? undefined : accountRates.get(account.id))
          ?? (after ? {} : quoteRateText(account.rates)),
        detail: accountPlanOption(account.subscription, "").label,
        action: !perImage && account.allowed !== false && <AccountSupply key={account.supply?.revision} account={account}
          model={model} csrf={csrf} context={supply} disabled={access.blocked}
          refresh={() => { refresh(); supply.onApplied(); }} />,
        account: {
          ...access.controls(account),
          tools: !perImage && <AccountPriceTools {...editor} account={account}
            disabled={editing?.account.id === account.id ? editor.disabled : access.blocked}
            inline={editing?.mode === "discount" && editing.account.id === account.id}
            open={mode => setEditing({ account, mode })} />,
        },
      }))]}>
      {failed && filter !== "api" ? <FailureNotice message={t("unavailable.server")}>
        <button className="relay-button" type="button" onClick={reload}>{t("common.retry")}</button>
      </FailureNotice> : pending ? <WorkspacePending />
        : !visible && <p className="form-note">{t(total
          ? "pool.noMatchingMembers" : "ownerCatalog.noAvailableSources")}</p>}
    </PriceQuoteCards>
    {editing?.mode === "rates" && <AccountModelPriceDialog {...editor} account={editing.account} />}
  </>;
}
