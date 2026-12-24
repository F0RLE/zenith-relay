import { useEffect, useId, useRef, useState } from "react";
import { accountSignInMethods } from "@shared/accounts/sign-in/accountSignInMethods";
import { useIdSelection } from "@shared/hooks/useIdSelection";
import { FailureNotice } from "@shared/ui/FailureNotice";
import {
  accountFileLimit, accountImportLimit, cancelLocalAccountAction,
  importLocalAccounts, reviewLocalAccounts, type AccountImportReview,
} from "@/api/accounts/localAccounts";
import { ControlError } from "@/api/control";
import { Dialog } from "@/components/Dialog";
import { useLocale } from "@/i18n/LocaleProvider";
import type { MessageKey } from "@/i18n/types";
import { importFilesTooLarge, importTextTooLarge, isProtectedAccountFile } from "../import/accountImportInputs";
import { AccountImportActivity, AccountImportDropOverlay, AccountImportFile, AccountTransferSelection } from "../import/AccountImportReview";
import { useAccountImportDrop } from "../import/useAccountImportDrop";

const states = {
  sign_in_required: "localAccounts.signInRequired",
  unsupported: "localAccounts.unsupported",
  invalid: "localAccounts.invalidRow",
  duplicate: "connections.importDuplicate",
} satisfies Record<AccountImportReview["rows"][number]["state"], MessageKey>;

