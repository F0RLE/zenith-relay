import { useCallback, useEffect, useId, useRef, useState } from "react";
import { ControlError } from "@/api/control";
import { readFailure } from "@/features/changeFailure";
import { transferReference, type PayoutTab } from "@/api/customer/customerReferrals";
import {
  changeReferrals, readOwnerReferrals, referralPageSize, type OwnerReferralsData, type ReferralOwnerCommand,
} from "@/api/owner/ownerReferrals";
import { OwnerConfirmationCancelled, ownerConfirmationMessage } from "@/api/owner/ownerSession";
import { redirectOnOwnerUnauthorized } from "@/api/owner/ownerNavigation";
import { ActionConfirmationDialog } from "@/components/ActionConfirmationDialog";
import { CopyButton } from "@/components/CopyButton";
import { Dialog } from "@/components/Dialog";
import { CircleX, RefreshCw, Wallet } from "@/components/Icons";
import { Pagination } from "@/components/Pagination";
import { ResourceMenu } from "@/components/ResourceMenu";
import { WorkspaceEmpty } from "@/components/WorkspaceEmpty";
import { WorkspacePending } from "@/components/WorkspacePending";
import { useLocale } from "@/i18n/LocaleProvider";
import { FailureNotice } from "@shared/ui/FailureNotice";
import { useWorkspaceFeedback, WorkspaceFailure, WorkspaceReadFailure } from "@/features/app/WorkspaceFeedback";
import type { MessageKey } from "@/i18n/types";
import { formatUsd, formatUtcMinute } from "@/i18n/values";
import { payoutAmount, payoutLabels, payoutNetwork, payoutTabs } from "@/features/referrals/payoutPresentation";
import { OwnerSectionHeader } from "../components/OwnerSectionHeader";
import "../connections/owner-resource-cards.css";
import "./owner-referrals.css";
import "@/features/public/customer-profile.css";

type Payout = OwnerReferralsData["payouts"][number];
type Decision = ReferralOwnerCommand["action"];
type Review = Exclude<Decision, "failed">;
type Read = typeof readOwnerReferrals;
type Queue = { page: number; data: OwnerReferralsData };
const declineDelay = 3;
const decisions = { start: "referral.ownerStart", paid: "referral.ownerPaid", decline: "referral.ownerDecline",
  failed: "referral.ownerFailed" } as const;
const notes = { start: "referral.ownerStartNote", paid: "referral.ownerPaidNote" } as const;
const problems: Record<string, MessageKey> = {
  referral_not_due: "referral.ownerNotDue", referral_balance: "referral.insufficient", referral_changed: "referral.changed",
  referral_invalid: "referral.ownerInvalidReference", referral_duplicate_reference: "referral.ownerDuplicateReference",
  not_found: "referral.ownerMissing",
};

export function OwnerReferrals({ csrf }: { csrf: string }) {
  return <OwnerReferralsWorkspace read={readOwnerReferrals}
    change={(command, operation) => changeReferrals(csrf, command, operation)} customerCases />;
}

