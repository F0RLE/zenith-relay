import { useEffect, useRef, useState } from "react";
import { ControlError } from "../../api/control";
import { OwnerConfirmationCancelled, ownerConfirmationMessage } from "../../api/ownerSession";
import { applyOwnerTotp, cancelOwnerTotp, prepareOwnerTotp, readOwnerTotp, type OwnerTotpAction, type OwnerTotpEnrollment } from "../../api/ownerTotp";
import { useLocale } from "../../i18n/LocaleProvider";
import type { MessageKey } from "../../i18n/types";
import { completeOwnerCode, OwnerCodeField } from "./OwnerCodeField";

type Flow = OwnerTotpEnrollment & { action: OwnerTotpAction };
const errors: Record<string, MessageKey> = {
  owner_totp_invalid: "ownerTotp.invalid",
  owner_totp_expired: "ownerTotp.settingsExpired",
  owner_totp_changed: "ownerTotp.settingsExpired",
  owner_totp_rate_limited: "ownerTotp.limited",
};

function SetupQr({ size, modules, label }: { size: number; modules: string; label: string }) {
  const cells = Array.from(modules, (value, i) => value === "1" ? `M${i % size} ${Math.floor(i / size)}h1v1h-1z` : "").join("");
  return <svg viewBox={`-4 -4 ${size + 8} ${size + 8}`} role="img" aria-label={label} shapeRendering="crispEdges">
    <rect x="-4" y="-4" width={size + 8} height={size + 8} fill="white" /><path d={cells} fill="black" />
  </svg>;
}

export function OwnerTotpSettings({ csrf }: { csrf: string }) {
  const { t } = useLocale();
  const [settings, setSettings] = useState<Awaited<ReturnType<typeof readOwnerTotp>>>();
  const [retry, setRetry] = useState(0);
  const [flow, setFlow] = useState<Flow>();
  const [current, setCurrent] = useState("");
  const [next, setNext] = useState("");
  const [error, setError] = useState<MessageKey>();
  const [busy, setBusy] = useState(false);
  const running = useRef(false);
  const primary = useRef<HTMLButtonElement>(null);
  const turnOff = useRef<HTMLButtonElement>(null);
  const restoreFocus = useRef<OwnerTotpAction | undefined>(undefined);
  const field = useRef<HTMLInputElement>(null);

  useEffect(() => {
    const controller = new AbortController();
    void readOwnerTotp(controller.signal).then(setSettings).catch(err => {
      if (controller.signal.aborted) return;
      if (err instanceof ControlError && err.status === 401) location.replace("/admin/login");
      else setError("unavailable.server");
    });
    return () => controller.abort();
  }, [retry]);
  useEffect(() => { if (flow) field.current?.focus(); }, [flow]);
  useEffect(() => {
    if (busy || flow || !restoreFocus.current) return;
    (restoreFocus.current === "disable" ? turnOff : primary).current?.focus();
    restoreFocus.current = undefined;
  }, [busy, flow]);

  function close() {
    restoreFocus.current = flow?.action;
    setFlow(undefined);
    setCurrent("");
    setNext("");
  }

  async function work(run: () => Promise<void>, submitted = false) {
    if (running.current) return;
    running.current = true;
    setBusy(true);
    setError(undefined);
    try { await run(); }
    catch (err) {
      if (err instanceof OwnerConfirmationCancelled) {
        if (submitted) close();
        return;
      }
      if (err instanceof ControlError && err.status === 401) location.replace("/admin/login");
      else if (err instanceof ControlError && err.code === "owner_totp_invalid") {
        setError("ownerTotp.invalid");
        setCurrent("");
        setNext("");
        field.current?.focus();
      } else {
        if (submitted) close();
        setError(ownerConfirmationMessage(err) ??
          (err instanceof ControlError ? errors[err.code ?? ""] : undefined) ?? "unavailable.server");
      }
    } finally { running.current = false; setBusy(false); }
  }

  function begin(action: OwnerTotpAction) {
    void work(async () => setFlow({ ...await prepareOwnerTotp(csrf, action), action }));
  }
  function cancel() {
    if (flow) void work(async () => {
      try { await cancelOwnerTotp(csrf, flow.id); }
      finally { close(); }
    });
  }
  function apply() {
    if (flow) void work(async () => {
      await applyOwnerTotp(csrf, flow.id, flow.action, current, next);
      location.replace("/admin/login?security=changed");
    }, true);
  }

  if ((!settings && !error) || (settings && !settings.available && !settings.enabled)) return null;
  const canManage = settings?.available;
  return <section className="owner-totp-settings" aria-labelledby="owner-totp-title" aria-busy={busy}
    onKeyDown={event => {
      if (event.key === "Escape" && flow && !busy) { event.preventDefault(); event.stopPropagation(); cancel(); }
    }}>
    <div className="owner-totp-heading">
      <h3 id="owner-totp-title">{t("ownerTotp.title")}</h3>
      {settings && <span data-enabled={settings.enabled}>{t(settings.enabled ? "ownerTotp.enabled" : "ownerTotp.disabled")}</span>}
    </div>
    {settings && !canManage && <p>{t("unavailable.server")}</p>}
    {canManage && !flow && <div className="owner-code-actions">
      <button ref={primary} type="button" className="key-button key-secondary" disabled={busy}
        onClick={() => begin(settings.enabled ? "replace" : "enable")}>
        {t(settings.enabled ? "ownerTotp.replace" : "ownerTotp.enable")}
      </button>
      {settings.enabled && <button ref={turnOff} type="button" className="key-button key-secondary" disabled={busy}
        onClick={() => begin("disable")}>{t("ownerTotp.disable")}</button>}
    </div>}
    {flow && <form className="owner-code-form" onSubmit={event => { event.preventDefault(); apply(); }}>
      {flow.setup && <div className="owner-totp-setup">
        <p>{t("ownerTotp.scan")}</p>
        <SetupQr size={flow.setup.size} modules={flow.setup.modules} label={t("ownerTotp.qr")} />
        <p>{t("ownerTotp.setupKey")}</p><code>{flow.setup.secret}</code>
      </div>}
      {flow.action !== "enable" && <OwnerCodeField label={t("ownerTotp.currentCode")} field={field} code={current}
        setCode={setCurrent} busy={busy} invalid={error === "ownerTotp.invalid"} />}
      {flow.action !== "disable" && <OwnerCodeField label={t(flow.action === "replace" ? "ownerTotp.newCode" : "ownerTotp.code")}
        field={flow.action === "enable" ? field : undefined} code={next} setCode={setNext} busy={busy} invalid={error === "ownerTotp.invalid"} />}
      <div className="owner-code-actions">
        <button type="submit" className={flow.action === "disable" ? "key-button key-secondary owner-passkey-revoke" : "key-button key-primary"}
          disabled={busy || (flow.action !== "enable" && !completeOwnerCode(current)) || (flow.action !== "disable" && !completeOwnerCode(next))}>
          {t(flow.action === "disable" ? "ownerTotp.disable" : flow.action === "replace" ? "ownerTotp.replace" : "ownerTotp.activate")}
        </button>
        <button type="button" className="key-button key-secondary" disabled={busy} onClick={cancel}>{t("common.cancel")}</button>
      </div>
    </form>}
    {error && <p className="owner-passkey-error" role="alert">{t(error)}</p>}
    {error && !settings && <button type="button" className="key-button key-secondary" onClick={() => {
      setError(undefined);
      setRetry(count => count + 1);
    }}>{t("common.retry")}</button>}
  </section>;
}
