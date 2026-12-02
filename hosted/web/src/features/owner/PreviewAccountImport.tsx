import { useEffect, useId, useRef, useState } from "react";
import { Dialog } from "../../components/Dialog";
import { Upload } from "../../components/Icons";
import { useLocale } from "../../i18n/LocaleProvider";
import type { OwnerConnection } from "./model";
import {
  parsePreviewAccounts, previewAccountExample, previewAccountImportLimit, previewAccountImportMaxItems,
  previewImportRows, previewSignInMethods,
  type PreviewAccount,
} from "./previewAccounts";
import { ResourceSelection } from "./ResourceSelection";
import { useAccountImportDrop } from "./useAccountImportDrop";
import "./owner-account-import.css";

const errorMessages = {
  invalid: "connections.importInvalid",
  tooLarge: "connections.importTooLarge",
  unreadable: "connections.importUnreadable",
  version: "connections.importVersion",
  proxy: "connections.importProxyInvalid",
  routes: "connections.importRoutesInvalid",
  protected: "connections.importProtected",
} as const;
type InputError = { code: keyof typeof errorMessages; source: "file" | "paste" };

type ImportMode = { inspect: true; existing?: never; onImport?: never } |
  { inspect?: false; existing: readonly OwnerConnection[]; onImport: (accounts: PreviewAccount[]) => void };
