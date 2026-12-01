import { useEffect, useId, useRef, useState } from "react";
import { ControlError, uuidText } from "../../api/control";
import { parseMicroUsdInput } from "../../api/moneyInput";
import { changeReferrals, readOwnerReferrals, type ReferralOwnerCommand } from "../../api/ownerReferrals";
import { OwnerConfirmationCancelled, ownerConfirmationMessage } from "../../api/ownerSession";
import { CopyButton } from "../../components/CopyButton";
import { Dialog } from "../../components/Dialog";
import { Wallet } from "../../components/Icons";
import { WorkspaceEmpty } from "../../components/WorkspaceEmpty";
import { useFormatters } from "../../i18n/format";
import { useLocale } from "../../i18n/LocaleProvider";
import type { MessageKey } from "../../i18n/types";
import { payoutLabels } from "../public/ReferralActions";
import "./owner-referrals.css";
import "../public/customer-profile.css";

type Data = Awaited<ReturnType<typeof readOwnerReferrals>>;
type Mode = "method" | "destination" | "partner" | "promo" | "risk";
type Decision = "start" | "paid" | "decline" | "failed";
const settings = { method: "referral.ownerMethod", destination: "referral.ownerDestination", partner: "referral.ownerTier",
  promo: "referral.ownerPromo", risk: "referral.ownerRisk" } as const;
const decisions = { start: "referral.ownerStart", paid: "referral.ownerPaid", decline: "referral.ownerDecline",
  failed: "referral.ownerFailed" } as const;
const notes = { start: "referral.ownerStartNote", paid: "referral.ownerPaidNote", decline: "referral.ownerReleaseNote",
  failed: "referral.ownerFailedNote" } as const;
const problem: Record<string, MessageKey> = {
  referral_not_due: "referral.ownerNotDue", referral_balance: "referral.insufficient",
  referral_changed: "referral.changed", not_found: "referral.ownerMissing",
};

export function OwnerReferrals({ csrf }: { csrf: string }) {
  const { t, locale } = useLocale();
  const { formatUsd } = useFormatters();
  const [data, setData] = useState<Data>();
  const [loading, setLoading] = useState(true);
  const [revision, reload] = useState(0);
  const [error, setError] = useState<MessageKey>();
  const [busy, setBusy] = useState(false);
  const [confirm, setConfirm] = useState<{ decision: Decision; payout: Data["payouts"][number] }>();
  const [reference, setReference] = useState("");
  const retry = useRef<{ body: string; operation: string }>(undefined);
  const inFlight = useRef(false);
  const referenceId = useId();
  const dt = new Intl.DateTimeFormat(locale, { dateStyle: "medium", timeStyle: "short" });
  const deny = (e: unknown) => {
    if (e instanceof ControlError && e.status === 401) { location.replace("/admin/login"); return true; }
    return false;
  };

  useEffect(() => {
    const req = new AbortController();
    void readOwnerReferrals(req.signal).then(v => { if (!req.signal.aborted) setData(v); })
      .catch(e => { if (!req.signal.aborted && !deny(e)) setError("unavailable.server"); })
      .finally(() => { if (!req.signal.aborted) setLoading(false); });
    return () => req.abort();
  }, [revision]);
  function refresh() { setError(undefined); setLoading(true); reload(n => n + 1); }

  async function submit(command: ReferralOwnerCommand) {
    if (inFlight.current) return;
    inFlight.current = true;
    setBusy(true); setError(undefined);
    const body = JSON.stringify(command);
    const operation = retry.current?.body === body ? retry.current.operation : crypto.randomUUID();
    retry.current = { body, operation };
    try {
      await changeReferrals(csrf, command, operation);
      retry.current = undefined; setConfirm(undefined); refresh();
    } catch (e) {
      if (!(e instanceof OwnerConfirmationCancelled) && !deny(e)) setError(ownerConfirmationMessage(e) ??
        (e instanceof ControlError ? problem[e.code ?? ""] : undefined) ?? "referral.unconfirmed");
    } finally { setBusy(false); inFlight.current = false; }
  }

  const open = (decision: Decision, payout: Data["payouts"][number]) => {
    setError(undefined); setReference(""); setConfirm({ decision, payout });
  };
  return <div className="owner-referrals" aria-busy={busy || loading}>
    <section aria-label={t("referral.ownerQueue")} className="owner-refunds">
      <div className="owner-refund-header"><h2>{t("referral.ownerQueue")}</h2>
        <button type="button" className="button" disabled={busy || loading} onClick={refresh}>{t("checkout.refresh")}</button></div>
      {error && !confirm && <p role="alert" className="profile-error">{t(error)}</p>}
      {loading && !data && <p role="status">{t("unavailable.connecting")}</p>}
      {data && !data.payouts.length && <WorkspaceEmpty compact icon={Wallet} title={t("referral.ownerEmpty")} />}
      {!!data?.payouts.length && <ul className="own-key-list">{data.payouts.map(p => <li key={p.id}>
        <div className="own-key-detail">
          <strong>{t(p.method === "card" ? "referral.card" : "referral.usdt")} · {formatUsd(p.amount - p.fee)}</strong>
          <span>{t(payoutLabels[p.state])} · {dt.format(p.due * 1000)}</span>
          <a className="entry-account-link" href={`/admin/customers/${p.workspace}`}>{t("access.case")}</a>
          {(p.state === "requested" || p.state === "processing") && <div className="profile-inline">
            <CopyButton text={p.id} label={t("referral.ownerCopyPayout")} />
            <CopyButton text={p.destination} label={t("referral.ownerCopyRecipient")} />
          </div>}
          {p.reference && <code>{p.reference}</code>}
        </div>
        <div className="profile-inline">
          {p.state === "requested" && <>
            <button className="button" type="button" disabled={busy || p.due * 1000 > Date.now()} onClick={() => open("start", p)}>{t(decisions.start)}</button>
            <button className="button" type="button" disabled={busy} onClick={() => open("decline", p)}>{t(decisions.decline)}</button>
          </>}
          {p.state === "processing" && <>
            <button className="button" type="button" disabled={busy} onClick={() => open("paid", p)}>{t(decisions.paid)}</button>
            <button className="button" type="button" disabled={busy} onClick={() => open("failed", p)}>{t(decisions.failed)}</button>
          </>}
        </div>
      </li>)}</ul>}
    </section>
    {data && <OwnerReferralSettings data={data} busy={busy} submit={submit} />}
    {confirm && <Dialog className="customer-totp-dialog" title={t(decisions[confirm.decision])} dismissible={!busy}
      onClose={() => { setConfirm(undefined); setError(undefined); }}>
      <form className="profile-referral-form" onSubmit={e => {
        e.preventDefault();
        const target = confirm.payout.id;
        if (confirm.decision !== "paid") void submit({ action: confirm.decision, target });
        else if (uuidText.test(reference)) void submit({ action: "paid", target, reference });
      }}>
        <p className="customer-profile-note">{t("referral.ownerDecisionAmount", {
          amount: formatUsd(confirm.payout.amount - confirm.payout.fee),
        })} {t(notes[confirm.decision])}</p>
        {confirm.decision === "paid" && <>
          <label htmlFor={referenceId}>{t("referral.ownerReference")}</label>
          <input id={referenceId} dir="ltr" data-initial-focus value={reference} maxLength={36} disabled={busy}
            onChange={e => setReference(e.target.value.trim().toLowerCase())} />
        </>}
        {error && <p role="alert" className="profile-error">{t(error)}</p>}
        <button className="button primary-button" type="submit" disabled={busy || (confirm.decision === "paid" && !uuidText.test(reference))}>
          {t("referral.ownerSave")}
        </button>
      </form>
    </Dialog>}
  </div>;
}

