import { useEffect, useRef, useState } from "react";
import { ControlError, readControlOnce } from "@/api/control";
import { readFailure } from "@/features/changeFailure";
import { authorizePasskeyChange, continuePasskeyChange, ownerPasskeyLimit, readOwnerPasskeys, type OwnerPasskey, type PasskeyContinuation } from "@/api/owner/ownerPasskeys";
import { OwnerConfirmationCancelled, supportsOwnerPasskey } from "@/api/owner/ownerSession";
import { Dialog } from "@/components/Dialog";
import { useLocale } from "@/i18n/LocaleProvider";
import { FailureNotice } from "@shared/ui/FailureNotice";
import type { MessageKey } from "@/i18n/types";
import { OwnerIdentityLinks } from "../profile/OwnerIdentityLinks";
import "./owner-passkeys.css";
import { WorkspacePending } from "@/components/WorkspacePending";

type Flow = { step: "add" } | { step: "revoke"; id: string } | PasskeyContinuation;
const errors: Partial<Record<string, MessageKey>> = {
  invalid_credential: "ownerPasskeys.verifyFailed",
  passkey_ceremony_expired: "ownerPasskeys.expired",
  passkey_changed: "ownerPasskeys.changed",
  last_passkey: "ownerPasskeys.last",
  passkey_limit: "ownerPasskeys.limit",
  passkey_rate_limited: "ownerPasskeys.rate",
};

