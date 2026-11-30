import { useEffect, useRef, useState } from "react";
import { ControlError, uuidText } from "../../api/control";
import { logoutCustomer, readCustomer, type CustomerAccount, type CustomerLoginMethod } from "../../api/customer";
import { finishCustomerTotp, securityError } from "../../api/customerSecurity";
import { useLocale } from "../../i18n/LocaleProvider";
import type { MessageKey } from "../../i18n/types";
import { customerKeysLoginPath, customerKeysPath, customerPages, customerProfileAnchor, type CustomerPage } from "../app/routes";
import { CustomerSignIn } from "./CustomerSignIn";
import { EntryFrame } from "./EntryFrame";
import { CustomerWorkspace } from "./CustomerWorkspace";
import { TotpPrompt } from "./TotpPrompt";

export function CustomerEntry({ methods, login, page, support, initialAccount, referralsEnabled }: {
  methods: readonly CustomerLoginMethod[]; login: boolean; page: CustomerPage; support: string | undefined;
  initialAccount: CustomerAccount | null | undefined; referralsEnabled: boolean;
}) {
  const { t } = useLocale();
  const reviewOnly = login && location.search === "?review=1";
  const query = new URLSearchParams(location.search);
  const openKeys = login ? !reviewOnly && query.get("next") === "keys" : page === "keys";
  const loginPath = openKeys ? customerKeysLoginPath : "/login";
  const [fragment] = useState(() => location.hash.slice(1));
  const totp = login && fragment === "totp";
  const [totpError, setTotpError] = useState<MessageKey>();
  const invite = !reviewOnly ? query.get("ref") ?? undefined : undefined;
  const candidate = login && fragment.startsWith("review=") && uuidText.test(fragment.slice(7)) ? fragment.slice(7) : "";
  const signInProblem = fragment === "denied" || fragment === "unavailable" || fragment === "busy" ? fragment : undefined;
  const [problem, setProblem] = useState(initialAccount === null);
  const [account, setAccount] = useState(initialAccount ?? undefined);
  const [busy, setBusy] = useState(false);
  const [reload, setReload] = useState(0);
  const running = useRef(false);
  useEffect(() => {
    if (location.hash && !totp && (login || page !== "profile" || !customerProfileAnchor(new URL(location.href))))
      history.replaceState(null, "", location.pathname + location.search);
    const restore = (e: PageTransitionEvent) => { if (e.persisted) location.reload(); };
    window.addEventListener("pageshow", restore);
    return () => window.removeEventListener("pageshow", restore);
  }, []);
  useEffect(() => {
    if (login || (initialAccount !== undefined && reload === 0)) return;
    const c = new AbortController();
    void readCustomer(c.signal).then(v => { if (!c.signal.aborted) setAccount(v); }).catch(err => {
      if (c.signal.aborted) return;
      if (err instanceof ControlError && err.status === 401) location.replace(loginPath);
      else setProblem(true);
    });
    return () => c.abort();
  }, [initialAccount, login, loginPath, reload]);
  async function signOut(csrf: string) {
    try { await logoutCustomer(csrf); }
    catch (error) {
      if (!(error instanceof ControlError) || error.status !== 401) throw error;
    }
    setAccount(undefined);
    location.replace("/login");
  }
  async function verify(code: string) {
    if (running.current) return;
    running.current = true; setBusy(true); setTotpError(undefined);
    try {
      await finishCustomerTotp(code);
      location.replace(openKeys ? customerKeysPath : "/app/overview");
    } catch (err) { setTotpError(securityError(err)); }
    finally { running.current = false; setBusy(false); }
  }
  if (!login && account) return <CustomerWorkspace key={account.workspaceId} page={page}
    account={account} methods={methods} support={support} failed={problem} onSignOut={() => signOut(account.csrf)}
    refresh={reload} onRefresh={() => setReload(n => n + 1)} />;

  if (totp) return <EntryFrame title={t("security.title")}>
    <h1>{t("security.title")}</h1>
    <TotpPrompt acceptRecovery submit={code => void verify(code)} submitLabel="security.verify"
      cancel={() => location.replace(loginPath)} busy={busy} error={totpError} />
  </EntryFrame>;

  const title = t(login ? candidate ? "customer.review" : reviewOnly ? "readiness.reviewLink" : "customer.signIn"
    : page === "profile" ? "profile.title" : customerPages.find(p => p.id === page)!.name);
  if (login) return <EntryFrame title={title}>
    <h1>{title}</h1>
    {candidate && <><p>{t("customer.shareReview")}</p><code className="entry-review-id">{candidate}</code></>}
    <CustomerSignIn methods={methods} reviewOnly={reviewOnly} invite={invite} openKeys={openKeys}
      referralsEnabled={referralsEnabled} initialProblem={signInProblem} />
  </EntryFrame>;

  return <EntryFrame title={title}>
    <h1>{title}</h1>
    {problem ? <>
      <p role="alert">{t("unavailable.server")}</p>
      <button type="button" className="key-button key-secondary" onClick={() => {
        setProblem(false); setReload(n => n + 1);
      }}>{t("common.retry")}</button>
    </> : <p role="status">{t("unavailable.connecting")}</p>}
  </EntryFrame>;
}
