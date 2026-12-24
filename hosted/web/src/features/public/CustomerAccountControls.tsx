import { useId, useRef, useState, type FormEvent, type ReactNode } from "react";
import { normalizeDisplayName } from "@/api/customer/customer";
import { ControlError } from "@/api/control";
import { Dialog } from "@/components/Dialog";
import { ArrowUpRight, KeyRound, LogOut, UserRound } from "@/components/Icons";
import { SignOutDialog } from "@/components/SignOutDialog";
import { useLocale } from "@/i18n/LocaleProvider";
import { useWorkspaceFeedback } from "../app/WorkspaceFeedback";
import { CustomerLoginMethods, type CustomerLinkOptions } from "./CustomerLoginMethods";
import { ProfileAction, ProfileSetting } from "./CustomerProfile";
import "./customer-account.css";

function CustomerAvatar({ name }: { name: string | null }) {
  const { locale } = useLocale();
  const letters = name?.split(/\p{White_Space}+/u, 2).map(part => part.match(/[\p{L}\p{N}]/u)?.[0] ?? "").join("");
  const initials = letters && [...letters.toLocaleUpperCase(locale)].slice(0, 2).join("");
  return <span className="customer-avatar" aria-hidden="true">{initials || <UserRound />}</span>;
}

type AccountClosure = { url: string; workspace: string };

export function CustomerAccountSettings({ name, fallbackName, saveName, passwordResetUrl, linkOptions, access, twoFactor, signOut,
  area = "customer", closure, setup }: {
  name: string | null;
  fallbackName?: string | null;
  saveName: (name: string | null) => Promise<void>;
  passwordResetUrl?: string | null;
  linkOptions?: CustomerLinkOptions | undefined;
  access?: ReactNode;
  twoFactor: ReactNode;
  setup?: ReactNode;
  area?: "customer" | "owner";
  signOut: () => Promise<void>;
  closure?: AccountClosure | undefined;
}) {
  const { t } = useLocale();
  const [dialog, setDialog] = useState<"name" | "password" | "exit" | "closure">();
  const { success } = useWorkspaceFeedback();
  const close = () => setDialog(undefined);
  const displayed = name ?? fallbackName;
  return <>
    <ProfileSetting identity icon={<CustomerAvatar name={displayed ?? null} />}
      label={<bdi className="profile-account-name">{displayed ?? t("profile.nameUnset")}</bdi>}>
      <ProfileAction aria-label={t("profile.editName")} aria-description={displayed ?? undefined}
        onClick={() => setDialog("name")}>{t("common.edit")}</ProfileAction>
    </ProfileSetting>
    <div className="profile-account-fields">
      {linkOptions && <CustomerLoginMethods {...linkOptions} />}
      {passwordResetUrl && <ProfileSetting icon={<KeyRound />} label={t("profile.password")}>
        <ProfileAction aria-label={t("profile.changePassword")} onClick={() => setDialog("password")}>
          {t("profile.changeAction")}
        </ProfileAction>
      </ProfileSetting>}
      {access}
      {twoFactor}
      {setup}
    </div>
    <div className="profile-account-exit">
      <ProfileAction onClick={() => setDialog("exit")}><LogOut aria-hidden="true" />{t("shell.signOut")}</ProfileAction>
      {closure && <ProfileAction onClick={() => setDialog("closure")}>{t("access.close")}</ProfileAction>}
    </div>
    {dialog === "name" && <NameDialog name={name} placeholder={fallbackName ?? ""} close={close} save={async value => {
      await saveName(value);
      success(t("feedback.saved"));
    }} />}
    {dialog === "password" && passwordResetUrl && <PasswordDialog url={passwordResetUrl} close={close} />}
    {dialog === "exit" && <SignOutDialog area={area} signOut={signOut} close={close} />}
    {dialog === "closure" && closure && <Dialog title={t("access.close")} onClose={close} className="customer-account-dialog">
      <p className="customer-profile-note" tabIndex={-1} data-initial-focus>{t("access.supportHint")}</p>
      <dl className="profile-closure-reference"><dt>{t("ownerUsage.workspaceId")}</dt><dd>{closure.workspace}</dd></dl>
      <div className="profile-account-dialog-actions">
        <button type="button" className="button quiet-button" onClick={close}>{t("common.cancel")}</button>
        <a className="button primary-button" href={closure.url} rel="noreferrer">{t("public.policy.support")}</a>
      </div>
    </Dialog>}
  </>;
}

function NameDialog({ name, placeholder, close, save }: {
  name: string | null; placeholder: string; close: () => void; save: (value: string | null) => Promise<void>;
}) {
  const { t } = useLocale();
  const problemId = useId();
  const input = useRef<HTMLInputElement>(null);
  const running = useRef(false);
  const [draft, setDraft] = useState(name ?? "");
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<"invalid" | "failed">();
  const next = normalizeDisplayName(draft);

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (running.current || next === name) return;
    if (next === undefined) {
      setError("invalid");
      input.current?.focus();
      return;
    }
    running.current = true;
    setPending(true);
    setError(undefined);
    try {
      await save(next);
      close();
    } catch (error) {
      setError(error instanceof ControlError && error.code === "invalid_display_name" ? "invalid" : "failed");
      input.current?.focus({ preventScroll: true });
    } finally {
      running.current = false;
      setPending(false);
    }
  }
  return <Dialog title={t("profile.editName")} onClose={close} dismissible={!pending} className="customer-account-dialog">
    <form className="customer-name-form" onSubmit={event => void submit(event)}>
      <label>
        <span>{t("profile.displayName")}</span>
        <input ref={input} data-initial-focus name="display_name" autoComplete="nickname" dir="auto" value={draft} placeholder={placeholder}
          aria-invalid={error === "invalid" || undefined} aria-describedby={error ? problemId : undefined}
          readOnly={pending} onChange={event => { setDraft(event.target.value); setError(undefined); }} />
      </label>
      {error && <p id={problemId} className="profile-error" role="alert">{t(error === "invalid" ? "profile.nameInvalid" : "profile.nameSaveFailed")}</p>}
      <div className="profile-account-dialog-actions">
        <button type="button" className="button quiet-button" disabled={pending} onClick={close}>{t("common.cancel")}</button>
        <button type="submit" className="button primary-button" disabled={pending || next === name}>{t("common.save")}</button>
      </div>
    </form>
  </Dialog>;
}

function PasswordDialog({ url, close }: { url: string; close: () => void }) {
  const { t } = useLocale();
  return <Dialog title={t("profile.changePassword")} onClose={close} className="customer-account-dialog">
    <p className="customer-profile-note" tabIndex={-1} data-initial-focus>
      {t("profile.passwordRecovery")}
    </p>
    <div className="profile-account-dialog-actions">
      <button type="button" className="button quiet-button" onClick={close}>{t("common.cancel")}</button>
      <a className="button primary-button" href={url} target="_blank" rel="noopener noreferrer">
        {t("profile.openPasswordRecovery")}<ArrowUpRight aria-hidden="true" />
      </a>
    </div>
  </Dialog>;
}
