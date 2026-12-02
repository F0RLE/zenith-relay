import { useEffect, useRef, useState } from "react";
import { ControlError, uuidText } from "../../api/control";
import {
  beginCustomerLink, customerMethodName, finishCustomerLink, namedCustomerMethod, readCustomerLoginMethods,
  type CustomerLoginMethod, type CustomerProofMethod,
} from "../../api/customer";
import { Dialog } from "../../components/Dialog";
import { KeyRound, Mail } from "../../components/Icons";
import { useLocale } from "../../i18n/LocaleProvider";
import type { MessageKey } from "../../i18n/types";
import { ProfileAction, ProfileSetting } from "./CustomerProfile";

type LinkStatus = Awaited<ReturnType<typeof readCustomerLoginMethods>>;
type Panel = "email" | "social" | "confirm";

export type CustomerLinkOptions = {
  csrf: string; methods: readonly CustomerLoginMethod[]; paused: boolean; result: string | null; confirmation: string | null;
};

function linkError(error: unknown): MessageKey {
  if (error instanceof ControlError) {
    if (error.status === 429) return "customer.rateLimited";
    if (error.status === 503) return "unavailable.server";
    if (error.code === "service_paused") return "customer.maintenance";
    if (error.code === "customer_recent_login_required") return "customer.linkReauthenticate";
    if (error.code === "customer_login_method_conflict") return "customer.linkConflict";
    if (error.code === "customer_login_link_expired") return "customer.linkExpired";
  }
  return "customer.linkFailed";
}

function resultProblem(result: string | null | undefined): MessageKey | undefined {
  if (result === "denied") return "customer.linkFailed";
  if (result === "unavailable") return "unavailable.server";
  if (result === "busy") return "customer.rateLimited";
}

