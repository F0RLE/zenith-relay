import { useCallback, useId, useRef, useState } from "react";
import { payoutAtoms, payoutCentsUnit, payoutMinimum, walletAddress, type CustomerReferralsData, type ReferralAction } from "@/api/customer/customerReferrals";
import { ControlError } from "@/api/control";
import { formatMicroUsdInput, parseMicroUsdInput } from "@/api/moneyInput";
import { maxI64 } from "@/api/wireDecimal";
import { Dialog } from "@/components/Dialog";
import { OptionMenu } from "@/components/OptionMenu";
import { useWorkspaceFeedback } from "@/features/app/WorkspaceFeedback";
import { useLocale } from "@/i18n/LocaleProvider";
import { FailureNotice } from "@shared/ui/FailureNotice";
import type { MessageKey } from "@/i18n/types";
import { formatUsd, formatUtcMinute } from "@/i18n/values";
import { formatAssetAmount } from "../referrals/payoutPresentation";
import { pendingReferralTransfer, storeReferralTransfer } from "./referralTransferRecovery";

type Mode = "api" | "payout";
function actionError(error: unknown): MessageKey | undefined {
  if (!(error instanceof ControlError)) return;
  switch (error.code) {
    case "referral_invalid": return "referral.invalidAmount";
    case "referral_closed": return "referral.closed";
    case "referral_balance": return "referral.insufficient";
    case "referral_changed": return "referral.changed";
    case "referral_address": return "referral.addressInvalid";
  }
}

