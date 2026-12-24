import { useEffect, useRef, useState } from "react";
import { readControlOnce } from "@/api/control";
import { changeFailure, readFailure } from "@/features/changeFailure";
import { changeOwnerLink, ownerMethodLabel, readOwnerLinks, type OwnerMethod } from "@/api/owner/ownerIdentity";
import { OwnerApiError, OwnerConfirmationCancelled, ownerConfirmationMessage } from "@/api/owner/ownerSession";
import { useLocale } from "@/i18n/LocaleProvider";
import { FailureNotice } from "@shared/ui/FailureNotice";
import type { MessageKey } from "@/i18n/types";

const statuses = {
  linked: "ownerIdentity.linked", unlinked: "ownerIdentity.unlinked",
  unavailable: "ownerIdentity.unavailable", totp_required: "ownerIdentity.totpRequired",
} as const;

export function OwnerIdentityLinks({ csrf }: { csrf: string }) {
  const { t } = useLocale();
  const [links, setLinks] = useState<Awaited<ReturnType<typeof readOwnerLinks>>>();
  const [version, setVersion] = useState(0);
  const [pending, setPending] = useState<OwnerMethod>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<MessageKey>();
  const running = useRef(false);
  const opener = useRef<HTMLButtonElement>(null);
  const confirm = useRef<HTMLButtonElement>(null);

  useEffect(() => readControlOnce(readOwnerLinks, list => setLinks(list.filter(item => item.status !== "unlinked")), err => {
    if (err instanceof OwnerApiError && err.status === 401) location.replace("/admin/login");
    else setError(readFailure(err));
  }), [version]);
  useEffect(() => { if (pending) confirm.current?.focus(); }, [pending]);

  function cancel() {
    setPending(undefined);
    setError(undefined);
    requestAnimationFrame(() => opener.current?.focus());
  }

  async function change(method: OwnerMethod, action: "link" | "unlink") {
    if (running.current) return;
    running.current = true;
    setBusy(true);
    setError(undefined);
    try {
      const result = await changeOwnerLink(csrf, method, action);
      if (result === true) location.replace("/admin/login?security=changed");
      else location.assign(result);
    } catch (err) {
      if (err instanceof OwnerConfirmationCancelled) return;
      if (err instanceof OwnerApiError && err.status === 401) location.replace("/admin/login");
      else {
        const confirmation = ownerConfirmationMessage(err);
        if (!confirmation && action === "unlink") {
          setPending(undefined);
          setLinks(undefined);
          setError(changeFailure(err, "customer.linkUnknown"));
        } else setError(confirmation ?? "ownerIdentity.linkFailed");
      }
    } finally { running.current = false; setBusy(false); }
  }

  if (links?.length === 0 || (!links && !error)) return null;
  return <section className="owner-totp-settings" aria-labelledby="owner-identity-title" aria-busy={busy}
    onKeyDown={event => { if (event.key === "Escape" && pending && !busy) { event.preventDefault(); cancel(); } }}>
    <div className="owner-totp-heading"><h3 id="owner-identity-title">{t("ownerIdentity.title")}</h3></div>
    {links && <ul>{links.map(({ provider, status }) => {
      const name = ownerMethodLabel(provider);
      return <li key={provider}>
        <div><strong>{name}</strong><span>{t(statuses[status])}</span></div>
        <button className="button quiet-button profile-setting-action" type="button" disabled={busy || !!pending}
          onClick={event => {
            if (status === "unlinked") void change(provider, "link");
            else { opener.current = event.currentTarget; setPending(provider); setError(undefined); }
          }}>{t(status === "unlinked" ? "ownerIdentity.link" : "ownerIdentity.unlink", { provider: name })}</button>
      </li>;
    })}</ul>}
    {pending && <form className="owner-passkey-form" onSubmit={event => { event.preventDefault(); void change(pending, "unlink"); }}>
      <p>{t("ownerIdentity.unlinkHint", { provider: ownerMethodLabel(pending) })}</p>
      <div className="owner-code-actions">
        <button ref={confirm} className="key-button key-secondary owner-passkey-revoke" type="submit" disabled={busy}>{t("ownerIdentity.unlink", { provider: ownerMethodLabel(pending) })}</button>
        <button className="key-button key-secondary" type="button" disabled={busy} onClick={cancel}>{t("common.cancel")}</button>
      </div>
    </form>}
    {error && <FailureNotice message={t(error)}>
      {!links && <button className="key-button key-secondary" type="button" onClick={() => {
        setError(undefined); setVersion(n => n + 1);
      }}>{t("change.check")}</button>}
    </FailureNotice>}
  </section>;
}
