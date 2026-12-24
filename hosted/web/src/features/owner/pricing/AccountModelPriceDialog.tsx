import { useEffect, useMemo, useRef, useState } from "react";
import { saveMemberRules, readLocalMemberRules, type AccountSaleQuote, type LocalMemberRules } from "@/api/accounts/localAccounts";
import { ControlError, readControlOnce } from "@/api/control";
import { changeFailure, readFailure } from "@/features/changeFailure";
import type { MessageKey } from "@/i18n/types";
import { redirectOnOwnerUnauthorized } from "@/api/owner/ownerNavigation";
import { Dialog } from "@/components/Dialog";
import { Check, Pencil, RefreshCw, X } from "@/components/Icons";
import { WorkspacePending } from "@/components/WorkspacePending";
import { useLocale } from "@/i18n/LocaleProvider";
import { discountText, emptyModelPriceDraft, inheritedDiscount, modelEntry, parseDiscount, parseSalePricing,
  saleModelKey, salePricingDraft } from "@/pricing/accountSalePricing";
import { PricePercent } from "./PricingControls";
import { AccountPricingEditor } from "./AccountPricingEditor";
import { accountPricingLabels } from "./accountPricingLabels";

type EditorProps = {
  account: AccountSaleQuote; model: string; publisher: string; after: number; csrf: string; disabled: boolean; close: () => void; saved: () => void;
};

function useAccountPrice({ account, model, csrf, disabled, saved }: EditorProps) {
  const [snapshot, setSnapshot] = useState<LocalMemberRules>();
  const [draft, setDraft] = useState(salePricingDraft);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<MessageKey>();
  const [retry, setRetry] = useState(0);
  const key = saleModelKey(model);
  const item = snapshot?.items.find(row => saleModelKey(row.model) === key);
  const pricing = useMemo(() => parseSalePricing(draft), [draft]);
  const original = useMemo(() => parseSalePricing(salePricingDraft(snapshot?.sale_pricing)), [snapshot]);
  const pricesChanged = JSON.stringify(modelEntry(pricing?.models, key)) !== JSON.stringify(modelEntry(original?.models, key));
  const blocked = disabled || busy;
  const reload = !!error;
  const canSave = !blocked && !reload && !!item && !!pricing && pricesChanged;

  useEffect(() => readControlOnce(signal => readLocalMemberRules(account.id, signal), result => {
    const selected = result.items.find(row => saleModelKey(row.model) === key);
    if (!result.sale_pricing || !selected) {
      setError("accountPricing.changed");
      return;
    }
    setSnapshot(result);
    setDraft(salePricingDraft(result.sale_pricing));
  }, error => {
    if (!redirectOnOwnerUnauthorized(error)) setError(error instanceof ControlError && error.status === 404
      ? "accountPricing.changed" : readFailure(error));
  }), [account.id, key, retry]);

  async function save() {
    if (!canSave || !snapshot || !item || !pricing) return;
    setBusy(true);
    setError(undefined);
    try {
      await saveMemberRules(csrf, account.id, snapshot, [], pricing);
      saved();
    } catch (error) {
      if (!redirectOnOwnerUnauthorized(error)) setError(error instanceof ControlError && [404, 409].includes(error.status)
        ? "accountPricing.changed" : changeFailure(error, "change.unknown"));
    } finally { setBusy(false); }
  }

  function reset() {
    const models = { ...draft.models };
    delete models[key];
    setDraft({ ...draft, models });
  }

  function retryRead() {
    setSnapshot(undefined); setError(undefined); setRetry(value => value + 1);
  }
  return { snapshot, draft, setDraft, busy, error, key, item, pricesChanged, blocked, reload, canSave, save, reset, retryRead };
}

