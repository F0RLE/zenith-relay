import { Fragment, useCallback, useEffect, useId, useRef, useState } from "react";
import { confirmTopUp, quoteTopUp, readCheckoutMethods, readTopUps, resumeTopUp } from "@/api/billing/checkout";
import type { CheckoutMethod, CheckoutQuote, TopUp } from "@/api/billing/checkout";
import { ControlError, isUuid, readControlOnce } from "@/api/control";
import { readFailure } from "@/features/changeFailure";
import { ControlFailureDetails } from "@/features/ControlFailureDetails";
import { FailureNotice } from "@shared/ui/FailureNotice";
import { formatMicroUsdInput, parseCreditInput } from "@/api/moneyInput";
import { CreditCard } from "@/components/Icons";
import { OptionMenu } from "@/components/OptionMenu";
import { Pagination } from "@/components/Pagination";
import { WorkspaceEmpty } from "@/components/WorkspaceEmpty";
import { WorkspacePending } from "@/components/WorkspacePending";
import { useLocale } from "@/i18n/LocaleProvider";
import type { MessageKey } from "@/i18n/types";
import { customerWalletEntryPath } from "../app/routes";
import { useFormatters } from "@/i18n/format";
import { BalancePanel, PaymentHistoryPanel, PaymentHistoryTable, PaymentMethodField, paymentsPerPage, type WalletBalance } from "./BillingPanels";
import { OwnRefund } from "./OwnRefund";
import "./checkout.css";

type Pending = { quote: string; operation: string };
type Page = Awaited<ReturnType<typeof readTopUps>>;
type Problem = { key: MessageKey; count?: number; limit?: number; inHistory?: boolean; stale?: boolean; cause?: ControlError | undefined };

function readPending(storage: string): Pending | null {
  try {
    const [quote, operation, extra] = (sessionStorage.getItem(storage) ?? "").split(":");
    if (extra === undefined && isUuid(quote) && isUuid(operation)) return { quote, operation };
  } catch { /* The list also recovers accepted operations. */ }
  return null;
}

const states = { processing: "checkout.processing", awaiting_payment: "checkout.awaiting",
  paid: "billing.credited", closed: "checkout.closed" } as const;

function redirectIfSignedOut(error: unknown) {
  if (!(error instanceof ControlError) || error.status !== 401) return false;
  location.replace("/login");
  return true;
}

