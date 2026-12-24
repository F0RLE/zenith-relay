import { useCallback, useRef, useState } from "react";
import { ControlError } from "@/api/control";
import { formatMicroUsdInput } from "@/api/moneyInput";
import { pendingExpense, readOwnerEconomics, recordSubscriptionExpense, rememberExpense } from "@/api/owner/ownerEconomics";
import { redirectOnOwnerUnauthorized } from "@/api/owner/ownerNavigation";
import { Dialog } from "@/components/Dialog";
import { OptionMenu } from "@/components/OptionMenu";
import { WorkspacePending } from "@/components/WorkspacePending";
import { ReportStatus, useReportRead } from "@/features/usage/ReportTools";
import { useLocale } from "@/i18n/LocaleProvider";
import { formatUsd } from "@/i18n/values";
import { parseMemberPurchaseCost } from "../pool/members/poolMemberSettings";
import "./economics-dialog.css";

export function SubscriptionExpenses({ csrf, onClose, onSaved }: {
  csrf: string; onClose: () => void; onSaved: () => void;
}) {
  const { t, locale } = useLocale();
  const [pending, setPending] = useState(pendingExpense);
  const current = new Date().toISOString().slice(0, 7);
  const [month, setMonth] = useState(pending?.month ?? current);
  const [reload, setReload] = useState(0);
  const [account, setAccount] = useState(pending?.account ?? "");
  const [expense, setExpense] = useState(pending ? formatMicroUsdInput(BigInt(pending.amount)) : "");
  const [failed, setFailed] = useState(!!pending);
  const [busy, setBusy] = useState(false);
  const active = useRef(false);
  const read = useCallback((signal: AbortSignal) => {
    void reload;
    return readOwnerEconomics(month, signal);
  }, [month, reload]);
  const { data, error, revalidating } = useReportRead(read, "/admin/login", `owner-economics:${month}`, true);
  const amount = parseMemberPurchaseCost(expense);
  const accounts = data?.accounts ?? [];
  async function submit() {
    if (active.current || !data || revalidating || !amount) return;
    const operation = pending ?? { id: crypto.randomUUID(), month, amount, account: account || null };
    active.current = true;
    rememberExpense(operation, true);
    setPending(operation); setBusy(true); setFailed(false);
    try {
      await recordSubscriptionExpense(csrf, operation.id, operation.month, operation.amount, operation.account);
      rememberExpense(operation, false);
      onSaved();
      onClose();
    } catch (error) {
      if (!redirectOnOwnerUnauthorized(error)) {
        if (error instanceof ControlError && [400, 403, 409].includes(error.status)) {
          rememberExpense(operation, false);
          setPending(undefined);
        }
        setFailed(true);
      }
    } finally { active.current = false; setBusy(false); }
  }
  return <Dialog title={t("economics.addExpense")} className="economics-dialog subscription-expenses" onClose={onClose} dismissible={!busy}>
    <div className="subscription-period">
      <MonthSelection current={current} month={month} disabled={!!pending} onChange={setMonth} />
    </div>
    {!data && !error && <WorkspacePending />}
    {error && <ReportStatus error={error} retry={() => setReload(n => n + 1)} />}
    {data && <>
      <form className="economics-editor" onSubmit={event => { event.preventDefault(); void submit(); }}>
        {(accounts.length > 0 || account) && <OptionMenu label={t("common.account")} value={account} disabled={!!pending}
          options={[{ value: "", label: t("economics.unassigned") },
            ...(account && !accounts.some(a => a.id === account)
              ? [{ value: account, label: t("economics.archived"), detail: account.slice(0, 8), disabled: true }] : []),
            ...accounts.map(a => ({ value: a.id, label: a.label, detail: a.id.slice(0, 8) }))]}
          onChange={id => {
            setAccount(id);
            const cost = accounts.find(a => a.id === id)?.cost;
            setExpense(cost ? formatMicroUsdInput(BigInt(cost)) : "");
          }} />}
        <label>{t("economics.amount")} <input inputMode="decimal" maxLength={16} value={expense} autoComplete="off"
          disabled={!!pending} aria-invalid={expense !== "" && !amount || undefined}
          onChange={event => setExpense(event.currentTarget.value)} /></label>
        {failed && <small role="alert">{t(pending ? "economics.retry" : "economics.rejected")}</small>}
        <button type="submit" className="relay-button primary" disabled={busy || revalidating || !amount}>
          {t(pending && failed ? "common.retry" : "common.save")}
        </button>
      </form>
      {data.expenses.length > 0 && <dl className="economics-expenses">
        <div><dt>{t("economics.subscriptions")}</dt><dd>{formatUsd(data.subscriptions, locale)}</dd></div>
        {data.expenses.map(row => <div key={row.account ?? "manual"}>
          <dt><bdi>{row.account ? accounts.find(a => a.id === row.account)?.label ?? t("economics.archived")
            : t("economics.unassigned")}</bdi>{row.account && ` · ${row.account.slice(0, 8)}`}</dt>
          <dd>{formatUsd(row.amount, locale)}</dd>
        </div>)}
      </dl>}
    </>}
  </Dialog>;
}

function MonthSelection({ current, month, disabled, onChange }: {
  current: string; month: string; disabled: boolean; onChange: (value: string) => void;
}) {
  const { locale, t } = useLocale();
  const year = month.slice(0, 4), lastYear = Number(current.slice(0, 4));
  const format = new Intl.DateTimeFormat(locale, { month: "long", timeZone: "UTC" });
  const months = Array.from({ length: Number(year) === lastYear ? Number(current.slice(5)) : 12 }, (_, i) => {
    const value = `${year}-${String(i + 1).padStart(2, "0")}`;
    return { value, label: format.format(new Date(`${value}-01`)) };
  });
  const years = Array.from({ length: lastYear - 1999 }, (_, i) => ({ value: String(lastYear - i), label: String(lastYear - i) }));
  return <>
    <OptionMenu label={t("economics.month")} value={month} disabled={disabled} options={months} onChange={onChange} />
    <OptionMenu label={t("calendar.chooseYear", { year })} value={year} disabled={disabled} options={years}
      onChange={next => { const value = next + month.slice(4); onChange(value > current ? current : value); }} />
  </>;
}