export function AccountPriceTools({ inline, open, ...props }: EditorProps & {
  inline: boolean; open: (mode: "discount" | "rates") => void;
}) {
  const { t, locale } = useLocale();
  const { account, disabled } = props;
  const edit = t("accountPricing.editRates", { name: account.label });
  const discount = t("accountPricing.editDiscount", { name: account.label });
  const trigger = useRef<HTMLButtonElement>(null);
  const pencil = useRef<HTMLButtonElement>(null);
  const restore = useRef<"discount" | "rates" | undefined>(undefined);
  function start(mode: "discount" | "rates") {
    restore.current = mode;
    open(mode);
  }
  useEffect(() => {
    if (inline || disabled || !restore.current) return;
    if (document.activeElement === document.body)
      (restore.current === "discount" ? trigger : pencil).current?.focus({ preventScroll: true });
    restore.current = undefined;
  }, [inline, disabled]);
  if (inline) return <InlineDiscount {...props} />;
  return <div className="account-quote-tools">
    <button type="button" className="account-quote-discount" ref={trigger} aria-label={discount}
      disabled={disabled} data-relay-tooltip={discount} onClick={() => start("discount")}>
      <span>{t("accountPricing.discountShort")}</span>
      <bdi>{account.discount_bps === null ? "—" : `${(account.discount_bps / 100).toLocaleString(locale)}%`}</bdi>
    </button>
    <button type="button" className="relay-icon-button" ref={pencil} aria-label={edit} aria-haspopup="dialog"
      data-relay-tooltip={edit} disabled={disabled} onClick={() => start("rates")}><Pencil aria-hidden /></button>
  </div>;
}

function InlineDiscount(props: EditorProps) {
  const { t } = useLocale();
  const { snapshot, draft, setDraft, key, item, busy, blocked, error, reload, retryRead, canSave, save } = useAccountPrice(props);
  const entry = modelEntry(draft.models, key) ?? emptyModelPriceDraft();
  const inherited = inheritedDiscount(snapshot?.pool_discounts, key, props.publisher, parseDiscount(draft.discount));
  return <form className="account-quote-tools" aria-busy={busy || !error && !snapshot}
    onKeyDown={event => { if (event.key === "Escape" && !busy) { event.stopPropagation(); props.close(); } }}
    onSubmit={event => { event.preventDefault(); void save(); }}>
    <span>{t("accountPricing.discountShort")}</span>
    {item && !reload && <PricePercent autoFocus maxLength={6} value={entry.discount} disabled={blocked}
      aria-label={t("accountPricing.editDiscount", { name: props.account.label })} placeholder={discountText(inherited.value)}
      aria-invalid={parseDiscount(entry.discount) === null || undefined} onFocus={event => event.currentTarget.select()}
      onChange={event => setDraft({ ...draft, models: { ...draft.models, [key]: { ...entry, discount: event.currentTarget.value } } })} />}
    {reload ? <button className="relay-icon-button" type="button" disabled={blocked} aria-label={t("common.retry")}
      onClick={retryRead}><RefreshCw aria-hidden /></button>
      : <button className="relay-icon-button" type="submit" disabled={!canSave} aria-label={t("common.save")}><Check aria-hidden /></button>}
    <button className="relay-icon-button" type="button" disabled={busy} aria-label={t("common.cancel")} onClick={props.close}><X aria-hidden /></button>
    {error && <small role="alert">{t(error)}</small>}
  </form>;
}

export function AccountModelPriceDialog(props: EditorProps) {
  const { t, locale } = useLocale();
  const { account, model, publisher, after, close } = props;
  const { snapshot, draft, setDraft, busy, error, key, item, pricesChanged, blocked, reload, canSave, save, reset, retryRead } = useAccountPrice(props);
  return <Dialog className="account-model-price-dialog" title={t("accountPricing.accountRates")}
    subtitle={`${account.label} · ${model}`} onClose={close} dismissible={!busy} closeOnBackdrop={!pricesChanged}
    footer={<>
      {item && !reload && <button type="button" className="relay-button account-price-reset"
        disabled={blocked || !modelEntry(draft.models, key)} onClick={reset}>{t("accountPricing.resetRates")}</button>}
      <button type="button" className="relay-button" disabled={busy} onClick={close}>{t("common.cancel")}</button>
      {reload ? <button type="button" className="relay-button primary" disabled={blocked} onClick={retryRead}>
        {t("common.retry")}</button> : <button type="button" className="relay-button primary" disabled={!canSave}
        onClick={() => void save()}>{t("common.save")}</button>}
    </>}>
    {!snapshot && !error && <WorkspacePending />}
    {item && <AccountPricingEditor single initialAfter={after} models={[{ ...item, publisher, protocol: account.supply?.protocol }]} draft={draft} locale={locale} labels={accountPricingLabels(t)}
      disabled={blocked || reload} onChange={setDraft} pool={snapshot?.pool_discounts} />}
    {error && <p className="owner-member-error" role="alert">{t(error)}</p>}
  </Dialog>;
}
