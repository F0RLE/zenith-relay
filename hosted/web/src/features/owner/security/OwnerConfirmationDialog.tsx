import { useEffect, useRef, useState } from "react";
import { ControlError } from "@/api/control";
import { bindOwnerConfirmation, OwnerConfirmationCancelled, type OwnerConfirmationPrompt } from "@/api/owner/ownerSession";
import { ownerLoginHref } from "@/api/owner/ownerNavigation";
import { Dialog } from "@/components/Dialog";
import { useLocale } from "@/i18n/LocaleProvider";
import { completeOwnerCode, OwnerCodeField } from "./OwnerCodeField";

type Confirmation = OwnerConfirmationPrompt & {
  resolve: () => void;
  reject: (reason: unknown) => void;
};

export function OwnerConfirmationDialog({ url }: { url: URL }) {
  const { t } = useLocale();
  const active = useRef<Confirmation>(undefined);
  const [pending, setPending] = useState<Confirmation>();
  const [code, setCode] = useState("");
  const [invalid, setInvalid] = useState(false);
  const [busy, setBusy] = useState(false);
  const running = useRef(false);
  const field = useRef<HTMLInputElement>(null);

  useEffect(() => {
    const detach = bindOwnerConfirmation(request => new Promise((resolve, reject) => {
      if (active.current) {
        reject(new OwnerConfirmationCancelled());
        return;
      }
      const confirmation = { ...request, resolve, reject };
      active.current = confirmation;
      setCode("");
      setInvalid(false);
      setBusy(false);
      setPending(confirmation);
    }));
    return () => {
      detach();
      active.current?.reject(new OwnerConfirmationCancelled());
      active.current = undefined;
    };
  }, []);

  function close(confirmation: Confirmation) {
    if (active.current !== confirmation) return;
    active.current = undefined;
    setPending(undefined);
    setCode("");
  }

  function cancel() {
    if (pending && !running.current) {
      close(pending);
      pending.reject(new OwnerConfirmationCancelled());
    }
  }

  async function verify() {
    if (pending?.method !== "totp" || running.current || !completeOwnerCode(code)) return;
    running.current = true;
    setBusy(true);
    setInvalid(false);
    try {
      await pending.verify(code);
      close(pending);
      pending.resolve();
    } catch (error) {
      if (active.current !== pending) return;
      if (error instanceof ControlError && error.code === "owner_totp_invalid") {
        setInvalid(true);
        setCode("");
        field.current?.focus();
      } else {
        close(pending);
        pending.reject(error);
      }
    } finally {
      running.current = false;
      if (active.current === pending) setBusy(false);
    }
  }

  if (!pending) return null;
  if (pending.method === "sign-in") return <Dialog className="owner-confirmation-dialog"
    title={t("ownerConfirmation.signInAgain")} onClose={cancel}>
    <p>{t(pending.different ? "ownerConfirmation.otherPasskey" : "ownerConfirmation.signInRequired")}</p>
    <div className="owner-code-actions">
      <a className="key-button key-primary" data-initial-focus href={ownerLoginHref(url, true)}>{t("ownerConfirmation.signInAgain")}</a>
      <button type="button" className="key-button key-secondary" onClick={cancel}>{t("common.cancel")}</button>
    </div>
  </Dialog>;
  return <Dialog className="owner-confirmation-dialog" title={t("ownerConfirmation.title")}
    onClose={cancel} dismissible={!busy}>
    <form className="owner-code-form" aria-busy={busy} onSubmit={event => { event.preventDefault(); void verify(); }}>
      <OwnerCodeField label={t("ownerTotp.code")} field={field} code={code}
        setCode={value => { setCode(value); setInvalid(false); }} busy={busy} invalid={invalid} complete initialFocus />
      {invalid && <p role="alert">{t("ownerTotp.invalid")}</p>}
      <div className="owner-code-actions">
        <button type="submit" className="key-button key-primary"
          disabled={busy || !completeOwnerCode(code)}>{t("ownerConfirmation.confirm")}</button>
        <button type="button" className="key-button key-secondary" disabled={busy} onClick={cancel}>{t("common.cancel")}</button>
      </div>
    </form>
  </Dialog>;
}