export function OwnerReferralsWorkspace({ read, change, customerCases = false }: {
  read: Read; change: (command: ReferralOwnerCommand, operation: string) => Promise<void>;
  customerCases?: boolean;
}) {
  const { t, locale } = useLocale();
  const { success } = useWorkspaceFeedback();
  const [tab, setTab] = useState<PayoutTab>("current");
  const [page, setPage] = useState(1);
  const [cache, setCache] = useState<Partial<Record<PayoutTab, Queue>>>({});
  const [loading, setLoading] = useState(true);
  const [revision, reload] = useState(0);
  const [readProblem, setReadProblem] = useState<MessageKey>();
  const readFailed = !!readProblem;
  const acknowledged = useRef(false);
  const [error, setError] = useState<MessageKey>();
  const [stale, setStale] = useState(false);
  const [busy, setBusy] = useState(false);
  const [confirm, setConfirm] = useState<{ decision: Review; payout: Payout }>();
  const [reference, setReference] = useState("");
  const retry = useRef<{ body: string; operation: string }>(undefined);
  const inFlight = useRef(false);
  const root = useRef<HTMLDivElement>(null);
  const focusQueue = useCallback(() => root.current?.querySelector<HTMLButtonElement>(".relay-tabs button[aria-pressed=true]")
    ?.focus({ preventScroll: true }), []);
  const referenceId = useId();
  const queue = cache[tab]?.page === page ? cache[tab]?.data : undefined;

  useEffect(() => {
    const req = new AbortController();
    setReadProblem(undefined); setLoading(true);
    void read(tab, page, AbortSignal.any([req.signal, AbortSignal.timeout(12000)])).then(data => {
      if (req.signal.aborted) return;
      const last = Math.max(1, Math.ceil(data.count / referralPageSize));
      if (page > last) setPage(last);
      else {
        acknowledged.current = false;
        setCache(current => ({ ...current, [tab]: { page, data } }));
      }
    }).catch(e => {
      if (req.signal.aborted) return;
      if (!redirectOnOwnerUnauthorized(e)) setReadProblem(acknowledged.current ? "change.stale" : readFailure(e));
    }).finally(() => { if (!req.signal.aborted) setLoading(false); });
    return () => req.abort();
  }, [read, revision, tab, page]);
  function refresh() { setReadProblem(undefined); setError(undefined); setLoading(true); reload(n => n + 1); }

  async function submit(command: ReferralOwnerCommand) {
    if (inFlight.current || (command.action !== "failed" && stale)) return;
    inFlight.current = true; setBusy(true); setError(undefined);
    const body = JSON.stringify(command);
    const operation = retry.current?.body === body ? retry.current.operation : crypto.randomUUID();
    retry.current = { body, operation };
    try {
      await change(command, operation);
      acknowledged.current = true;
      retry.current = undefined;
      if (command.action === "failed") focusQueue();
      setConfirm(undefined);
      setCache({});
      success(t("feedback.saved"));
      refresh();
    } catch (e) {
      if (!redirectOnOwnerUnauthorized(e) && !(e instanceof OwnerConfirmationCancelled)) {
        const code = e instanceof ControlError ? e.code ?? "" : "";
        if (code === "referral_changed" || code === "not_found" || code === "referral_not_due" || code === "referral_balance") {
          setStale(true);
          retry.current = undefined;
          reload(n => n + 1);
        }
        setError(ownerConfirmationMessage(e) ?? (Object.hasOwn(problems, code) ? problems[code] : undefined) ?? "referral.unconfirmed");
      }
    } finally { setBusy(false); inFlight.current = false; }
  }

  function act(decision: Decision, payout: Payout) {
    if (decision === "failed") {
      void submit({ action: decision, target: payout.id });
      return;
    }
    setError(undefined); setStale(false); setReference(""); setConfirm({ decision, payout });
  }
  function close() { setConfirm(undefined); setError(undefined); }
  const pending = busy || loading;
  return <div className="owner-referrals" ref={root}>
    <OwnerSectionHeader title="referral.ownerTitle" group="referral.ownerQueue" tabs={payoutTabs} tab={tab}
      select={next => {
        if (next === tab || inFlight.current) return;
        setTab(next); setPage(1); setReadProblem(undefined); setLoading(true);
      }}
      action={<button type="button" className="relay-icon-button" disabled={pending} onClick={refresh}
        aria-label={t("referral.ownerRefresh")} data-relay-tooltip={t("referral.ownerRefresh")}><RefreshCw aria-hidden /></button>} />
    <section className="owner-payout-queue" aria-label={t("referral.ownerQueue")} aria-busy={pending}>
      {readProblem && (queue ? <WorkspaceReadFailure message={t(readProblem)} retry={refresh} busy={pending} />
        : <FailureNotice message={t(readProblem)} />)}
      {error && !confirm && <WorkspaceFailure message={t(error)} keep={error === "referral.unconfirmed" ? "check" : undefined}
        action={pending ? undefined : { label: t("change.check"), run: refresh }} />}
      {loading && !queue && <WorkspacePending />}
      {queue && queue.payouts.length === 0 && !readFailed && <WorkspaceEmpty compact icon={Wallet}
        title={t(tab === "paid" ? "referral.noPaid" : "referral.ownerEmpty")} />}
      {!!queue?.payouts.length && <ul className="owner-resource-grid owner-payout-list" role="list">
        {queue.payouts.map(p => <PayoutCard key={p.id} payout={p} customerCase={customerCases} busy={pending || readFailed} act={act} />)}
      </ul>}
      {!!queue && queue.count > referralPageSize && <Pagination label={t("referral.ownerQueue")} count={queue.count}
        page={page} size={referralPageSize} busy={pending} onPage={setPage} />}
    </section>
    {confirm?.decision === "decline" && <DeclinePayoutDialog payout={confirm.payout} busy={busy} stale={stale} error={error}
      close={close} focusFallback={focusQueue} decline={() => { void submit({ action: "decline", target: confirm.payout.id }); }} />}
    {confirm && confirm.decision !== "decline" && <Dialog className="profile-referral-dialog"
      title={t(decisions[confirm.decision])} dismissible={!busy} focusFallback={focusQueue} onClose={close}>
      <form className="profile-referral-form" onSubmit={e => {
        e.preventDefault();
        const target = confirm.payout.id;
        if (confirm.decision !== "paid") void submit({ action: confirm.decision, target });
        else if (transferReference.test(reference.trim())) void submit({ action: "paid", target, reference: reference.trim() });
      }}>
        <div className="owner-payout-confirm-summary">
          <strong><bdi>{payoutAmount(confirm.payout, locale)}</bdi></strong>
          <PayoutRoute payout={confirm.payout} />
        </div>
        <p className="customer-profile-note">{t(notes[confirm.decision])}</p>
        {confirm.decision === "paid" && <div className="profile-referral-field">
          <label htmlFor={referenceId}>{t("referral.ownerReference")}</label>
          <input id={referenceId} dir="ltr" data-initial-focus autoComplete="off" spellCheck={false} autoCapitalize="none"
              value={reference} maxLength={160} disabled={busy || stale} onChange={e => { setReference(e.target.value); setError(undefined); }} />
        </div>}
        {error && <FailureNotice message={t(error)} />}
        <div className="profile-referral-form-actions">
          <button type="button" className="text-button profile-referral-cancel" disabled={busy}
            data-initial-focus={confirm.decision !== "paid" ? "" : undefined} onClick={close}>{t("common.cancel")}</button>
          <button className="button primary-button" type="submit"
            disabled={busy || stale || (confirm.decision === "paid" && !transferReference.test(reference.trim()))}>{t(decisions[confirm.decision])}</button>
        </div>
      </form>
    </Dialog>}
  </div>;
}

