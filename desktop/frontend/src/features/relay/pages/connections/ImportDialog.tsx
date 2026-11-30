import { useEffect, useRef, useState } from "react";
import { ArrowLeft, Check, FileText, Info, Upload } from "lucide-react";
import { useTranslation } from "react-i18next";
import { relayCommands } from "../../api/commands";
import type { AccountImportProgress, ConfirmAccountImportResponse, ImportSession, RelayMode } from "../../api/types";
import { Button, Dialog } from "../../components/Ui";
import { MarkdownPreview } from "../../components/MarkdownPreview";
import { useProxyPool } from "../../hooks/useProxyPool";
import { useRelayState } from "../../state/RelayStateProvider";
import { captureOperationResult } from "../../state/relayOperationModel";
import { beginAccountImportConfirmation, finishAccountImportConfirmation } from "../../state/relayPreferences";
import { ImportContents } from "./transfer/ImportContents";
import { ImportActivity, ImportFailures, ImportSource, importFailures } from "./transfer/ImportStates";
import { TransferDisclosure, TransferOption } from "./transfer/TransferControls";
import { defaultImportIds, importSelection, isImportable } from "./transfer/transferModel";

type Completion = { result: ConfirmAccountImportResponse; addedToPool: boolean; proxyIds: string[] };