export function OwnerPasskeys({ csrf, onClose }: { csrf: string; onClose: () => void }) {
  const { t, locale } = useLocale();
  const content = useRef<HTMLDivElement>(null);
  const addButton = useRef<HTMLButtonElement>(null);
  const running = useRef(false);
  const field = useRef<HTMLInputElement>(null);
  const commit = useRef<HTMLButtonElement>(null);
  const initiator = useRef<HTMLButtonElement>(null);
  const [keys, setKeys] = useState<OwnerPasskey[]>();
  const [version, setVersion] = useState(0);
  const [readProblem, setReadProblem] = useState<MessageKey>();
  const readFailed = !!readProblem;
  const [flow, setFlow] = useState<Flow>();
  const [name, setName] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<MessageKey>();
  const [ack, setAck] = useState<MessageKey>();
  const supported = supportsOwnerPasskey();
  const canCreate = supported && typeof PublicKeyCredential.parseCreationOptionsFromJSON === "function";

  useEffect(() => readControlOnce(readOwnerPasskeys, keys => {
    setKeys(keys);
    setReadProblem(undefined);
  }, err => {
    if (err instanceof ControlError && err.status === 401) location.replace("/admin/login");
    else setReadProblem(readFailure(err));
  }), [version]);

  useEffect(() => {
    if (flow) (flow.step === "add" ? field.current : commit.current)?.focus();
  }, [flow]);

  function begin(button: HTMLButtonElement, next: Flow) {
    initiator.current = button;
    setError(undefined);
    setAck(undefined);
    setFlow(next);
  }

  function cancel() {
    setFlow(undefined);
    setName("");
    setError(undefined);
    requestAnimationFrame(() => (initiator.current?.isConnected ? initiator.current : addButton.current ?? content.current)?.focus());
  }

  async function apply() {
    if (!flow || running.current) return;
    running.current = true;
    setBusy(true);
    setError(undefined);
    try {
      const result = flow.step === "add"
        ? await authorizePasskeyChange(csrf, { action: "add", label: name.trim() || null })
        : flow.step === "revoke"
          ? await authorizePasskeyChange(csrf, { action: "revoke", passkey_id: flow.id })
          : await continuePasskeyChange(csrf, flow);
      if (result.step === "create" || result.step === "confirm") setFlow(result);
      else if ("sessionEnded" in result && result.sessionEnded) location.replace("/admin/login");
      else {
        setFlow(undefined);
        setName("");
        setAck(result.step === "added" ? "ownerPasskeys.added" : "ownerPasskeys.revoked");
        setKeys(undefined);
        setVersion(n => n + 1);
        content.current?.focus();
      }
    } catch (err) {
      if (err instanceof OwnerConfirmationCancelled) {
        if (flow.step === "confirm") setFlow({ step: "add" });
        return;
      }
      if (err instanceof ControlError && err.status === 401) location.replace("/admin/login");
      else {
        const cancelled = err instanceof DOMException && err.name === "NotAllowedError";
        const problem = err instanceof ControlError && err.code && Object.hasOwn(errors, err.code) ? errors[err.code] : undefined;
        setError(cancelled ? "ownerPasskeys.verifyFailed" : problem ?? "ownerPasskeys.unconfirmed");
        if (!cancelled) {
          if (!problem) setKeys(undefined);
          setFlow(problem && flow.step !== "revoke" ? { step: "add" } : undefined);
          setVersion(n => n + 1);
        }
      }
    } finally { running.current = false; setBusy(false); }
  }

  const revoke = flow?.step === "revoke" ? keys?.find(key => key.id === flow.id) : undefined;
  const title = t("ownerPasskeys.title");
  const date = new Intl.DateTimeFormat(locale, { dateStyle: "medium", timeStyle: "short" });
  const add = keys && !flow && canCreate && keys.length < ownerPasskeyLimit && !readFailed && <button type="button"
    ref={addButton} className="button quiet-button profile-setting-action" onClick={event => begin(event.currentTarget, { step: "add" })}>
    {t("ownerPasskeys.add")}
  </button>;
  return <Dialog title={title} onClose={onClose} dismissible={!busy} className="customer-account-dialog" headerActions={add}>
    <div className="owner-passkeys">
    <div className="owner-passkey-body" ref={content} tabIndex={-1} aria-busy={busy} onKeyDown={event => {
      if (event.key === "Escape" && flow && !running.current) { event.preventDefault(); cancel(); }
      if (event.repeat && (event.key === "Enter" || event.key === " ")) event.preventDefault();
    }}>
      {!keys && !readFailed && <WorkspacePending />}
      {readProblem && <FailureNotice message={t(ack ? "change.stale" : readProblem)}>
        <button type="button" className="key-button key-secondary" onClick={() => setVersion(n => n + 1)}>{t("common.retry")}</button>
      </FailureNotice>}
      {keys && <ul aria-label={t("ownerPasskeys.title")}>{keys.map(key => {
        const label = key.label ?? t("ownerPasskeys.unnamed");
        return <li key={key.id}>
          <div><strong>{label}</strong>
            <span><time dateTime={new Date(key.createdMs).toISOString()}>{date.format(key.createdMs)}</time>
              {key.current && <small>{t("ownerPasskeys.current")}</small>}</span></div>
          {keys.length > 1 && supported && <button type="button" className="button quiet-button profile-setting-action"
            aria-label={t("ownerPasskeys.revokeLabel", { name: label })} disabled={!!flow || readFailed}
            onClick={event => begin(event.currentTarget, { step: "revoke", id: key.id })}>{t("ownerPasskeys.revoke")}</button>}
        </li>;
      })}</ul>}
      {!canCreate && !!keys && <p>{t("owner.passkeyUnsupported")}</p>}
      {flow && (flow.step !== "revoke" || revoke) && <form className="owner-passkey-form"
        onSubmit={event => { event.preventDefault(); void apply(); }}>
        {flow.step === "add" && <label>{t("ownerPasskeys.name")}<input ref={field} value={name} maxLength={48} type="text"
          disabled={busy} onChange={event => setName(event.target.value)} autoComplete="off" /></label>}
        {flow.step === "revoke" && <p>{t("ownerPasskeys.revokeHint", { name: revoke?.label ?? t("ownerPasskeys.unnamed") })}</p>}
        {flow.step === "create" && <p>{t("ownerPasskeys.otherDevice")}</p>}
        <div className="owner-passkey-actions">
          <button ref={commit} type="submit" className={`key-button ${flow.step === "revoke" ? "key-secondary owner-passkey-revoke" : "key-primary"}`}
            disabled={busy || readFailed}>{t(flow.step === "add" ? "ownerPasskeys.next" : flow.step === "revoke"
              ? "ownerPasskeys.confirmRevoke" : flow.step === "create" ? "ownerPasskeys.create" : "ownerPasskeys.confirmNew")}</button>
          <button type="button" className="key-button key-secondary" disabled={busy} onClick={cancel}>{t("common.cancel")}</button>
        </div>
      </form>}
      {ack && <p role="status">{t(ack)}</p>}
      {error && <FailureNotice message={t(error)} />}
    </div>
    {!flow && <OwnerIdentityLinks csrf={csrf} />}
    </div>
  </Dialog>;
}
