import { useState } from "react";
import { authorizationHost, desktopAccess, installationKey } from "@/api/desktopAuthorization";
import { confirmDesktopAction, OwnerApiError, OwnerConfirmationCancelled } from "@/api/owner/ownerSession";
import { useLocale } from "@/i18n/LocaleProvider";
import { WorkspaceFailure } from "@/features/app/WorkspaceFeedback";

export function TrustedDesktop({ csrf }: { csrf: string }) {
  const { t } = useLocale();
  const policy = desktopAccess();
  const [busy, setBusy] = useState(false);
  const [failure, setFailure] = useState<"device.retry" | "trust.signInRequired">();
  const [confirm, setConfirm] = useState<string>();
  if (!policy) return null;

  async function change(action: "register" | "enable" | "revoke", grant: string) {
    if (!policy || busy) return;
    if (action !== "register" && confirm !== `${action}:${grant}`) {
      setConfirm(`${action}:${grant}`);
      return;
    }
    setBusy(true);
    setFailure(undefined);
    try {
      const key = action === "register" ? await installationKey(policy.installation, true) : undefined;
      if (action === "register" && !key) throw new Error("Installation unavailable");
      await confirmDesktopAction(action === "enable" ? "admin/desktop-auth/enable" : "admin/desktop-auth", csrf, {
        operation_id: crypto.randomUUID(), action, grant, ...(key && { public_key: key }),
      });
      // Discard all stale capability projections, dialogs and pending uploads.
      location.reload();
    } catch (error) {
      if (!(error instanceof OwnerConfirmationCancelled)) {
        setFailure(error instanceof OwnerApiError && error.code === "desktop_sign_in_required"
          ? "trust.signInRequired" : "device.retry");
      }
      setBusy(false);
      setConfirm(undefined);
    }
  }

  return <details className="device-panel">
    <summary>{t("trust.title")}</summary>
    <div className="device-manager entry-catalog">
      <p>{t(policy.strict ? "trust.strict" : "trust.compatible")}</p>
      {failure && <WorkspaceFailure message={t(failure)} />}
      {authorizationHost() && !policy.current && <button className="key-button key-secondary" type="button"
        disabled={busy} onClick={() => void change("register", crypto.randomUUID())}>{t("trust.register")}</button>}
      {policy.grants.map(grant => <div key={grant.id} className="resource-actions">
        <code>{grant.public_key.slice(0, 16)}</code>
        {grant.id === policy.current?.id && <span>{t("trust.current")}</span>}
        <button className="key-button key-secondary" disabled={busy} type="button"
          onClick={() => void change("revoke", grant.id)}>
          {t(confirm === `revoke:${grant.id}` ? "device.confirmRevoke" : "device.revoke")}</button>
      </div>)}
      {!policy.strict && policy.current && <button className="key-button key-secondary" type="button"
        disabled={busy} onClick={() => void change("enable", policy.current!.id)}>
        {t(confirm === `enable:${policy.current.id}` ? "trust.confirm" : "trust.enable")}</button>}
      {confirm && <button className="key-button key-secondary" type="button" disabled={busy}
        onClick={() => setConfirm(undefined)}>{t("common.cancel")}</button>}
    </div>
  </details>;
}