export function OwnTopUps({ balance, csrf, workspace, onRefresh }: {
  balance: WalletBalance; csrf: string; workspace: string; onRefresh: () => void;
}) {
  const { t } = useLocale();
  const { formatMoney, formatUsd: money, formatUsdCode, formatUtcMinute } = useFormatters();
  const storage = "relay.pendingTopUp." + workspace;
  const [pending, setPending] = useState(() => readPending(storage));
  const [methods, setMethods] = useState<CheckoutMethod[]>();
  const [methodsFailed, setMethodsFailed] = useState(false);
  const [page, setPage] = useState<Page>();
  const [historyPage, setHistoryPage] = useState(1);
  const [methodId, setMethodId] = useState("");
  const method = methodsFailed ? undefined : (methods?.find(m => m.id === methodId) ?? methods?.[0]);
  const [amount, setAmount] = useState("");
  const [review, setReview] = useState<CheckoutQuote & { label: string }>();
  const [problem, setProblem] = useState<Problem>();
  const [busy, setBusy] = useState(false);
  const [resuming, setResuming] = useState<string>();
  const locked = useRef(false);
  const methodsRevision = useRef(0), historyRevision = useRef(0);
  const heading = useRef<HTMLHeadingElement>(null);
  const focusReview = useCallback((node: HTMLHeadingElement | null) => { node?.focus(); }, []);
  const form = useRef<HTMLFormElement>(null);
  const id = useId();
  const credit = parseCreditInput(amount);
  const valid = credit !== null && method && credit >= method.min && credit <= method.max &&
    (method.custom || method.quick.includes(credit));
  const focusForm = () => requestAnimationFrame(() => form.current?.focus({ preventScroll: true }));

  function replaceHistory(history: Page) {
    historyRevision.current++;
    setHistoryPage(1);
    setPage(history);
  }

  function updateMethods(value: CheckoutMethod[]) {
    methodsRevision.current++;
    setMethods(value);
    setMethodsFailed(false);
  }

  function failMethods(error: unknown) {
    if (!redirectIfSignedOut(error)) setMethodsFailed(true);
  }

  function remember(value: Pending | null) {
    setPending(value);
    try {
      if (value) sessionStorage.setItem(storage, value.quote + ":" + value.operation);
      else sessionStorage.removeItem(storage);
    } catch { /* Same-tab recovery still works. */ }
  }

  function fail(e: unknown, inHistory: boolean) {
    if (!redirectIfSignedOut(e)) setProblem({ key: pending ? "checkout.unconfirmed" : readFailure(e),
      inHistory: !pending && inHistory, cause: e instanceof ControlError ? e : undefined });
  }

  async function lookup(value: Pending, signal?: AbortSignal) {
    const found = (await readTopUps({ operation_id: value.operation }, signal)).items[0];
    if (found && found.quote !== value.quote) throw new Error("Unexpected payment recovery");
    return found;
  }

  useEffect(() => {
    const initialMethods = methodsRevision.current, initialHistory = historyRevision.current;
    const stopMethods = readControlOnce(readCheckoutMethods,
      value => { if (methodsRevision.current === initialMethods) updateMethods(value); },
      error => { if (methodsRevision.current === initialMethods) failMethods(error); });
    const saved = readPending(storage);
    const stopHistory = readControlOnce(signal => Promise.all([readTopUps(undefined, signal),
      saved ? lookup(saved, signal) : null]), ([history, found]) => {
      if (historyRevision.current !== initialHistory) return;
      replaceHistory(history);
      if (found) accepted(found);
      else if (saved) setProblem({ key: "checkout.unconfirmed" });
    }, error => { if (historyRevision.current === initialHistory) fail(error, true); });
    return () => { stopMethods(); stopHistory(); };
  }, [storage]);

  async function act(fn: () => Promise<void>, inHistory = false) {
    if (locked.current) return;
    locked.current = true; setBusy(true); setProblem(undefined);
    try { await fn(); } catch (e) { fail(e, inHistory); }
    finally { locked.current = false; setBusy(false); }
  }

  async function refreshMethods() {
    methodsRevision.current++;
    try { updateMethods(await readCheckoutMethods()); }
    catch (error) { failMethods(error); }
  }

  async function refreshHistory() {
    historyRevision.current++;
    replaceHistory(await readTopUps()); onRefresh();
    if (pending) {
      const found = await lookup(pending);
      if (found) accepted(found);
      else setProblem({ key: "checkout.unconfirmed" });
    }
  }

  async function refresh() {
    await Promise.all([refreshMethods(), refreshHistory().catch(error => fail(error, true))]);
  }

  function accepted(payment: TopUp) {
    historyRevision.current++;
    remember(null); setReview(undefined); setAmount("");
    setHistoryPage(1);
    setPage(prev => {
      if (!prev) return { items: [payment], next: null };
      if (prev.items.some(p => p.id === payment.id))
        return { ...prev, items: prev.items.map(p => p.id === payment.id ? payment : p) };
      return { ...prev, items: [payment, ...prev.items] };
    });
    if (payment.receipt) onRefresh();
    requestAnimationFrame(() => heading.current?.focus());
  }

  async function resume(original: TopUp) {
    setResuming(original.id);
    try {
      const { payment, handoff } = await resumeTopUp(csrf, original);
      if (handoff) { location.assign(handoff); return; }
    updatePayment(payment);
      if (payment.receipt) onRefresh();
      if (payment.state === "awaiting_payment" || payment.state === "processing")
        setProblem({ key: "checkout.resumeUnavailable", inHistory: true });
      if (!payment.canResume) requestAnimationFrame(() => heading.current?.focus());
    } finally { setResuming(undefined); }
  }

  function updatePayment(payment: TopUp) {
    setPage(prev => prev && { ...prev, items: prev.items.map(p => p.id === payment.id ? payment : p) });
  }

  async function rejectedInvoice(problem: Problem) {
    remember(null); setReview(undefined);
    historyRevision.current++;
    setProblem(problem);
    try { replaceHistory(await readTopUps()); }
    catch (error) {
      if (!redirectIfSignedOut(error)) setProblem({ ...problem, stale: true });
    }
  }

  async function confirm(value: Pending) {
    historyRevision.current++;
    remember(value);
    try { accepted(await confirmTopUp(csrf, value.quote, value.operation)); }
    catch (e) {
      if (e instanceof ControlError) {
        if (e.status === 401) throw e;
        if (e.code === "service_paused") {
          remember(null); setReview(undefined); updateMethods([]); onRefresh(); return;
        }
        if ([404, 410].includes(e.status) || e.code === "payment_method_unavailable") {
          remember(null); setReview(undefined);
          if (e.code === "payment_method_unavailable") await refreshMethods();
          setProblem({ key: e.code === "payment_method_unavailable" ? "checkout.methodUnavailable" : "checkout.quoteExpired" });
          focusForm(); return;
        }
        if (e.code === "open_invoice_limit") {
          const { open_count, open_limit } = e.details ?? {};
          return rejectedInvoice(typeof open_count === "number" && Number.isInteger(open_count) &&
            typeof open_limit === "number" && Number.isInteger(open_limit) && open_count >= open_limit && open_limit >= 1 && open_limit <= 10
            ? { key: "checkout.invoiceCount", count: open_count, limit: open_limit } : { key: "checkout.invoiceLimit" });
        }
        if (e.code === "checkout_conflict") {
          return rejectedInvoice({ key: "checkout.conflict" });
        }
      }
      try {
        const found = await lookup(value);
        if (found) accepted(found);
        else setProblem({ key: "checkout.unconfirmed" });
      } catch (lookupError) {
        if (!redirectIfSignedOut(lookupError)) setProblem({ key: "checkout.unconfirmed",
          cause: e instanceof ControlError ? e : undefined });
      }
    }
  }

  const count = page?.items.length ?? 0;
  const pageCount = Math.max(1, Math.ceil(count / paymentsPerPage));
  const currentPage = Math.min(historyPage, pageCount);
  const visiblePayments = page?.items.slice((currentPage - 1) * paymentsPerPage, currentPage * paymentsPerPage);
  function selectPaymentPage(next: number) {
    if (next <= pageCount) { setHistoryPage(next); return; }
    if (!page?.next) return;
    const cursor = page.next;
    void act(async () => {
      const more = await readTopUps({ before: cursor });
      if (more.next === cursor) throw new Error("Invalid payment cursor");
      const known = new Set(page.items.map(item => item.id));
      const added = more.items.filter(item => !known.has(item.id));
      setPage(current => current && { items: [...current.items, ...added], next: more.next });
      if (count + added.length > (next - 1) * paymentsPerPage) setHistoryPage(next);
    }, true);
  }
  const problemNotice = problem && <FailureNotice className="checkout-problem"
    message={<>{t(problem.key, { count: problem.count ?? "", limit: problem.limit ?? "" })}
      {problem.stale && <div>{t("checkout.historyStale")}</div>}</>}
    details={<ControlFailureDetails error={problem.cause} />}>
    {problem.stale && <button type="button" className="button" disabled={busy} onClick={() => void act(refreshHistory, true)}>
      {t("checkout.checkStatus")}</button>}
    {problem.limit !== undefined && <a className="entry-account-link" href="#top-up-history">{t("billing.paymentHistory")}</a>}
    {problem.inHistory && !page && !pending && <button className="button" type="button" disabled={busy}
      onClick={() => void act(refreshHistory, true)}>{t("common.retry")}</button>}
  </FailureNotice>;

  return <section className="own-top-ups billing-layout" aria-label={t("nav.balance")} aria-busy={busy}>
    <BalancePanel balance={balance}>
      {method && methods && !pending && (review ? <div className="checkout-panel">
        <h3 ref={focusReview} tabIndex={-1}>{t("checkout.review")}</h3>
        <dl className="checkout-totals">
          <div><dt>{t("billing.paymentMethod")}</dt><dd>{review.label}</dd></div>
          <div><dt>{t("checkout.walletCredit")}</dt><dd>{money(review.credit + review.bonus)}</dd></div>
          {review.bonus > 0n && <div><dt>{t("referral.welcomeCredit")}</dt><dd>+{money(review.bonus)}</dd></div>}
          {review.fee > 0n && <div><dt>{t("checkout.fee")}</dt><dd>{money(review.fee)}</dd></div>}
          <div className="checkout-payable"><dt>{t("checkout.total")}</dt><dd>{money(review.total)}</dd></div>
        </dl>
        <div className="checkout-actions">
          <button type="button" className="button" disabled={busy} onClick={() => {
            setReview(undefined); setProblem(undefined); focusForm();
          }}>{t("common.cancel")}</button>
          <button type="button" className="button primary-button" disabled={busy}
            onKeyDown={e => { if (e.repeat && ["Enter", " "].includes(e.key)) e.preventDefault(); }}
            onClick={e => { if (e.detail < 2) void act(() => confirm({ quote: review.id, operation: crypto.randomUUID() })); }}>
            {t("checkout.confirm")}</button>
        </div>
      </div> : <form ref={form} tabIndex={-1} className="balance-topup-form" aria-label={t("billing.topUpBalance")} onSubmit={e => {
        e.preventDefault(); if (!valid || credit === null) return;
        void act(async () => {
          try {
            setReview({ ...await quoteTopUp(csrf, method.id, credit), label: method.label });
          } catch (error) {
            if (error instanceof ControlError && error.code === "quote_limit") setProblem({ key: "checkout.quoteLimit" });
            else if (error instanceof ControlError && error.code === "service_paused") {
              updateMethods([]); onRefresh();
            }
            else if (error instanceof ControlError && error.code === "payment_method_unavailable") {
              await refreshMethods(); setProblem({ key: "checkout.methodUnavailable" });
            } else throw error;
          }
        });
      }}>
        <div className="topup-amount-field">
          {method.custom ? <>
            <label htmlFor={id}>{t("billing.amountUsd")}</label>
            <div className="topup-amount-input">
              <span aria-hidden="true">$</span>
              <input id={id} inputMode="decimal" maxLength={8} autoComplete="off" disabled={busy}
                value={amount} placeholder={formatMoney(0n, 2)} aria-invalid={amount !== "" && !valid}
                aria-describedby={amount !== "" && !valid ? `${id}-range` : undefined} onChange={e => setAmount(e.target.value)} />
            </div>
          </> : <span>{t("billing.amountUsd")}</span>}
          {!!method.quick.length && <div className="topup-presets" role="group" aria-label={t("billing.quickAmount")}>
            {method.quick.map(n => <button type="button" key={String(n)} disabled={busy}
              aria-label={formatUsdCode(n, 2)} aria-pressed={credit === n}
              onClick={() => setAmount(formatMicroUsdInput(n, 2))}>
              {money(n)}</button>)}
          </div>}
          {method.custom && amount && !valid && <small className="topup-error" id={`${id}-range`}>
            {t("checkout.amountRange", { min: money(method.min), max: money(method.max) })}
          </small>}
        </div>
        <PaymentMethodField>
          <OptionMenu label={t("billing.paymentMethod")} value={method.id} disabled={busy} listClassName="topup-method-options"
            options={methods.map(m => ({ value: m.id, label: m.label }))} onChange={v => {
              setMethodId(v); setAmount(""); setProblem(undefined);
            }} />
        </PaymentMethodField>
        <button className="button primary-button" type="submit" disabled={busy || !valid}>{t("checkout.reviewAction")}</button>
      </form>)}
      {!pending && !method && (methodsFailed ? <FailureNotice className="checkout-problem" message={t("billing.methodsLoadFailed")}>
        <button type="button" className="button" disabled={busy} onClick={() => void act(refreshMethods)}>{t("common.retry")}</button>
      </FailureNotice> : !methods && <WorkspacePending />)}
      {pending && <div className="checkout-actions">
        <button type="button" className="button" disabled={busy}
          onClick={() => void act(refresh)}>{t("checkout.checkStatus")}</button>
        <button type="button" className="button primary-button" disabled={busy}
          onClick={() => void act(() => confirm(pending))}>{t("checkout.retryConfirmation")}</button>
      </div>}
      {!problem?.inHistory && problemNotice}
    </BalancePanel>
    <PaymentHistoryPanel className="checkout-history" id="top-up-history" headingRef={heading}>
      {problem?.inHistory && problemNotice}
      {!page ? !problem && <WorkspacePending className="checkout-loading" />
        : !count ? <WorkspaceEmpty compact icon={CreditCard} title={t("billing.noPaymentsYet")} />
        : <PaymentHistoryTable>{visiblePayments?.map(p => <Fragment key={p.id}>
          <tr className="checkout-payment-row" data-actions={p.canResume || !!p.receipt || undefined}>
            <td><time dateTime={new Date(p.at * 1000).toISOString()}>{formatUtcMinute(p.at)}</time></td>
            <td>{p.label}</td>
            <td><span className="checkout-state" data-state={p.state}>{t(states[p.state])}</span></td>
            <td className="checkout-payment-amount">{money(p.amount)}
              {p.total !== p.amount && <small>{t(p.state === "paid" ? "checkout.paidTotal" : "checkout.total")}: {money(p.total)}</small>}
            </td>
          </tr>
          {(p.canResume || p.receipt) && <tr className="checkout-payment-actions"><td colSpan={4}>
            <div className="checkout-payment-tools">
              {p.canResume && <button className="button checkout-continue" type="button"
                aria-disabled={busy} onClick={() => void act(() => resume(p), true)}>
                {t(resuming === p.id ? "checkout.checking" : "checkout.resume")}</button>}
              {p.receipt && <a className="entry-account-link checkout-receipt" href={customerWalletEntryPath(p.receipt)}>{t("receipt.walletEntry")}</a>}
              {p.receipt && <OwnRefund payment={p} csrf={csrf} workspace={workspace} disabled={busy} onUpdate={updatePayment} />}
            </div>
          </td></tr>}
        </Fragment>)}</PaymentHistoryTable>}
      {count > 0 && <Pagination label={t("billing.paymentPages")} count={count} page={currentPage} size={paymentsPerPage}
        cursor={{ more: !!page?.next, blocked: busy }} onPage={selectPaymentPage} />}
    </PaymentHistoryPanel>
  </section>;
}