function DeclinePayoutDialog({ payout, busy, stale, error, close, focusFallback, decline }: {
  payout: Payout; busy: boolean; stale: boolean; error: MessageKey | undefined;
  close: () => void; focusFallback: () => void; decline: () => void;
}) {
  const { t, locale } = useLocale();
  const [remaining, setRemaining] = useState(declineDelay);
  useEffect(() => {
    const deadline = performance.now() + declineDelay * 1000;
    const timer = window.setInterval(() => {
      const seconds = Math.max(0, Math.ceil((deadline - performance.now()) / 1000));
      setRemaining(seconds);
      if (seconds === 0) window.clearInterval(timer);
    }, 100);
    return () => window.clearInterval(timer);
  }, []);
  return <ActionConfirmationDialog title={t(decisions.decline)} subject={payoutAmount(payout, locale)}
    consequence={t("referral.ownerReleaseNote")} confirmLabel={remaining > 0
      ? t("referral.ownerDeclineWait", { seconds: remaining }) : t(decisions.decline)}
    destructive busy={busy} blocked={stale || remaining > 0} close={close} focusFallback={focusFallback}
    confirm={() => { if (!remaining && !busy && !stale) decline(); }}>
    {error && <FailureNotice message={t(error)} />}
  </ActionConfirmationDialog>;
}

function PayoutRoute({ payout }: { payout: Payout }) {
  const { t } = useLocale();
  return <div className="owner-payout-route">
    <span><bdi>{payoutNetwork(payout, t)}</bdi></span>
    {payout.wallet ? <CopyButton text={payout.wallet.address} label={t("referral.copyAddress")} compact />
      : payout.destination && <CopyButton text={payout.destination} label={t("referral.ownerCopyLegacy")} compact />}
  </div>;
}

function PayoutCard({ payout: p, customerCase, busy, act }: {
  payout: Payout; customerCase: boolean; busy: boolean; act: (decision: Decision, p: Payout) => void;
}) {
  const { t, locale } = useLocale();
  const recipient = p.recipient || t("referral.ownerCustomer", { id: p.workspace.slice(0, 8) });
  const active = p.state === "requested" || p.state === "processing";
  const scheduled = p.state === "requested" && p.due * 1000 > Date.now();
  const utc = (seconds: number) => formatUtcMinute(seconds, locale).replace(/ UTC$/, "\u00a0UTC");
  return <li className="owner-resource-card owner-payout-card">
    <header className="owner-payout-heading">
      <div className="owner-payout-person">
        {customerCase ? <a className="entry-account-link" href={`/admin/customers/${p.workspace}`}><bdi>{recipient}</bdi></a>
          : <strong><bdi>{recipient}</bdi></strong>}
        <time dateTime={new Date(p.requested * 1000).toISOString()}>{utc(p.requested)}</time>
      </div>
      <div className="owner-payout-state">
        <span data-state={p.state}>{t(scheduled ? "referral.ownerScheduled" : payoutLabels[p.state])}</span>
        {(scheduled || p.changed !== null) && <small>{utc(scheduled ? p.due : p.changed ?? p.requested)}</small>}
      </div>
    </header>
    <div className="owner-payout-body">
      <div className="owner-payout-amount">
        <strong><bdi>{payoutAmount(p, locale)}</bdi></strong>
        {p.fee > 0n && <small>{t(p.wallet?.feePayer === "operator" ? "referral.feeOperator" : "referral.feeRecipient",
          { fee: formatUsd(p.fee, locale) })}</small>}
      </div>
      <PayoutRoute payout={p} />
      {p.reference && <code className="owner-payout-reference" dir="ltr">{p.reference}</code>}
    </div>
    {active && <footer className="owner-resource-footer owner-payout-actions">
      <button className="button" type="button" disabled={busy || scheduled} aria-haspopup="dialog"
        onClick={() => act(p.state === "requested" ? "start" : "paid", p)}>
        {t(decisions[p.state === "requested" ? "start" : "paid"])}
      </button>
      <ResourceMenu name={recipient} actions={[{
        label: t(decisions[p.state === "requested" ? "decline" : "failed"]), icon: <CircleX />,
        dialog: p.state === "requested", danger: p.state === "requested", disabled: busy,
        run: () => act(p.state === "requested" ? "decline" : "failed", p),
      }]} />
    </footer>}
  </li>;
}