function OwnerReferralSettings({ data, busy, submit }: { data: Data; busy: boolean; submit: (v: ReferralOwnerCommand) => Promise<void> }) {
  const { t } = useLocale();
  const { formatUsd } = useFormatters();
  const [mode, setMode] = useState<Mode>("method");
  const [method, setMethod] = useState<"card" | "usdt">("card");
  const [target, setTarget] = useState("");
  const [value, setValue] = useState("");
  const [enabled, setEnabled] = useState(true);
  const id = target.trim().toLowerCase();
  const ref = value.trim().toLowerCase();
  const shortDecimal = /^\d{1,2}(?:[.,]\d{1,2})?$/.test(value);
  const number = shortDecimal ? Number(value.replace(",", ".")) : NaN;
  const fee = parseMicroUsdInput(value) ?? 0n;
  const valid = (mode === "method" || uuidText.test(id)) && (!enabled || (
    mode === "method" ? shortDecimal && fee < 50_000_000n :
    mode === "destination" ? uuidText.test(ref) : mode === "promo" ? number >= 7 && number <= 10 : true
  ));
  return <details className="owner-referral-settings">
    <summary>{t("referral.ownerSettings")}</summary>
    {!!data.methods.length && <dl>{data.methods.map(m => <div key={m.code}>
      <dt>{t(m.code === "card" ? "referral.card" : "referral.usdt")}</dt>
      <dd>{m.enabled ? formatUsd(m.fee) : t("referral.ownerDisable")}</dd>
    </div>)}</dl>}
    <form className="owner-setup-form owner-referral-form" onSubmit={e => {
      e.preventDefault(); if (!valid) return;
      if (mode === "method") void submit({ action: mode, method, value: enabled ? Number(fee) : -1 });
      else if (mode === "destination") void submit({ action: mode, target: id, method, ...(enabled && { reference: ref }) });
      else void submit({ action: mode, target: id, value: !enabled ? 0 : mode === "promo" ? Math.round(number * 100) : 1 });
    }}>
      <label>{t("referral.ownerAction")}<select value={mode} disabled={busy} onChange={e => {
        setMode(e.target.value as Mode); setTarget(""); setValue("");
      }}>{Object.entries(settings).map(([v, key]) => <option key={v} value={v}>{t(key)}</option>)}</select></label>
      {(mode === "method" || mode === "destination") && <label>{t("referral.method")}
        <select value={method} disabled={busy} onChange={e => setMethod(e.target.value as typeof method)}>
          <option value="card">{t("referral.card")}</option><option value="usdt">{t("referral.usdt")}</option>
        </select></label>}
      {mode !== "method" && <label>{t(mode === "risk" ? "referral.ownerPayment" : "referral.ownerWorkspace")}
        <input dir="ltr" value={target} disabled={busy} maxLength={36} onChange={e => setTarget(e.target.value)} /></label>}
      <label>{t("referral.ownerStatus")}<select value={enabled ? "on" : "off"} disabled={busy} onChange={e => setEnabled(e.target.value === "on")}>
        <option value="on">{t("referral.ownerEnable")}</option><option value="off">{t("referral.ownerDisable")}</option>
      </select></label>
      {enabled && (mode === "method" || mode === "destination" || mode === "promo") &&
        <label>{t(mode === "method" ? "referral.ownerFee" : mode === "promo" ? "referral.ownerRate" : "referral.ownerDestinationRef")}
          <input dir="ltr" inputMode={mode === "destination" ? "text" : "decimal"} value={value} disabled={busy} maxLength={36}
            onChange={e => setValue(e.target.value)} /></label>}
      <button type="submit" className="button primary-button" disabled={busy || !valid}>{t("referral.ownerSave")}</button>
    </form>
  </details>;
}
