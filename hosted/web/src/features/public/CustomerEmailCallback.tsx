import { useEffect, useState } from "react";
import { ControlError } from "@/api/control";
import { FailureNotice } from "@shared/ui/FailureNotice";
import { customerEmailCallbackPath, customerTotpEmailPrefix, finishCustomerEmail, isCustomerEmailToken } from "@/api/customer/customer";
import { useLocale } from "@/i18n/LocaleProvider";
import type { MessageKey } from "@/i18n/types";
import { EntryFrame } from "./EntryFrame";
import "./customer-email.css";

export function takeEmailConfirmation() {
  if (location.pathname !== customerEmailCallbackPath) return undefined;
  const token = location.hash.slice(1);
  if (location.hash || location.search) history.replaceState(null, "", customerEmailCallbackPath);
  return isCustomerEmailToken(token) ? token : undefined;
}

export function CustomerEmailCallback({ token }: { token: string | undefined }) {
  const { t } = useLocale();
  const [problem, setProblem] = useState<MessageKey>();
  const [revision, setRevision] = useState(0);

  useEffect(() => {
    if (!token) return;
    const request = new AbortController();
    const exchange = () => {
      // A background or prerendered tab must not use the link before it is shown.
      if (document.hidden) return;
      document.removeEventListener("visibilitychange", exchange);
      queueMicrotask(() => {
        if (request.signal.aborted) return;
        void finishCustomerEmail(token, request.signal).catch(error => {
          if (request.signal.aborted) return;
          setProblem(error instanceof ControlError && error.status === 410 ? "customer.emailExpired"
            : error instanceof ControlError && error.status === 429 ? "customer.rateLimited"
            : token.startsWith(customerTotpEmailPrefix) ? "change.unknown" : "customer.signInUnconfirmed");
        });
      });
    };
    document.addEventListener("visibilitychange", exchange, { signal: request.signal });
    exchange();
    return () => request.abort();
  }, [token, revision]);

  if (token && !problem) return null;

  const title = t("customer.emailLinkUnavailable");
  const totp = token?.startsWith(customerTotpEmailPrefix);
  return <EntryFrame title={title} className="customer-email-callback">
    <h1>{title}</h1>
    <FailureNotice message={t(problem ?? "customer.emailExpired")} />
    {problem === "customer.rateLimited" ? <button type="button" className="key-button key-primary" onClick={() => {
      setProblem(undefined);
      setRevision(value => value + 1);
    }}>{t("common.retry")}</button> : <a className="key-button key-primary" href={totp ? "/app/profile#security" : "/login"}>
      {t(totp ? "security.backToProfile" : "customer.emailNewLink")}
    </a>}
  </EntryFrame>;
}
