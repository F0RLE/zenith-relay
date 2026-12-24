import { useEffect, useId, useRef, useState } from "react";
import { CircleCheck, Cloud, KeyRound, Monitor } from "@shared/ui/Icons";
import { useTranslation } from "react-i18next";
import { RelayMark } from "@shared/ui/RelayMark";
import { FailureNotice } from "@shared/ui/FailureNotice";
import type { HostedDeviceReview } from "@/features/relay/api/types/hostedDevice";
import { Button, CopyButton, SettingsGroup } from "@/features/relay/components/Ui";
import { HostedAdminPane } from "@/features/relay/shell/HostedAdminPane";
import type { HostedAdmin } from "@/features/relay/shell/useHostedAdmin";
import { useHostedFormatting } from "./HostedObservations";
import { HostedSourceCopy } from "./HostedSourceCopy";
import { hostedAdminError, hostedErrorKey } from "./hostedErrors";

export type HostedPairingAction = "check" | "forget";

export function HostedConnection({ device, expires, error, action, onAction, onRetry, onDismissError, admin, coverPane }: {
  device: HostedDeviceReview | null | undefined; expires: number | null | undefined; error: unknown;
  action: HostedPairingAction | undefined; onAction: (request: HostedPairingAction) => void;
  onRetry: () => void; onDismissError: () => void;
  admin: HostedAdmin;
  coverPane: boolean;
}) {
  const { t } = useTranslation();
  const { date } = useHostedFormatting();
  const titleId = useId();
  const codeId = useId();
  const errorId = useId();
  const signInForm = useRef<HTMLFormElement>(null);
  const restoreFocus = useRef(false);
  const [draft, setDraft] = useState<string>();
  const address = draft ?? (admin.address || device?.destination.origin || "");
  const [confirm, setConfirm] = useState(false);
  const problem = admin.error ? hostedAdminError(admin.error) : undefined;
  const hint = problem && "hint" in problem ? t(problem.hint) : undefined;
  const showCode = !!device && expires === undefined;

  useEffect(() => {
    if (admin.signingIn || !restoreFocus.current) return;
    restoreFocus.current = false;
    signInForm.current?.querySelector<HTMLButtonElement>('button[type="submit"]')?.focus({ preventScroll: true });
  }, [admin.signingIn]);

  return <section className="relay-page hosted-connect" aria-labelledby={titleId}>
    <div className="hosted-connect-content">
      <div className="hosted-connection-form">
        <RelayMark className="hosted-connection-mark" />
        <h1 id={titleId}>{t("hosted.connection")}</h1>
        <form ref={signInForm} className="hosted-pairing-form" onSubmit={e => {
          e.preventDefault();
          if (admin.signingIn || !address.trim()) return;
          restoreFocus.current = true;
          admin.signIn(address.trim());
        }}>
          <label className="hosted-server-address">
            <Cloud aria-hidden />
            <span className="sr-only">{t("hosted.address")}</span>
            <input dir="ltr" value={address} onChange={e => { setDraft(e.target.value); admin.dismissError(); }}
              placeholder={t("hosted.address")} inputMode="url" autoComplete="off" spellCheck={false} maxLength={512}
              readOnly={admin.signingIn} aria-invalid={admin.error === "invalid_hosted_address" || undefined}
              aria-describedby={problem ? errorId : undefined} />
          </label>
          <Button type="submit" variant="primary" icon={<KeyRound aria-hidden />}
            busy={admin.signingIn && !admin.code} disabled={admin.signingIn || !address.trim()}>{t("hosted.signIn")}</Button>
          <div className="hosted-connection-feedback">
            {problem && <p id={errorId} role="alert" className="error-text" tabIndex={hint ? 0 : undefined}
              data-relay-tooltip={hint}>{t(problem.label)}</p>}
          </div>
        </form>
        {admin.code && <HostedAdminPane id={admin.code} inline hidden={coverPane} onError={admin.failPane} />}
      </div>
      {(device || !!error) && <SettingsGroup icon={<Monitor aria-hidden />} title={t("hosted.deviceAccess")}>
        <div className="hosted-device-pane hosted-paired-access">
          {device && <>
            <div className="hosted-device-target"><strong>{device.destination.origin}</strong>
              <small data-relay-tooltip={t("hosted.installation")}>
                <span className="sr-only">{t("hosted.installation")}: </span><code>{device.destination.installation}</code>
              </small>
              {expires && <small role="status" className="hosted-device-status">
                <CircleCheck />{t("hosted.expires", { date: date(expires) })}
              </small>}
            </div>
            {showCode && <div className="relay-field">
              <label htmlFor={codeId}>{t("hosted.review")}</label>
              <div className="hosted-approval-code">
                <input id={codeId} readOnly value={device.approval_code} onFocus={e => e.currentTarget.select()} />
                <CopyButton value={device.approval_code} label={t("common.copy")} />
              </div>
            </div>}
            <div className="hosted-device-actions">
              <Button variant={showCode ? "primary" : "secondary"} busy={action === "check"} disabled={!!action}
                onClick={() => { setConfirm(false); onAction("check"); }}>{t("hosted.read")}</Button>
              <Button variant={confirm ? "danger" : "ghost"} busy={action === "forget"} disabled={!!action} onClick={() => {
                if (confirm) { setConfirm(false); onAction("forget"); }
                else setConfirm(true);
              }}>{t(confirm ? "hosted.confirmForget" : "hosted.forget")}</Button>
              {confirm && <Button disabled={!!action} onClick={() => setConfirm(false)}>{t("common.cancel")}</Button>}
            </div>
          </>}
          {!!error && <FailureNotice message={t(hostedErrorKey(error))}>
            {device === undefined && <Button onClick={onRetry}>{t("common.retry")}</Button>}
          </FailureNotice>}
          {error === "copy_review_pending" && device?.destination.origin.startsWith("https://") &&
            <HostedSourceCopy invitation={device.invitation} onRecoveryComplete={onDismissError} />}
        </div>
      </SettingsGroup>}
    </div>
  </section>;
}