export function PreviewAccountImport({ existing = [], open, onOpen, onImport, onClose, inspect }: ImportMode & {
  open: boolean; onOpen: () => void; onClose: () => void;
}) {
  const { t, locale } = useLocale();
  const dropLabel = inspect ? "connections.inspectDrop" : "connections.importDrop";
  const id = useId();
  const fileInput = useRef<HTMLInputElement>(null);
  const choose = useRef<HTMLButtonElement>(null);
  const paste = useRef<HTMLTextAreaElement>(null);
  const heading = useRef<HTMLHeadingElement>(null);
  const fileRead = useRef<object | null>(null);
  const [content, setContent] = useState("");
  const [error, setError] = useState<InputError>();
  const [reading, setReading] = useState(false);
  const [review, setReview] = useState<{ accounts: PreviewAccount[]; desktop: boolean }>();
  const [selected, setSelected] = useState(new Set<number>());
  const rows = review ? previewImportRows(review.accounts, existing) : [];
  const eligible = rows.flatMap((row, index) => row.duplicate ? [] : [index]);
  const selectedCount = eligible.filter(index => selected.has(index)).length;
  const dropTarget = useAccountImportDrop(() => {
    if (review || fileRead.current) return null;
    const dialogs = document.querySelectorAll("dialog[open]");
    const modal = dialogs[dialogs.length - 1];
    if (!open) return modal ? null : "page";
    return modal?.classList.contains("owner-account-import") ? "dialog" : null;
  }, files => {
    if (!open) onOpen();
    void readFiles(files);
  });

  useEffect(() => { if (review) heading.current?.focus({ preventScroll: true }); }, [review]);
  useEffect(() => () => { fileRead.current = null; }, []);

  function openReview(accounts: PreviewAccount[], source: InputError["source"], desktop: boolean) {
    const rows = previewImportRows(accounts, existing);
    setError(undefined);
    if (source === "file" || desktop) setContent("");
    setReview({ accounts, desktop });
    setSelected(new Set(rows.flatMap((row, index) => row.duplicate ? [] : [index])));
  }

  function reset() {
    fileRead.current = null;
    setContent("");
    setError(undefined);
    setReading(false);
    setReview(undefined);
    setSelected(new Set());
  }

  async function readFiles(fileList: FileList) {
    if (fileRead.current) return;
    setError(undefined);
    if (!fileList.length) {
      setError({ code: "unreadable", source: "file" });
      return;
    }
    const files = Array.from(fileList);
    if (files.length > previewAccountImportMaxItems || files.reduce((bytes, file) => bytes + file.size, 0) > previewAccountImportLimit) {
      setError({ code: "tooLarge", source: "file" });
      return;
    }
    const request = {};
    fileRead.current = request;
    setReading(true);
    try {
      const accounts: PreviewAccount[] = [];
      let desktop = false;
      let entries = 0;
      for (const file of files) {
        if (file.name.toLowerCase().endsWith(".age")) { setError({ code: "protected", source: "file" }); return; }
        const text = new TextDecoder("utf-8", { fatal: true }).decode(await file.arrayBuffer());
        if (fileRead.current !== request) return;
        const parsed = await parsePreviewAccounts(text);
        if (fileRead.current !== request) return;
        if ("error" in parsed) { setError({ code: parsed.error, source: "file" }); return; }
        if (inspect && !parsed.desktop) { setError({ code: "invalid", source: "file" }); return; }
        entries += parsed.accounts.reduce((sum, account) => sum + (account.linkedMethods?.length ?? 1), 0);
        if (entries > previewAccountImportMaxItems) {
          setError({ code: "tooLarge", source: "file" });
          return;
        }
        accounts.push(...parsed.accounts);
        desktop ||= parsed.desktop === true;
      }
      openReview(accounts, "file", desktop);
    } catch {
      if (fileRead.current === request) setError({ code: "unreadable", source: "file" });
    } finally {
      if (fileRead.current === request) {
        fileRead.current = null;
        setReading(false);
      }
    }
  }

  async function reviewPaste() {
    if (fileRead.current || !content.trim()) return;
    const request = {};
    fileRead.current = request;
    setReading(true);
    try {
      const parsed = await parsePreviewAccounts(content);
      if (fileRead.current !== request) return;
      if ("error" in parsed) setError({ code: parsed.error, source: "paste" });
      else if (inspect && !parsed.desktop) setError({ code: "invalid", source: "paste" });
      else openReview(parsed.accounts, "paste", parsed.desktop === true);
    } finally {
      if (fileRead.current === request) { fileRead.current = null; setReading(false); }
    }
  }

  if (!open) return dropTarget === "page" ? <div className="owner-account-drop" role="status">
    <div><Upload aria-hidden="true" /><strong>{t(dropLabel)}</strong></div>
  </div> : null;

  return <Dialog className="owner-account-import" title={t(inspect ? "connections.inspectFile" : "connections.importAccounts")} onClose={() => { reset(); onClose(); }}>
    {review ? <div className="owner-account-import-review">
      {review.desktop && <p className="owner-account-import-note">{t(inspect ? "connections.inspectResult" : "connections.importPreviewOnly")}</p>}
      <div className="owner-account-import-list-heading">
        {!inspect && <ResourceSelection label={t("connections.selectAll")} checked={eligible.length > 0 && selectedCount === eligible.length}
          mixed={selectedCount > 0 && selectedCount < eligible.length} disabled={!eligible.length}
          onChange={() => setSelected(new Set(selectedCount === eligible.length ? [] : eligible))} />}
        <h3 id={`${id}-review`} ref={heading} tabIndex={-1}>{t(inspect ? "connections.inspectRows" : "connections.importReviewTitle")}</h3>
      </div>
      <ul className="owner-account-import-list" aria-labelledby={`${id}-review`}
        tabIndex={inspect && rows.length > 6 ? 0 : undefined} data-inspect={inspect || undefined}>
        {rows.map(({ account, duplicate }, index) => <li key={index}>
          {!inspect && <ResourceSelection label={t("connections.select", { name: account.name })} checked={!duplicate && selected.has(index)} disabled={duplicate}
            onChange={() => setSelected(current => {
              const next = new Set(current);
              if (next.has(index)) next.delete(index); else next.add(index);
              return next;
            })} />}
          <div className="owner-account-import-identity">
            <strong>{account.name}</strong>
            <div className="owner-account-import-methods">
              {(account.linkedMethods ?? [account]).map(({ method }) => <small key={method}
                data-current={account.linkedMethods && method === account.method ? true : undefined}>
                {previewSignInMethods[method].route}
                {account.linkedMethods && method === account.method && <span className="sr-only"> · {t("connections.importSelectedMethod")}</span>}
              </small>)}
            </div>
          </div>
          {duplicate && <small>{t("connections.importDuplicate")}</small>}
        </li>)}
      </ul>
      <div className="owner-account-import-actions">
        <button type="button" className="relay-button" onClick={() => {
          setReview(undefined);
          requestAnimationFrame(() => (content ? paste.current : choose.current)?.focus({ preventScroll: true }));
        }}>{t("connections.importBack")}</button>
        {!inspect && <button type="button" className="relay-button primary" disabled={!selectedCount}
          onClick={() => {
            const accounts = rows.flatMap((row, index) => !row.duplicate && selected.has(index) ? [row.account] : []);
            if (accounts.length) { reset(); onImport(accounts); }
          }}>{t("connections.importConfirm", { count: selectedCount.toLocaleString(locale) })}</button>}
      </div>
    </div> : <form className="owner-account-import-source" onSubmit={event => {
      event.preventDefault();
      void reviewPaste();
    }}>
      <p id={`${id}-hint`} className="owner-account-import-note">{t(inspect ? "connections.inspectHint" : "connections.importPreviewOnly")}</p>
      <input ref={fileInput} type="file" accept=".json,.txt,.age,application/json,text/plain" multiple hidden onChange={event => {
        const files = event.currentTarget.files;
        if (files?.length) void readFiles(files);
        event.currentTarget.value = "";
      }} />
      <button ref={choose} type="button" data-initial-focus className="relay-button owner-account-import-file"
        data-drag-over={dropTarget === "dialog" || undefined} aria-disabled={reading || undefined}
        aria-labelledby={`${id}-choose`} aria-describedby={`${id}-drop ${id}-hint${error?.source === "file" ? ` ${id}-error` : ""}`}
        onClick={() => { if (!fileRead.current) fileInput.current?.click(); }}>
        <Upload aria-hidden="true" />
        <span><strong id={`${id}-choose`}>{t("connections.importChooseFile")}</strong>
          <small id={`${id}-drop`}>{t(dropTarget === "dialog" ? dropLabel : "connections.importDropHint")}</small></span>
      </button>
      {reading && <p role="status">{t("connections.importReading")}</p>}
      <div className="owner-account-import-field">
        <div>
          <label htmlFor={`${id}-paste`}>{t("connections.importPaste")}</label>
          {!inspect && <button type="button" className="button quiet-button" disabled={reading || !!content.trim()} onClick={() => {
            setContent(previewAccountExample);
            setError(undefined);
            paste.current?.focus();
          }}>{t("connections.importExample")}</button>}
        </div>
        <textarea id={`${id}-paste`} ref={paste} value={content} rows={5} maxLength={previewAccountImportLimit} disabled={reading}
          autoComplete="off" spellCheck={false} autoCapitalize="none" aria-invalid={error?.source === "paste" || undefined}
          aria-describedby={`${id}-hint${error?.source === "paste" ? ` ${id}-error` : ""}`}
          onChange={event => { setContent(event.currentTarget.value); setError(undefined); }} />
      </div>
      {error && <p id={`${id}-error`} role="alert">{t(inspect && error.code === "invalid" ? "connections.inspectInvalid" : errorMessages[error.code])}</p>}
      <div className="owner-account-import-actions">
        <button type="submit" className="relay-button primary" disabled={reading || !content.trim()}>{t("connections.importReview")}</button>
      </div>
    </form>}
  </Dialog>;
}
