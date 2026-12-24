import { useEffect, useRef, useState, type MouseEvent } from "react";
import { isUuid } from "@/api/control";
import { customerReferral } from "@/api/customer/customer";
import { finishCustomerTotp, securityError } from "@/api/customer/customerSecurity";
import type { ClosedSite } from "@/api/public/publicConfig";
import { useLocale } from "@/i18n/LocaleProvider";
import type { MessageKey } from "@/i18n/types";
import { customerKeysPath, customerLoginPath } from "../app/routes";
import type { LandingPosition } from "../app/useCabinetNavigation";
import { useReloadOnPageRestore } from "../app/useReloadOnPageRestore";
import { LandingPage } from "../landing/LandingPage";
import { CustomerSignIn, signInProblemAt } from "./CustomerSignIn";
import { EntryFrame } from "./EntryFrame";
import { PublicCustomerAccess } from "./PublicCustomerAccess";
import { TotpPrompt } from "./TotpPrompt";

export function CustomerLanding({ site, loginUrl, restorePosition, onCabinetClick, returnFromLogin }: {
  site: ClosedSite; loginUrl?: URL | undefined; restorePosition?: LandingPosition | undefined;
  onCabinetClick: (event: MouseEvent<HTMLDivElement>, requireSignIn: () => void) => void;
  returnFromLogin: (href: string) => void;
}) {
  const fragment = loginUrl?.hash.slice(1) ?? "";
  const reviewOnly = loginUrl?.search === "?review=1";
  const openKeys = !reviewOnly && loginUrl?.searchParams.get("next") === "keys";
  const invite = loginUrl && !reviewOnly ? customerReferral(loginUrl.searchParams) : undefined;
  const totp = fragment === "totp";
  const reviewId = fragment.startsWith("review=") ? fragment.slice(7) : "";
  const candidate = isUuid(reviewId) ? reviewId : "";
  const initialProblem = signInProblemAt(fragment);
  const methods = site.loginMethods ?? [];
  const backHref = invite ? `/?ref=${invite}` : "/";

  return <>
    {loginUrl && <CustomerLoginHistory url={loginUrl} />}
    {totp ? <CustomerSecondFactor destination={openKeys ? customerKeysPath : "/app/overview"}
      loginPath={customerLoginPath(openKeys, invite)} />
      : reviewOnly || candidate ? <CustomerSignIn methods={methods} candidate={candidate}
        reviewOnly={reviewOnly} invite={invite} openKeys={openKeys} initialProblem={initialProblem} />
      : <PublicCustomerAccess methods={methods} localCabinet={site.localCabinet === true}
        enabled={!loginUrl}>{(action, signIn, requireSignIn) =>
        <LandingPage site={site} action={loginUrl ? undefined : action} signIn={loginUrl ? {
          methods, invite, openKeys, initialProblem, backHref,
          onClose: () => returnFromLogin(backHref),
        } : signIn} restorePosition={restorePosition} onCabinetClick={event => onCabinetClick(event, requireSignIn)} />
      }</PublicCustomerAccess>}
  </>;
}

function CustomerLoginHistory({ url }: { url: URL }) {
  useEffect(() => {
    if (url.hash && url.hash !== "#totp" && location.href === url.href)
      history.replaceState(null, "", url.pathname + url.search);
  }, [url]);
  useReloadOnPageRestore();
  return null;
}

function CustomerSecondFactor({ destination, loginPath }: { destination: string; loginPath: string }) {
  const { t } = useLocale();
  const running = useRef(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<MessageKey>();
  async function verify(code: string) {
    if (running.current) return;
    running.current = true; setBusy(true); setError(undefined);
    try {
      await finishCustomerTotp(code);
      location.replace(destination);
    } catch (err) { setError(securityError(err, "customer.signInUnconfirmed")); }
    finally { running.current = false; setBusy(false); }
  }
  return <EntryFrame title={t("security.title")}>
    <h1>{t("security.title")}</h1>
    <TotpPrompt acceptRecovery submit={code => void verify(code)} submitLabel="security.verify"
      cancel={() => location.replace(loginPath)} busy={busy} error={error} />
  </EntryFrame>;
}
