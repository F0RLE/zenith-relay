import { useEffect, useId, useRef, useState } from "react";
import { CopyButton } from "../../components/CopyButton";
import { Dialog } from "../../components/Dialog";
import { ArrowRight, ChevronDown, Clock3 } from "../../components/Icons";
import { useLocale } from "../../i18n/LocaleProvider";
import { AccountLoginNotes, emptyLoginNotes, type LoginNotes } from "./AccountLoginNotes";
import { isPreviewSignInMethod, previewSignInMethodIds, previewSignInMethods, type PreviewAccount, type PreviewSignInMethod } from "./previewAccounts";

const previewSignInParam = "previewSignIn";
const attemptMs = 15 * 60_000;

export function takePreviewSignInLink() {
  const url = new URL(location.href);
  const method = url.searchParams.get(previewSignInParam);
  if (!isPreviewSignInMethod(method)) return undefined;
  url.searchParams.delete(previewSignInParam);
  history.replaceState(history.state, "", url);
  return method;
}

function previewSignInLink(method: PreviewSignInMethod) {
  const url = new URL("/admin/connections", location.origin);
  url.searchParams.set(previewSignInParam, method);
  return url.href;
}

type SignInTarget = {
  name: string;
  method: PreviewSignInMethod;
  notes: LoginNotes;
  onNotesChange: (notes: LoginNotes) => void;
};

export function PreviewConnectionSignIn({ initialMethod = "codex", initialFormOpen = false, target, onComplete, onClose }: {
  initialMethod?: PreviewSignInMethod | undefined;
  initialFormOpen?: boolean;
  target?: SignInTarget | undefined;
  onComplete: (result: PreviewAccount & { notes: LoginNotes }) => void;
  onClose: () => void;
}) {
  const { t } = useLocale();
  const methodsId = useId();
  const notesId = useId();
  const pageId = useId();
  const [method, setMethod] = useState(target?.method ?? initialMethod);
  const [name, setName] = useState("");
  const [draft, setDraft] = useState(emptyLoginNotes);
  const notes = target?.notes ?? draft;
  const [notesOpen, setNotesOpen] = useState(() => !!target && Object.values(target.notes).some(Boolean));
  const [formOpen, setFormOpen] = useState(initialFormOpen);
  const [now, setNow] = useState(Date.now);
  const [expiresAt, setExpiresAt] = useState(() => now + attemptMs);
  const remaining = Math.max(0, Math.ceil((expiresAt - now) / 1000));
  const expired = remaining === 0;
  const showingForm = formOpen && !expired;
  const formFocus = useRef<HTMLInputElement>(null);
  const confirmFocus = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    const tick = window.setInterval(() => {
      const time = Date.now();
      setNow(time);
      if (time >= expiresAt) window.clearInterval(tick);
    }, 1000);
    return () => window.clearInterval(tick);
  }, [expiresAt]);
  useEffect(() => {
    if (showingForm) (formFocus.current ?? confirmFocus.current)?.focus();
  }, [showingForm]);

  function restartAttempt() {
    const time = Date.now();
    setNow(time);
    setExpiresAt(time + attemptMs);
  }

  return <Dialog className="owner-connection-sign-in" title={t(target ? "connections.signInAgain" : "connections.signIn")} onClose={onClose}>
    <div className="owner-sign-in-controls">
      <fieldset className="owner-sign-in-methods" disabled={!!target}>
        <legend className="sr-only">{t("connections.providerSignIn")}</legend>
        {previewSignInMethodIds.map(id => <label key={id}>
          <input type="radio" className="sr-only" name={methodsId} checked={method === id} value={id}
            data-initial-focus={!target && !initialFormOpen && id === initialMethod || undefined} onChange={() => {
              setMethod(id);
              setFormOpen(false);
              restartAttempt();
            }} />
          <span>{previewSignInMethods[id].label}</span>
        </label>)}
      </fieldset>
      <div className="owner-sign-in-expiry" role={expired ? "status" : "timer"}>
        <Clock3 /><span>{t(expired ? "connections.signInExpired" : "connections.signInRemaining")}</span>
        {!expired && <strong>{Math.floor(remaining / 60)}:{String(remaining % 60).padStart(2, "0")}</strong>}
      </div>
      <div className="owner-sign-in-actions">
        <button type="button" className="relay-button primary" aria-controls={pageId}
          data-initial-focus={target && !initialFormOpen || undefined} onClick={() => {
            if (Date.now() >= expiresAt) restartAttempt();
            if (showingForm) (formFocus.current ?? confirmFocus.current)?.focus();
            else setFormOpen(true);
          }}>
          <ArrowRight />{t(expired ? "connections.restartSignIn" : "connections.openSignInForm")}
        </button>
        {!target && <CopyButton key={method} text={previewSignInLink(method)} label={t("connections.copyTestSignInLink")} compact />}
      </div>
    </div>
    <section className="owner-sign-in-page" id={pageId} aria-label={t("connections.signInPage")}>
      {showingForm
        ? <form className="owner-sign-in-form" onSubmit={event => {
          event.preventDefault();
          const accountName = target?.name ?? name.trim();
          if (Date.now() >= expiresAt || !accountName) return;
          onComplete({ name: accountName, method, notes });
        }}>
          <h3>{t("connections.testSignInForm")}</h3>
          {target ? <p>{target.name}</p> : <label>{t("common.name")}<input ref={formFocus} type="text" required maxLength={80} value={name}
            data-initial-focus={initialFormOpen || undefined} autoComplete="off" onChange={event => setName(event.currentTarget.value)} /></label>}
          <button ref={confirmFocus} type="submit" className="relay-button primary" disabled={!target && !name.trim()}>
            {t(target ? "connections.confirmTestSignIn" : "connections.addTestAccount")}
          </button>
        </form>
        : <p>{t("connections.signInPlaceholder")}</p>}
    </section>
    <div className="owner-sign-in-notes" data-expanded={notesOpen}>
      <button type="button" className="owner-sign-in-notes-toggle" aria-expanded={notesOpen} aria-controls={notesId}
        onClick={() => setNotesOpen(open => !open)}>
        {t("connections.notes")}<ChevronDown />
      </button>
      <div id={notesId} hidden={!notesOpen}>
        {notesOpen && <AccountLoginNotes notes={notes} onChange={target?.onNotesChange ?? setDraft} />}
      </div>
    </div>
  </Dialog>;
}