export function ImportDialog({ initialPaths, modeOverride, defaultAddToPool = false, onImported, onClose }: {
  initialPaths?: string[]; modeOverride?: RelayMode; defaultAddToPool?: boolean;
  onImported?: (addedToPool: boolean) => void; onClose: () => void;
}) {
  const { t } = useTranslation();
  const { mode, perform } = useRelayState();
  const local = (modeOverride ?? mode) === "local";
  const [content, setContent] = useState("");
  const [passwordFile, setPasswordFile] = useState<string | null>(null);
  const [filePassword, setFilePassword] = useState("");
  const [session, setSession] = useState<ImportSession | null>(null);
  const [selected, setSelected] = useState<string[]>([]);
  const [step, setStep] = useState<"idle" | "reading" | "writing" | "leaving">(initialPaths?.length ? "reading" : "idle");
  const [failed, setFailed] = useState(false);
  const [failures, setFailures] = useState<ReturnType<typeof importFailures>>([]);
  const [progress, setProgress] = useState<AccountImportProgress | null>(null);
  const [addToPool, setAddToPool] = useState(defaultAddToPool);
  const [assignProxy, setAssignProxy] = useState(false);
  const [fileProxies, setFileProxies] = useState<boolean>();
  const [pending, setPending] = useState<Completion | null>(null);
  const [savedSeparately, setSavedSeparately] = useState(false);
  const [done, setDone] = useState(false);
  const { pool: proxyPool } = useProxyPool(local && !!session);
  const mounted = useRef(false);
  const working = useRef(false);
  const active = useRef<string | null>(null);
  const started = useRef(false);
  const importedToPool = useRef(false);
  const previewRef = useRef<HTMLDivElement>(null);
  const rows = session?.preview.rows ?? [];
  const selection = importSelection(rows, selected, fileProxies);
  const canConfirm = Boolean(pending || (selection.ids.length && (!selection.needsProxyChoice || fileProxies !== undefined)));
  const busy = step !== "idle";

  const release = async () => {
    const id = active.current;
    active.current = null;
    if (id) await relayCommands.cancelImport(id);
  };
  const leave = async (back = false) => {
    if (working.current) return;
    working.current = true;
    setStep("leaving");
    const id = active.current;
    try {
      if (id) {
        const ok = await perform("import-cancel", () => relayCommands.cancelImport(id), undefined, { skipRefresh: true });
        if (!ok) { if (mounted.current) setFailed(true); return; }
        active.current = null;
      }
      if (!mounted.current) return;
      if (back) {
        setSession(null);
        setSelected([]);
        setFailed(false);
        setProgress(null);
        setFileProxies(undefined);
        setAssignProxy(false);
        setAddToPool(defaultAddToPool);
        setSavedSeparately(false);
      } else {
        if (importedToPool.current) onImported?.(true);
        onClose();
      }
    } finally {
      working.current = false;
      if (mounted.current) setStep("idle");
    }
  };
  const read = async (source: "files" | "paste", paths?: string[], password?: string) => {
    if (!local || working.current || (source === "paste" && !content.trim())) return;
    working.current = true;
    setStep("reading");
    setFailed(false);
    try {
      const captured = await captureOperationResult(
        (work) => perform(source === "files" ? "import-files" : "import-preview", work, undefined, { skipRefresh: true }),
        async () => {
          if (source === "files") {
            const next = await relayCommands.previewImportFiles(paths, password);
            if (next && "passwordFile" in next) {
              if (mounted.current) { setPasswordFile(next.passwordFile); setFilePassword(""); }
              return null;
            }
            active.current = next?.sessionId ?? null;
            return next;
          }
          const next = await relayCommands.startImport(content);
          active.current = next.sessionId;
          return relayCommands.prepareImport(next.sessionId, false);
        },
      );
      if (!captured.ok || !mounted.current) {
        await release().catch(() => undefined);
        if (mounted.current) setFailed(true);
        return;
      }
      if (captured.value) {
        setPasswordFile(null);
        setFilePassword("");
        setContent("");
        setSession(captured.value);
        setSelected(defaultImportIds(captured.value));
      }
    } finally {
      working.current = false;
      if (mounted.current) setStep("idle");
    }
  };
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
      if (!working.current) void release().catch(() => undefined);
    };
  }, []);
  useEffect(() => {
    if (!local) return;
    let disposed = false;
    let stop: (() => void) | undefined;
    void relayCommands.onImportProgress((event) => {
      if (!disposed && active.current === event.sessionId) setProgress(event);
    }).then((unlisten) => { if (disposed) unlisten(); else stop = unlisten; }).catch(() => undefined);
    return () => { disposed = true; stop?.(); };
  }, [local]);
  useEffect(() => {
    if (initialPaths?.length && !started.current) {
      started.current = true;
      void read("files", initialPaths);
    }
  }, [initialPaths]);
  useEffect(() => { previewRef.current?.focus({ preventScroll: true }); }, [session]);

  const confirm = async () => {
    if (!local || !session || working.current || !canConfirm) return;
    working.current = true;
    setStep("writing");
    setFailed(false);
    try {
      let completion = pending;
      if (!completion) {
        const includeInPool = addToPool && selection.pool.size > 0;
        setProgress({ sessionId: session.sessionId, completed: 0, total: selection.ids.length, succeeded: 0, failed: 0 });
        beginAccountImportConfirmation();
        const captured = await captureOperationResult(
          (work) => perform("import-confirm", work, undefined, { backgroundRefresh: true }),
          () => relayCommands.confirmImport(session.sessionId, selection.ids, includeInPool, selection.hasFileProxy ? fileProxies === true : undefined),
        ).finally(finishAccountImportConfirmation);
        if (!captured.ok || !captured.value) { if (mounted.current) setFailed(true); return; }
        const result = captured.value;
        if (result.results.every((item) => item.status === "succeeded")) active.current = null;
        const successes = result.results.filter((item) => item.status === "succeeded");
        completion = {
          result, addedToPool: includeInPool && successes.some((item) => selection.pool.has(item.itemId)),
          proxyIds: assignProxy ? successes.flatMap((item) => {
            const id = item.account?.account.id ?? item.accountId;
            return item.created === true && id && selection.localProxy.has(item.itemId) ? [id] : [];
          }) : [],
        };
        importedToPool.current ||= completion.addedToPool;
      }
      if (!mounted.current) return;
      if (completion.proxyIds.length) {
        const ids = completion.proxyIds;
        const ok = await perform("import-proxy-assign", () => relayCommands.assignAutomaticProxies(ids), undefined, { backgroundRefresh: true });
        if (!mounted.current) return;
        if (!ok) { setPending(completion); return; }
      }
      setPending(null);
      const separate = savedSeparately || (completion.result.unlinkedGroups ?? 0) > 0;
      setSavedSeparately(separate);
      const remaining = importFailures(completion.result, session);
      if (remaining.length) {
        setFailures(remaining);
        setSelected(remaining.map((item) => item.itemId));
      } else if (separate) {
        setFailures([]);
        setDone(true);
      } else {
        onImported?.(importedToPool.current);
        onClose();
      }
    } finally {
      working.current = false;
      if (mounted.current) { setStep("idle"); setProgress(null); }
      else await release().catch(() => undefined);
    }
  };
  const review = !!session && !pending && !failures.length && !done;
  const reviewBlocked = review && !rows.some(isImportable);
  const proxyCount = proxyPool?.total ?? 0;
  return <Dialog className="account-transfer-dialog account-import-dialog" title={t("accounts.importTitle")} titleIcon={<Upload aria-hidden />}
    onClose={() => void leave()} footer={<>
      {review && <Button className="transfer-back" variant="ghost" icon={<ArrowLeft aria-hidden />} disabled={busy}
        aria-label={t("accounts.changeImportSource")} title={t("accounts.changeImportSource")}
        onClick={() => void leave(true)}>{t("accounts.changeImportSource")}</Button>}
      <Button variant={done || reviewBlocked ? "primary" : "secondary"} disabled={busy} onClick={() => void leave()}>
        {t(done || pending || failures.length || (review && selection.ids.length === 0) ? "common.close" : "common.cancel")}
      </Button>
      {done || reviewBlocked ? null : session ? <Button variant="primary" busy={step === "writing"} disabled={busy || !canConfirm}
        onClick={() => void confirm()}>{pending ? t("accounts.retryProxyAssignment") : failures.length ? t("accounts.retryFailed") : t("accounts.confirmImport", { count: selection.ids.length })}</Button>
        : passwordFile ? <Button variant="primary" disabled={busy || !filePassword} onClick={() => void read("files", [passwordFile], filePassword)}>{t("accounts.preview")}</Button>
        : (content.trim() && <Button variant="primary" disabled={busy} onClick={() => void read("paste")}>{t("accounts.preview")}</Button>)}
    </>}>
    {failed && <p role="alert" className="form-note error-text">{t(passwordFile ? "accounts.protectedImportFailed" : "accounts.importCommandFailed")}</p>}
    {step === "reading" || step === "writing" ? <ImportActivity progress={progress} />
      : pending ? <p role="alert" className="transfer-notice"><Info aria-hidden />{t("accounts.proxyAssignmentPending")}</p>
      : done ? <div className="transfer-body" role="status">
        <p className="transfer-notice transfer-success"><Check aria-hidden />{t("accounts.importComplete")}</p>
        <p className="transfer-notice">{t("accounts.importMethodsSavedSeparately")}</p>
      </div>
      : failures.length ? <div className="transfer-body">
        <ImportFailures failures={failures} />
        {savedSeparately && <p className="transfer-notice">{t("accounts.importMethodsSavedSeparately")}</p>}
      </div>
      : session ? <div className="transfer-body import-preview" tabIndex={-1} ref={previewRef}>
        <ImportContents rows={rows} checked={new Set(selection.ids)} busy={busy} onChange={(ids, enabled) => {
          const changed = new Set(ids);
          setSelected((previous) => enabled ? [...new Set([...previous, ...ids])] : previous.filter((id) => !changed.has(id)));
          setFileProxies(undefined);
        }} />
        <div className="transfer-settings">
          {selection.needsProxyChoice && <fieldset className="transfer-route" disabled={busy}>
            <legend>{t("accounts.importProxyChoice")}</legend>
            <div className="transfer-route-options">
              <label><input type="radio" name="bundle-proxy" checked={fileProxies === false} onChange={() => setFileProxies(false)} />{t("accounts.importLocalRoute")}</label>
              <label data-relay-tooltip={t("accounts.importProxiesHint")}><input type="radio" name="bundle-proxy"
                aria-describedby="transfer-file-proxy-hint" checked={fileProxies === true} onChange={() => setFileProxies(true)} />{t("accounts.importProxies")}</label>
            </div>
            <small id="transfer-file-proxy-hint" className={fileProxies ? "transfer-hint" : "sr-only"}>{t("accounts.importProxiesHint")}</small>
          </fieldset>}
          {(selection.pool.size > 0 || (proxyCount > 0 && selection.localProxy.size > 0)) && <div className="transfer-options">
            {selection.pool.size > 0 && <TransferOption label={t("accounts.addImportedToPool")} hint={t("accounts.addToPoolHint")}
              checked={addToPool} disabled={busy} onChange={setAddToPool} />}
            {proxyCount > 0 && selection.localProxy.size > 0 && <TransferOption label={t("proxies.assignStoredAfterAdd")}
              hint={t("proxies.importAssignmentHint", { total: proxyCount })}
              checked={assignProxy} disabled={busy} onChange={setAssignProxy} />}
          </div>}
          {session.preview.description && <TransferDisclosure label={t("accounts.importPackageDescription")} icon={<FileText aria-hidden />}>
            <MarkdownPreview content={session.preview.description} /></TransferDisclosure>}
        </div>
      </div> : passwordFile ? <form className="transfer-body" onSubmit={event => {
        event.preventDefault(); if (filePassword && !busy) void read("files", [passwordFile], filePassword);
      }}>
        <label className="relay-field"><span>{t("accounts.filePassword")}</span>
          <input type="password" autoFocus autoComplete="off" maxLength={1024} value={filePassword}
            onChange={event => { setFilePassword(event.currentTarget.value); setFailed(false); }} /></label>
        <Button variant="ghost" type="button" onClick={() => { setPasswordFile(null); setFilePassword(""); setFailed(false); }}>{t("accounts.changeImportSource")}</Button>
      </form> : <ImportSource content={content} onContent={setContent} onFiles={() => void read("files")} />}
  </Dialog>;
}
