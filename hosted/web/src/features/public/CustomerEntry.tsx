import { useEffect, useRef, useState } from "react";
import { ControlError, readControlOnce } from "@/api/control";
import { readFailure } from "@/features/changeFailure";
import { customerReadNeedsSignIn, customerReferral, logoutCustomer, readCustomer, type CustomerAccount, type CustomerLoginMethod } from "@/api/customer/customer";
import { useLocale } from "@/i18n/LocaleProvider";
import { observeLocationTraversal } from "../app/browserNavigation";
import { customerLoginPath, customerPageAt, customerPages, customerProfileAnchor, type CustomerPage } from "../app/routes";
import { useReloadOnPageRestore } from "../app/useReloadOnPageRestore";
import { SessionEntryError } from "./EntryFrame";
import { CustomerWorkspace } from "./CustomerWorkspace";

export function CustomerEntry({ methods, page: initialPage, support, initialAccount }: {
  methods: readonly CustomerLoginMethod[];
  page: CustomerPage; support: string | undefined;
  initialAccount: CustomerAccount | null | undefined;
}) {
  const { t } = useLocale();
  const [url, setUrl] = useState(() => new URL(location.href));
  const initialUrl = useRef(url);
  const page = customerPageAt(url) ?? initialPage;
  function navigate(next: URL) {
    if (next.origin !== location.origin || !customerPageAt(next)) return false;
    if (next.href !== location.href) {
      history.pushState(null, "", next);
      setUrl(next);
    }
    return true;
  }
  useEffect(() => observeLocationTraversal(() => {
    const next = new URL(location.href);
    if (customerPageAt(next)) setUrl(current => current.href === next.href ? current : next);
  }), []);
  const loginPath = customerLoginPath(page === "keys", customerReferral(url.searchParams));
  const [problem, setProblem] = useState<ReturnType<typeof readFailure> | undefined>(
    initialAccount === null ? "unavailable.server" : undefined);
  const [account, setAccount] = useState(initialAccount ?? undefined);
  const [checkedUrl, setCheckedUrl] = useState(initialAccount ? url : undefined);
  const [reload, setReload] = useState(0);
  useEffect(() => {
    if (location.hash && (page !== "profile" || !customerProfileAnchor(new URL(location.href))))
      history.replaceState(null, "", location.pathname + location.search);
  }, []);
  useReloadOnPageRestore();
  useEffect(() => {
    if (initialAccount !== undefined && reload === 0 && url === initialUrl.current) return;
    return readControlOnce(readCustomer, next => {
      setAccount(next); setProblem(undefined); setCheckedUrl(url);
    }, error => {
      if (!customerReadNeedsSignIn(error)) { setProblem(readFailure(error)); setCheckedUrl(url); return; }
      setAccount(undefined);
      location.replace(loginPath);
    });
  }, [initialAccount, loginPath, reload, url]);
  useEffect(() => {
    if (page !== "keys") return;
    const focus = () => setReload(n => n + 1);
    window.addEventListener("focus", focus);
    return () => window.removeEventListener("focus", focus);
  }, [page]);
  async function signOut(csrf: string) {
    try { await logoutCustomer(csrf); }
    catch (error) {
      if (!(error instanceof ControlError) || error.status !== 401) throw error;
    }
    setAccount(undefined);
    location.replace("/login");
  }
  if (account) return <CustomerWorkspace key={account.workspaceId + account.csrf} page={page} url={url} navigate={navigate}
    account={account} methods={methods} support={support} failed={problem} onSignOut={() => signOut(account.csrf)}
    sessionChecked={checkedUrl === url} refresh={reload} onRefresh={() => setReload(n => n + 1)} />;

  return problem ? <SessionEntryError title={t(page === "profile" ? "profile.title" : customerPages.find(p => p.id === page)!.name)}
    problem={problem} retry={() => { setProblem(undefined); setReload(n => n + 1); }} /> : null;
}