export function ReferralActions({ data, apply, workspace }: {
  data: CustomerReferralsData; apply: (action: ReferralAction) => Promise<void>; workspace?: string | undefined;
}) {
  const { t, locale } = useLocale();
  const field = useId();
  const [mode, setMode] = useState<Mode>();
  const [text, setText] = useState("");
  const [method, setMethod] = useState("");
  const [entered, setEntered] = useState<{ address: string; route: string }>();
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<MessageKey>();
  const { success } = useWorkspaceFeedback();
  const [retry, setRetry] = useState<ReferralAction | undefined>(() => pendingReferralTransfer(workspace));
  const toolbar = useRef<HTMLDivElement>(null);
  const running = useRef(false);
  const pending = retry?.kind === mode ? retry : undefined;
  const pendingWallet = pending?.kind === "payout" ? pending : undefined;
  const selected = pendingWallet?.terms ?? data.methods.find(m => m.code === method) ?? data.methods[0];
  const route = selected ? `${selected.code}:${selected.asset}:${selected.network}` : "";
  const address = pendingWallet?.address ?? (entered?.route === route ? entered.address : "");
  const assets = [...new Set(data.methods.map(m => m.asset))];
  const networks = data.methods.filter(m => m.asset === selected?.asset);
  const amount = parseMicroUsdInput(text) ?? 0n;
  const atoms = selected ? payoutAtoms(amount, selected) : 0n;
  const destination = address.trim();
  const openPayout = data.payouts.some(p => p.state === "requested" || p.state === "processing");
  const canTransfer = data.canRedeem && data.available > 0n;
  const payoutBlock = openPayout ? "referral.payoutPending" : !data.canRedeem ? "referral.payoutUnavailable"
    : data.available < payoutMinimum ? "referral.payoutFrom" : undefined;
  const validAmount = amount > 0n && amount <= data.available && amount <= maxI64;
  const validQuote = validAmount && amount >= payoutMinimum && amount % payoutCentsUnit === 0n && atoms > 0n;
  const valid = !!pending || (canTransfer && (mode === "api" ? validAmount
    : !payoutBlock && selected && validQuote && walletAddress.test(destination)));
  const locked = busy || Boolean(pending);
  const maxAmount = data.available < maxI64 ? data.available : maxI64;
  const usd = (n: bigint) => formatUsd(n, locale);
  const minimum = usd(payoutMinimum);
  const focusFallback = useCallback(() => {
    const target = toolbar.current?.querySelector<HTMLButtonElement>("button:enabled") ?? toolbar.current?.closest<HTMLElement>("#referrals");
    target?.focus({ preventScroll: true });
  }, []);
  function show(next: Mode) {
    const saved = retry ?? pendingReferralTransfer(workspace);
    setRetry(saved);
    setProblem(undefined);
    setText(saved ? formatMicroUsdInput(saved.amount) : "");
    setMethod(saved?.kind === "payout" ? saved.terms.code : "");
    setEntered(undefined);
    setMode(saved?.kind ?? next);
  }
  function close() {
    if (running.current) return;
    setProblem(undefined);
    setMode(undefined);
  }
  async function submit() {
    if (!valid || !mode || running.current) return;
    const base = { operation: pending?.operation ?? crypto.randomUUID(), amount };
    const action: ReferralAction = pending ?? (mode === "payout" && selected
      ? { ...base, kind: "payout", terms: selected, due: data.nextPayout, address: destination }
      : { ...base, kind: "api" });
    running.current = true;
    setBusy(true); setProblem(undefined);
    storeReferralTransfer(workspace, action, true);
    try {
      await apply(action);
      storeReferralTransfer(workspace, action, false);
      setRetry(undefined);
      setMode(undefined);
      success(t(mode === "api" ? "referral.transferred" : "referral.payoutSubmitted"));
    } catch (e) {
      const key = actionError(e);
      if (key) storeReferralTransfer(workspace, action, false);
      setRetry(key ? undefined : action);
      if (key) setProblem(key);
    } finally { running.current = false; setBusy(false); }
  }
  const error = problem ?? (pending && !busy ? "referral.unconfirmed" : undefined);
  const withMethod = mode === "payout" && selected;
  const addressError = error === "referral.addressInvalid";
  const showWithdraw = assets.length > 0 || retry?.kind === "payout";
  const blocked = retry ? "referral.unconfirmed" : showWithdraw ? payoutBlock : undefined;
  return <>
    <div ref={toolbar} className="profile-referral-buttons" role="group" aria-label={t("referral.action")}>
      <button type="button" className="button" data-referral-action="api" aria-haspopup="dialog"
        disabled={retry ? retry.kind !== "api" : !canTransfer}
        aria-describedby={retry?.kind === "payout" ? `${field}-availability` : undefined}
        onClick={() => show("api")}>{t("referral.toApiMode")}</button>
      {showWithdraw && <button type="button" className="button quiet-button" data-referral-action="payout" aria-haspopup="dialog"
        disabled={retry ? retry.kind !== "payout" : Boolean(payoutBlock)}
        aria-describedby={blocked && retry?.kind !== "payout" ? `${field}-availability` : undefined}
        onClick={() => show("payout")}>{t("referral.withdraw")}</button>}
    </div>
    {blocked && <p id={`${field}-availability`} className="profile-referral-availability">{t(blocked, { amount: minimum })}</p>}
    {mode && <Dialog title={t(mode === "api" ? "referral.toApi" : "referral.withdraw")} onClose={close}
      className="profile-referral-dialog" dismissible={!busy} focusFallback={focusFallback}>
      <form className="profile-referral-form" onSubmit={e => { e.preventDefault(); void submit(); }}>
        <div className="profile-referral-fields">
          <div className="profile-referral-field">
            <label htmlFor={field}>{t("billing.amountUsd")}</label>
            <div className="profile-referral-input">
              <input id={field} dir="ltr" autoComplete="off" disabled={locked} inputMode="decimal"
                placeholder={mode === "payout" ? t("referral.fromAmount", { amount: minimum }) : undefined}
                maxLength={20} value={text}
                onChange={e => { setText(e.target.value); setProblem(undefined); }} />
              <button type="button" className="text-button" disabled={locked || (mode === "payout" ? Boolean(payoutBlock) : !canTransfer)}
                onClick={() => {
                  setText(formatMicroUsdInput(mode === "payout" ? maxAmount / payoutCentsUnit * payoutCentsUnit : maxAmount));
                  setProblem(undefined);
                }}>{t("referral.max")}</button>
            </div>
          </div>
          {withMethod && <>
            <div className="profile-payout-route">
              <div className="profile-referral-field">
                <span>{t("referral.asset")}</span>
                {!pendingWallet && assets.length > 1 ? <OptionMenu label={t("referral.asset")}
                  options={assets.map(asset => ({ value: asset, label: asset }))} value={withMethod.asset} disabled={locked}
                  onChange={asset => {
                    setMethod(data.methods.find(m => m.asset === asset)!.code);
                    setEntered(undefined); setProblem(undefined);
                  }} /> : <strong>{withMethod.asset}</strong>}
              </div>
              <div className="profile-referral-field">
                <span>{t("referral.network")}</span>
                {!pendingWallet && networks.length > 1 ? <OptionMenu label={t("referral.network")}
                  options={networks.map(m => ({ value: m.code, label: m.network }))} value={withMethod.code} disabled={locked}
                  onChange={v => { setMethod(v); setEntered(undefined); setProblem(undefined); }} /> : <strong>{withMethod.network}</strong>}
              </div>
            </div>
            <div className="profile-referral-field">
              <label htmlFor={`${field}-wallet`}>{t("referral.address")}</label>
              <input id={`${field}-wallet`} className="profile-payout-address" dir="ltr" autoComplete="off" spellCheck={false} autoCapitalize="none"
                aria-describedby={`${field}-address-note`} aria-invalid={addressError || undefined} maxLength={160}
                value={address} readOnly={locked} onChange={e => { setEntered({ address: e.target.value, route }); setProblem(undefined); }} />
              <p id={`${field}-address-note`} className={addressError ? "profile-error" : "customer-profile-note"}
                role={addressError ? "alert" : undefined}>{t(addressError ? "referral.addressInvalid" : "referral.addressNote")}</p>
            </div>
          </>}
        </div>
        {mode === "api" && <p className="customer-profile-note">{t("referral.apiNote")}</p>}
        {withMethod && <>
          <dl className="profile-payout-quote" aria-live="polite">
            <div><dt>{t("referral.fee")}</dt><dd>{withMethod.fee > 0n
              ? t(withMethod.feePayer === "operator" ? "referral.feeOperator" : "referral.feeRecipient", { fee: usd(withMethod.fee) })
              : usd(0n)}</dd></div>
            <div><dt>{t("referral.receive")}</dt><dd>{validQuote || pendingWallet
              ? <bdi>{formatAssetAmount(atoms, withMethod.decimals, withMethod.asset, locale)}</bdi> : "—"}</dd></div>
          </dl>
          <p className="customer-profile-note">{validQuote || pendingWallet
            ? t("referral.payoutFromDate", { date: formatUtcMinute(pendingWallet?.due ?? data.nextPayout, locale) })
            : t("referral.payoutMinimum", { amount: minimum })}</p>
        </>}
        {error && !addressError && <FailureNotice message={t(error)} />}
        <div className="profile-referral-form-actions">
          <button type="button" className="text-button profile-referral-cancel" data-initial-focus
            disabled={busy} onClick={close}>{t("common.cancel")}</button>
          <button type="submit" className="button primary-button" disabled={busy || !valid}>
            {t(pending ? "referral.checkResult" : mode === "api" ? "referral.toApi" : "referral.requestPayout")}
          </button>
        </div>
      </form>
    </Dialog>}
  </>;
}
