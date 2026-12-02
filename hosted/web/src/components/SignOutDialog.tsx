import { useRef, useState } from "react";
import { useLocale } from "../i18n/LocaleProvider";
import { Dialog } from "./Dialog";

export function SignOutDialog({ area, signOut, close }: {
  area: "owner" | "customer";
  signOut: () => Promise<void>;
  close: () => void;
}) {
  const { t } = useLocale();
  const running = useRef(false);
  const [status, setStatus] = useState<"idle" | "pending" | "failed">("idle");
  const pending = status === "pending";
  const owner = area === "owner";

  async function submit() {
    if (running.current) return;
    running.current = true;
    setStatus("pending");
    // A successful sign-out leaves the workspace; only failures allow retry.
    try { await signOut(); }
    catch {
      running.current = false;
      setStatus("failed");
    }
  }

  return <Dialog title={t("shell.signOutOfYourAccount")} onClose={close} dismissible={!pending}
    className={owner ? "sign-out-dialog" : "customer-account-dialog"}>
    <p className={owner ? undefined : "customer-profile-note"}>{t("profile.signOutHere")}</p>
    {status === "failed" && <p role="alert" className={owner ? "owner-profile-error" : "profile-error"}>
      {t(owner ? "owner.logoutFailed" : "shell.signOutFailed")}
    </p>}
    <div className={owner ? "button-row" : "profile-account-dialog-actions"}>
      <button type="button" className="button quiet-button" data-initial-focus disabled={pending} onClick={close}>{t("common.cancel")}</button>
      <button type="button" className="button danger-button" aria-disabled={pending || undefined}
        onClick={() => void submit()}>{t("shell.signOut")}</button>
    </div>
  </Dialog>;
}
