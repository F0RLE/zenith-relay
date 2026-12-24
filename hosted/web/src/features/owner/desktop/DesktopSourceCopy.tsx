import { useId, useRef, useState } from "react";
import { ControlError } from "@/api/control";
import { OwnerConfirmationCancelled, ownerConfirmationMessage } from "@/api/owner/ownerSession";
import {
  MAX_COPY_REVIEW_LENGTH, approveSourceCopy, cancelSourceCopy, reviewSourceCopies, reviewSourceCopy,
  readSourceCopyFile, sourceCopyCodes, type CopyRow,
} from "@/api/connections/sourceCopy";
import { useLocale } from "@/i18n/LocaleProvider";
import { FailureNotice } from "@shared/ui/FailureNotice";
import type { MessageKey } from "@/i18n/types";

type Props = { csrf: string; onCommitted: () => void };
const stateLabels = {
  approved: "copy.approved",
  cancelled: "copy.cancelled",
  expired: "copy.expired",
  committed: "copy.committed",
  conflict: "copy.conflict",
} as const;

type Row = { code: string; preview: CopyRow };
type Action = "review" | "approve" | "cancel";

export function DesktopSourceCopy({ csrf, onCommitted }: Props) {
  const { t } = useLocale();
  const codeLabel = useId();
  const [code, setCode] = useState("");
  const [rows, setRows] = useState<Row[]>([]);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<{ key: MessageKey; operation: string | undefined }>();
  const running = useRef(false);
  const codeField = useRef<HTMLTextAreaElement>(null);
  const fileField = useRef<HTMLInputElement>(null);
  const codes = sourceCopyCodes(code);

  async function readFile(files: FileList) {
    if (running.current || !files.length) return;
    running.current = true;
    setBusy(true);
    setCode("");
    setError(undefined);
    try {
      const value = files.length === 1 ? await readSourceCopyFile(files[0]!) : null;
      if (value) setCode(value);
      else setError({ key: "copy.invalidFile", operation: undefined });
    } catch {
      setError({ key: "copy.invalidFile", operation: undefined });
    } finally {
      running.current = false;
      setBusy(false);
    }
  }

  async function apply(action: Action, row?: Row) {
    if (running.current || !codes) return;
    const p = row?.preview;
    if (action === "approve" && p?.state !== "awaiting_approval") return;
    if (action === "cancel" && p?.state !== "approved") return;
    running.current = true;
    setBusy(true);
    setError(undefined);
    try {
      if (!row) {
        const next = await reviewSourceCopies(codes, csrf);
        setRows(next);
        if (next.some(item => item.preview.state === "committed")) onCommitted();
      } else {
        if (action === "approve" && p?.state === "awaiting_approval") await approveSourceCopy(row.code, p, csrf);
        const result = action === "cancel" && p?.state === "approved" ? await cancelSourceCopy(row.code, p, csrf)
          : await reviewSourceCopy(row.code, csrf);
        if (result.operation !== p?.operation || (action === "approve" && result.state === "awaiting_approval"))
          throw new Error("Source copy result not confirmed");
        setRows(current => current.map(r => r === row ? { ...row, preview: result } : r));
        if (result.state === "committed") onCommitted();
      }
    } catch (e) {
      if (e instanceof OwnerConfirmationCancelled) return;
      if (e instanceof ControlError && e.status === 401) location.replace("/admin/login");
      else setError({ operation: p?.operation, key: ownerConfirmationMessage(e) ?? (e instanceof ControlError && e.status === 409 ? "copy.conflict"
        : e instanceof ControlError && e.status === 400 ? "copy.invalid"
        : e instanceof ControlError && e.code === "copy_limit" ? "copy.limit" : "copy.retry") });
    } finally {
      running.current = false;
      setBusy(false);
    }
  }

  return <details className="device-panel" open>
    <summary>{t("copy.title")}</summary>
    <div className="device-manager entry-catalog">
      {error && !error.operation && <FailureNotice message={t(error.key)} />}
      {!rows.length ? <form className="owner-setup-form" onSubmit={e => { e.preventDefault(); void apply("review"); }}
        onDragOver={e => { if (e.dataTransfer.types.includes("Files")) { e.preventDefault(); e.dataTransfer.dropEffect = busy ? "none" : "copy"; } }}
        onDrop={e => { if (e.dataTransfer.files.length) { e.preventDefault(); void readFile(e.dataTransfer.files); } }}>
        <label><span id={codeLabel}>{t("copy.code")}</span>
          <textarea ref={codeField} aria-labelledby={codeLabel} value={code} onChange={e => { setCode(e.target.value); setError(undefined); }} maxLength={MAX_COPY_REVIEW_LENGTH}
            rows={2} disabled={busy} autoComplete="off" spellCheck={false} />
        </label>
        <input type="file" hidden ref={fileField} accept=".txt,text/plain" onChange={e => {
          if (e.currentTarget.files?.length) void readFile(e.currentTarget.files);
          e.currentTarget.value = "";
        }} />
        <div className="catalog-actions">
          <button className="key-button key-secondary" type="button" disabled={busy} onClick={() => fileField.current?.click()}>{t("copy.openFile")}</button>
          <button className="key-button key-primary" disabled={busy || !codes}>{t(codes && codes.length > 1 ? "copy.reviewBatch" : "copy.review")}</button>
        </div>
      </form> : <>
        <ul className="catalog-list desktop-copy-list" aria-label={t("copy.title")}>
          {rows.map(row => {
            const p = row.preview;
            const binding = p.proxy?.binding_id;
            const shared = binding && rows.some(other => other !== row && other.preview.proxy?.binding_id === binding);
            return <li key={p.operation} aria-label={p.label}>
              <div className="catalog-identity">
                <strong>{p.label}</strong>
                <small>{p.endpoint}</small>
                {p.state !== "conflict" && <small>{t("copy.device")}: {p.device}</small>}
                <small>{t("copy.route")}: {p.proxy?.endpoint ?? t("copy.direct")}
                  {shared ? ` · ${t("copy.sharedProxy")}` : ""}
                  {p.proxy?.authenticated ? ` · ${t("copy.proxyAuth")}` : ""}</small>
                <small><code>{p.operation}</code></small>
              </div>
              {p.state !== "awaiting_approval" && <span className={p.state === "approved" || p.state === "committed" ? "catalog-live" : "source-state"}
                role="status">{t(stateLabels[p.state])}</span>}
              {error?.operation === p.operation && <FailureNotice message={t(error.key)} />}
              <div className="catalog-actions">
                {p.state === "awaiting_approval" && <button className="key-button key-primary" disabled={busy}
                  onClick={() => void apply("approve", row)}>{t("copy.approve")}</button>}
                {p.state === "approved" && <>
                  <button className="key-button key-secondary" disabled={busy}
                    onClick={() => void apply("review", row)}>{t("copy.checkResult")}</button>
                  <button className="key-button key-secondary" disabled={busy}
                    onClick={() => void apply("cancel", row)}>{t("copy.cancel")}</button>
                </>}
              </div>
            </li>;
          })}
        </ul>
        <div className="catalog-actions">
          <button className="key-button key-secondary" disabled={busy} onClick={() => {
            setRows([]);
            setCode("");
            setError(undefined);
            requestAnimationFrame(() => codeField.current?.focus());
          }}>{t("copy.another")}</button>
        </div>
      </>}
    </div>
  </details>;
}