export function CustomerLoginMethods({ options }: { options: CustomerLinkOptions | undefined }) {
  const { t } = useLocale();
  const { csrf, methods, paused, result, confirmation } = options ?? {};
  const proofId = result === "finish" && confirmation && uuidText.test(confirmation) ? confirmation : undefined;
  const email = methods?.find(method => method.kind === "email");
  const social = methods?.flatMap(({ id, kind }) => namedCustomerMethod(kind) ? [{ id, kind }] : []) ?? [];
  const [panel, setPanel] = useState<Panel | undefined>(() => result === "finish" || resultProblem(result) ? "confirm" : undefined);
  const [status, setStatus] = useState<LinkStatus>();
  const [completed, setCompleted] = useState<CustomerProofMethod>();
  const [problem, setProblem] = useState<MessageKey | undefined>(() => resultProblem(result));
  const [finishFailed, setFinishFailed] = useState(false);
  const [busy, setBusy] = useState(false);
  const [revision, setRevision] = useState(0);
  const running = useRef(false);
  const content = useRef<HTMLDivElement>(null);
  const readStatus = panel === "social" || (panel === "email" && !!email) || (panel === "confirm" && !!proofId);

  useEffect(() => {
    if (!result) return;
    const url = new URL(location.href);
    url.searchParams.delete("login_link");
    url.searchParams.delete("link_confirmation");
    history.replaceState(history.state, "", url);
  }, [result]);

  useEffect(() => {
    if (!readStatus || !csrf) return;
    const request = new AbortController();
    void readCustomerLoginMethods(request.signal, panel === "confirm" ? proofId : undefined).then(value => {
      if (!request.signal.aborted) setStatus(value);
    }).catch(error => {
      if (request.signal.aborted) return;
      if (error instanceof ControlError && error.status === 401) location.replace("/login");
      else setProblem(linkError(error));
    });
    return () => request.abort();
  }, [panel, readStatus, csrf, revision, proofId]);

  useEffect(() => {
    if (completed || finishFailed) content.current?.focus({ preventScroll: true });
  }, [completed, finishFailed]);

  function open(next?: Panel) {
    if (running.current) return;
    setPanel(next);
    setProblem(undefined);
    setCompleted(undefined);
    setFinishFailed(false);
    if (next) setStatus(undefined);
  }

  async function run(action: { id: string } | { proof: CustomerProofMethod; confirmation: string }) {
    if (!csrf || paused || !status?.recentLogin || running.current) return;
    running.current = true;
    setBusy(true);
    setProblem(undefined);
    try {
      if ("id" in action) {
        await beginCustomerLink(action.id, csrf);
      } else {
        await finishCustomerLink(csrf, action.confirmation, action.proof);
        setStatus({ ...status, pending: null, linked: [...status.linked, action.proof] });
        setCompleted(action.proof);
      }
    } catch (error) {
      if (error instanceof ControlError && error.status === 401) location.replace("/login");
      else {
        setProblem(linkError(error));
        if ("proof" in action) setFinishFailed(true);
      }
    } finally {
      running.current = false;
      setBusy(false);
    }
  }

  const title = panel === "email" ? "profile.linkEmail" : panel === "confirm" ? "customer.linkConfirm" : "customer.loginMethods";
  const emailLinked = status?.linked.includes("oidc");
  const candidate = panel === "confirm" ? status?.pending : null;
  const provider = (method: CustomerProofMethod) => method === "oidc" ? t("customer.email") : customerMethodName(method);
  const recentNeeded = !paused && !!status && !completed && (!status.recentLogin || problem === "customer.linkReauthenticate")
    && (panel === "email" ? !emailLinked : panel === "confirm" ? !!candidate : social.some(item => !status.linked.includes(item.kind)));
  const ready = !!status && !paused && !recentNeeded && !completed;
  const issue = problem ?? (panel === "confirm" && (!proofId || (status && !candidate)) && !completed ? "customer.linkExpired" : undefined);
  const close = () => open();

  return <>
    <ProfileSetting icon={<Mail />} label={t("customer.email")}>
      <ProfileAction aria-label={t("profile.linkEmail")} onClick={() => open("email")}>{t("customer.linkAction")}</ProfileAction>
    </ProfileSetting>
    {social.length > 0 && <ProfileSetting icon={<KeyRound />} label={t("customer.loginMethods")}>
      <ProfileAction aria-label={t("customer.manageMethods")} onClick={() => open("social")}>{t("common.manage")}</ProfileAction>
    </ProfileSetting>}
    {panel && <Dialog key={panel} title={t(title)} onClose={close} dismissible={!busy} className="customer-account-dialog">
      <div className="customer-link-dialog-content" tabIndex={-1} data-initial-focus ref={content}>
        {completed && <p className="customer-profile-note" role="status">
          {completed === "oidc" ? t("profile.emailLinked") : t("customer.linkSuccess", { provider: provider(completed) })}
        </p>}
        {!completed && panel === "email" && (!email || emailLinked) && <p className="customer-profile-note">
          {t(emailLinked ? "profile.emailLinked" : "profile.emailUnavailable")}
        </p>}
        {readStatus && !status && !issue && !paused && <p className="customer-profile-note" role="status">{t("unavailable.connecting")}</p>}
        {readStatus && paused && !completed && (panel !== "email" || !emailLinked)
          && <p className="customer-profile-note">{t("customer.maintenance")}</p>}
        {recentNeeded && <p className="customer-profile-note">{t("customer.linkReauthenticate")}</p>}
        {ready && panel === "email" && !emailLinked && <p className="customer-profile-note">{t("profile.emailLinkHint")}</p>}
        {ready && candidate && !finishFailed && <p className="customer-profile-note">
          {t("customer.linkToAccount", { provider: provider(candidate) })}
        </p>}
        {panel === "social" && status && <ul className="customer-login-methods">
          {social.map(({ id, kind }) => <li key={id}>
            <span>{customerMethodName(kind)}</span>
            {status.linked.includes(kind) ? <span className="customer-profile-note">{t("customer.methodLinked")}</span>
              : <button type="button" className="button" aria-label={t("customer.linkMethod", { provider: customerMethodName(kind) })}
                disabled={!ready || busy} onClick={() => void run({ id })}>{t("customer.linkAction")}</button>}
          </li>)}
        </ul>}
        {issue && issue !== "customer.linkReauthenticate" && !(paused && issue === "customer.maintenance")
          && <p className="profile-error" role="alert">{t(issue)}</p>}
      </div>
      <div className="profile-account-dialog-actions">
        <button type="button" className="button quiet-button" disabled={busy} onClick={close}>
          {t(completed || (panel === "email" && (!!emailLinked || !email)) ? "common.done" : "common.cancel")}
        </button>
        {recentNeeded && <a className="button primary-button" href="/login">{t("security.signInAgain")}</a>}
        {readStatus && !status && issue && !paused && <button type="button" className="button" onClick={() => {
          setProblem(undefined); setRevision(value => value + 1);
        }}>{t("common.retry")}</button>}
        {ready && panel === "email" && email && !emailLinked && <button type="button" className="button primary-button"
          disabled={busy} onClick={() => void run({ id: email.id })}>{t("customer.continue")}</button>}
        {ready && candidate && proofId && (finishFailed
          ? <button type="button" className="button" onClick={() => open(candidate === "oidc" ? "email" : "social")}>{t("customer.linkRestart")}</button>
          : <button type="button" className="button primary-button" disabled={busy}
            onClick={() => void run({ proof: candidate, confirmation: proofId })}>{t("customer.linkConfirm")}</button>)}
      </div>
    </Dialog>}
  </>;
}