export function LocalAccountImport({ csrf, open, onOpen, onClose, onFinished }: {
  csrf: string; open: boolean; onOpen: () => void; onClose: () => void;
  onFinished: (result?: { count: number; skipped: number }) => void;
}) {
  const { t, locale } = useLocale();
  const errorId = useId();
  const choose = useRef<HTMLButtonElement>(null);
  const passwordField = useRef<HTMLInputElement>(null);
  const paste = useRef<HTMLTextAreaElement>(null);
  const pending = useRef<AbortController | null>(null);
  const unapplied = useRef<string | null>(null);
  const [files, setFiles] = useState<readonly File[]>();
  const [content, setContent] = useState("");
  const [password, setPassword] = useState("");
  const [needsPassword, setNeedsPassword] = useState(false);
  const [review, setReview] = useState<AccountImportReview>();
  const selection = useIdSelection();
  const { selectedIds: selected } = selection;
  const [preparing, setPreparing] = useState(false);
  const [applying, setApplying] = useState(false);
  const [error, setError] = useState<MessageKey>();
  const drop = useAccountImportDrop(open, () => !!(review || pending.current || applying), acceptFiles);

  useEffect(() => () => {
    pending.current?.abort();
    if (unapplied.current) void cancelLocalAccountAction(csrf, "import", unapplied.current).catch(() => {});
  }, [csrf]);
  useEffect(() => {
    if (!open || preparing || review) return;
    if (needsPassword) passwordField.current?.focus({ preventScroll: true });
    else if (error) (files?.length || !content.trim() ? choose : paste).current?.focus({ preventScroll: true });
  }, [open, preparing, review, needsPassword, error, files, content]);

  function abandonReview() {
    if (unapplied.current) {
      void cancelLocalAccountAction(csrf, "import", unapplied.current).catch(() => {});
      unapplied.current = null;
    }
    setReview(undefined);
    selection.clear();
    setError(undefined);
  }

  function close() {
    if (applying) return;
    pending.current?.abort();
    pending.current = null;
    setPreparing(false);
    abandonReview();
    setFiles(undefined);
    setContent("");
    setPassword("");
    setNeedsPassword(false);
    if (error === "localAccounts.importFailed") onFinished();
    else onClose();
  }

  function acceptFiles(chosen: FileList) {
    if (!chosen.length || pending.current) return;
    if (!open) onOpen();
    const documents = Array.from(chosen);
    setPassword("");
    setNeedsPassword(false);
    if (importFilesTooLarge(documents, accountImportLimit, accountFileLimit)) {
      setFiles(undefined);
      setError("localAccounts.fileTooLarge");
      return;
    }
    setContent("");
    setFiles(documents);
    if (documents.some(isProtectedAccountFile)) {
      setNeedsPassword(true);
      setError(undefined);
    } else {
      void inspect(documents, "");
    }
  }

  async function inspect(documents: readonly File[] | string, key: string) {
    if (pending.current) return;
    if (typeof documents === "string" && importTextTooLarge(documents, accountFileLimit)) {
      setError("localAccounts.fileTooLarge");
      return;
    }
    const request = new AbortController();
    pending.current = request;
    setPreparing(true);
    setError(undefined);
    try {
      const result = await reviewLocalAccounts(csrf, documents, key, request.signal);
      if (request.signal.aborted) {
        void cancelLocalAccountAction(csrf, "import", result.id).catch(() => {});
        return;
      }
      unapplied.current = result.id;
      setReview(result);
      selection.replace(result.rows.filter(row => row.state === "sign_in_required").map(row => row.item_id));
      setFiles(undefined);
      setContent("");
      setPassword("");
      setNeedsPassword(false);
    } catch (cause) {
      if (request.signal.aborted) return;
      if (cause instanceof ControlError && cause.code === "local_import_password") {
        setNeedsPassword(true);
        if (key) setError("localAccounts.passwordRejected");
      } else {
        setError(cause instanceof ControlError && cause.code === "local_import_invalid" ? "localAccounts.fileInvalid" : "localAccounts.reviewFailed");
      }
    } finally {
      if (pending.current === request) {
        pending.current = null;
        setPreparing(false);
      }
    }
  }

  async function apply() {
    if (!review || !selected.size || applying || error === "localAccounts.importFailed") return;
    setApplying(true);
    setError(undefined);
    const ids = [...selected];
    let count: number;
    try {
      count = await importLocalAccounts(csrf, review.id, ids);
    } catch (cause) {
      unapplied.current = null;
      if (cause instanceof ControlError && cause.status === 404) {
        abandonReview();
        setError("localAccounts.reviewExpired");
      } else {
        setError("localAccounts.importFailed");
      }
      return;
    } finally {
      setApplying(false);
    }
    unapplied.current = null;
    abandonReview();
    onFinished({ count, skipped: ids.length - count });
  }

  if (!open) return drop === "page" ? <AccountImportDropOverlay /> : null;
  const activity = applying
    ? selected.size === 1 ? "connections.importingAccount" : "connections.importingAccounts"
    : preparing ? "connections.importPreparing" : null;
  const passwordRejected = error === "localAccounts.passwordRejected";
  return <Dialog className="owner-account-import" title={t("connections.importAccounts")} onClose={close} dismissible={!applying}>
    {activity ? <AccountImportActivity label={activity} /> : error === "localAccounts.importFailed" ?
      <FailureNotice message={t(error)}>
        <button type="button" autoFocus className="relay-button primary" onClick={close}>{t("localAccounts.checkList")}</button>
      </FailureNotice> : review ? <div className="owner-account-import-review">
      <AccountTransferSelection selection={selection}
        rows={review.rows.map(row => ({
          id: row.item_id, name: row.label, selectable: row.state === "sign_in_required",
          detail: row.method && <small>{accountSignInMethods[row.method]}</small>,
          status: t(states[row.state]),
        }))} />
      <div className="owner-account-import-actions">
        <button type="button" className="relay-button" onClick={() => {
          abandonReview();
          requestAnimationFrame(() => choose.current?.focus({ preventScroll: true }));
        }}>{t("connections.importBack")}</button>
        <button type="button" className="relay-button primary" disabled={!selected.size} onClick={() => void apply()}>
          {t("connections.importConfirm", { count: selected.size.toLocaleString(locale) })}
        </button>
      </div>
    </div> : <form className="owner-account-import-source" onSubmit={event => {
      event.preventDefault();
      if (files?.length || content.trim()) void inspect(files ?? content, password);
    }}>
      <AccountImportFile label="localAccounts.chooseFile" chooseRef={choose}
        dragging={drop === "dialog"} onFiles={acceptFiles} />
      {needsPassword ? <label className="owner-account-import-field">{t("localAccounts.filePassword")}
        <input ref={passwordField} className="account-file-password" type="password" value={password}
          required autoComplete="off" maxLength={1024} aria-invalid={passwordRejected || undefined}
          aria-describedby={error ? errorId : undefined} onChange={event => setPassword(event.currentTarget.value)} />
      </label> : <label className="owner-account-import-field">{t("connections.importPaste")}
        <textarea ref={paste} value={content} rows={5} maxLength={accountFileLimit} autoComplete="off" spellCheck={false}
          onChange={event => { setContent(event.currentTarget.value); setFiles(undefined); setError(undefined); }} />
      </label>}
      {error && <p id={errorId} role="alert">{t(error)}</p>}
      <div className="owner-account-import-actions">
        <button type="submit" className="relay-button primary"
          disabled={!(files?.length || content.trim()) || needsPassword && !password}>
          {t("connections.importReview")}
        </button>
      </div>
    </form>}
  </Dialog>;
}
