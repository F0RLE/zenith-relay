import { accountSignInMethods } from "@shared/accounts/sign-in/accountSignInMethods";
import { FailureDetails, FailureNotice } from "@shared/ui/FailureNotice";
import { Dialog } from "@/components/Dialog";
import { Check, Copy } from "@/components/Icons";
import { useClipboardCopy } from "@/components/useClipboardCopy";
import { useLocale } from "@/i18n/LocaleProvider";
import { accountRecovery, type LocalAccountStatusDetail } from "./localAccountStatus";

export function LocalAccountStatusDialog({ name, detail, close, focusFallback }: {
  name: string; detail: LocalAccountStatusDetail; close: () => void; focusFallback: () => void;
}) {
  const { t, locale } = useLocale();
  const { copy, status } = useClipboardCopy();
  const copied = status === "copied";
  const title = t(detail.label);
  const method = accountSignInMethods[detail.method];
  const date = new Intl.DateTimeFormat(locale, { dateStyle: "medium", timeStyle: "short" });
  const timestamp = detail.observedAtMs != null && detail.observedAtMs > 0 && detail.observedAtMs <= 8.64e15
    ? new Date(detail.observedAtMs) : null;
  const report = JSON.stringify({
    code: detail.code, message: title, connection_kind: detail.method,
    observed_at: timestamp?.toISOString() ?? null,
  }, null, 2);
  return <Dialog title={title} subtitle={name} onClose={close} focusFallback={focusFallback} className="local-account-status-dialog"
    footer={<>
      <button className="relay-button" type="button" onClick={() => void copy(report)}>
        {copied ? <Check aria-hidden="true" /> : <Copy aria-hidden="true" />}
        {t(copied ? "common.copied" : "localAccounts.copyDiagnostics")}
      </button>
      <button className="relay-button primary" type="button" data-initial-focus="" onClick={close}>{t("common.close")}</button>
    </>}>
    <FailureNotice message={t(accountRecovery(detail.label))}
      details={<FailureDetails label={t("request.technicalDetails")} fields={[
        [t("request.errorCode"), detail.code],
        [t("localAccounts.diagnosticMethod"), method],
        [t("common.time"), timestamp && <time dateTime={timestamp.toISOString()}>{date.format(timestamp)}</time>],
      ]} />} />
    {status === "failed" && <span role="status">{t("common.copyUnavailable")}</span>}
  </Dialog>;
}
