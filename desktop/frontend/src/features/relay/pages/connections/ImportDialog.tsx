import { useEffect, useRef, useState } from "react";
import { ArrowLeft, Check, FileText, SlidersHorizontal } from "@shared/ui/Icons";
import { useTranslation } from "react-i18next";
import { useIdSelection } from "@shared/hooks/useIdSelection";
import { FailureNotice } from "@shared/ui/FailureNotice";
import { relayCommands } from "@/features/relay/api/commands";
import { subscribeToEvent } from "@/features/relay/api/eventSubscription";
import type { AccountImportProgress, ConfirmAccountImportResponse, ImportSession } from "@/features/relay/api/types";
import { Button, Dialog, IconButton } from "@/features/relay/components/Ui";
import { focusWithoutTooltip } from "@/features/relay/components/ui/focus";
import { MarkdownPreview } from "@/features/relay/components/MarkdownPreview";
import { useProxyPool } from "@/features/relay/hooks/useProxyPool";
import { useRelayState } from "@/features/relay/state/RelayStateProvider";
import { captureOperationResult } from "@/features/relay/state/relayOperationModel";
import { beginAccountImportConfirmation, finishAccountImportConfirmation } from "@/features/relay/state/relayPreferences";
import { ImportContents } from "./transfer/ImportContents";
import { ImportActivity, ImportFailures, ImportPaste, ImportSource, importFailures } from "./transfer/ImportStates";
import { TransferDisclosure, TransferMenu, TransferOption } from "./transfer/TransferControls";
import { defaultImportIds, importGroups, importSelection, isImportable } from "./transfer/transferModel";

type Completion = { result: ConfirmAccountImportResponse; proxyIds: string[]; unavailable?: number };

export function ImportDialog({ initialSource, onClose }: {
  initialSource: HTMLElement | string[]; onClose: () => void;
}) {
  const { t } = useTranslation();
  const { mode, perform } = useRelayState();
  const local = mode === "local";
  const initialPaths = Array.isArray(initialSource) ? initialSource : null;
  const anchor = initialSource instanceof HTMLElement ? initialSource : null;
  const [source, setSource] = useState<"menu" | "files" | "paste">(anchor ? "menu" : "files");
  // Mount the Markdown preview on first open and keep it through the closing transition.
  const [options, setOptions] = useState<boolean>();
  const [content, setContent] = useState("");
  const [passwordFile, setPasswordFile] = useState<string | null>(null);
  const [filePassword, setFilePassword] = useState("");
  const [session, setSession] = useState<ImportSession | null>(null);
  const { ids: selected, clear, replace, setInScope } = useIdSelection();
  const [step, setStep] = useState<"idle" | "reading" | "writing" | "leaving">(initialPaths?.length ? "reading" : "idle");
  const [failed, setFailed] = useState<false | "read" | "confirm" | "close">(false);
  const [failures, setFailures] = useState<ReturnType<typeof importFailures>>([]);
  const [progress, setProgress] = useState<AccountImportProgress | null>(null);
  const [addToPool, setAddToPool] = useState(false);
  const [assignProxy, setAssignProxy] = useState(false);
  const [fileProxies, setFileProxies] = useState(false);
  const [pending, setPending] = useState<Completion | null>(null);
  const [savedSeparately, setSavedSeparately] = useState(false);
  const [created, setCreated] = useState<ReadonlySet<string>>(() => new Set());
  const [done, setDone] = useState(false);
  const { pool: proxyPool } = useProxyPool(local && !!session);
  const mounted = useRef(false);
  const working = useRef(false);
  const active = useRef<string | null>(null);
  const started = useRef(false);
  const previewRef = useRef<HTMLDivElement>(null);
  const rows = session?.preview.rows ?? [];
  const selection = importSelection(rows, selected, fileProxies, created);
  const checked = new Set(selection.ids);
  const canConfirm = !failed && (!!pending || selection.ids.length > 0);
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
        if (!ok) { if (mounted.current) setFailed(current => current || "close"); return; }
        active.current = null;
      }
      if (!mounted.current) return;
      if (back) {
        setSession(null);
        setOptions(undefined);
        setSource("menu");
        setPasswordFile(null);
        setFilePassword("");
        setContent("");
        clear();
        setFailed(false);
        setProgress(null);
        setFileProxies(false);
        setAssignProxy(false);
        setAddToPool(false);
        setSavedSeparately(false);
        setCreated(new Set());
      } else {
        onClose();
      }
    } finally {
      working.current = false;
      if (mounted.current) setStep("idle");
    }
  };
  const read = async (kind: "files" | "paste", paths?: string[], password?: string) => {
    if (!local || working.current || (kind === "paste" && !content.trim())) return;
    working.current = true;
    setStep("reading");
    setFailed(false);
    try {
      const captured = await captureOperationResult(
        (work) => perform(kind === "files" ? "import-files" : "import-preview", work, undefined, { skipRefresh: true }),
        async () => {
          const next = kind === "files"
            ? await relayCommands.previewImportFiles(paths, password)
            : await relayCommands.previewImportText(content);
          active.current = next && "sessionId" in next ? next.sessionId : null;
          return next;
        },
      );
      if (!captured.ok || !mounted.current) {
        await release().catch(() => undefined);
        if (mounted.current) setFailed("read");
        return;
      }
      if (captured.value === null) {
        onClose();
      } else if (captured.value && "passwordFile" in captured.value) {
        setPasswordFile(captured.value.passwordFile);
        setFilePassword("");
      } else if (captured.value) {
        setPasswordFile(null);
        setFilePassword("");
        setContent("");
        setSession(captured.value);
        replace(defaultImportIds(captured.value));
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
    return subscribeToEvent(relayCommands.onImportProgress, (event) => {
      if (active.current === event.sessionId) setProgress(event);
    });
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
          (work) => perform("import-confirm", work, undefined, { backgroundRefresh: true, refreshOnError: true }),
          async () => {
            const reply = await relayCommands.confirmImport(session.sessionId, selection.ids, includeInPool,
              selection.useBundleProxies, selection.linkBundleMethods, selection.linkSavedItemIds);
            const expected = new Set(selection.ids);
            if (reply?.sessionId !== session.sessionId || !Array.isArray(reply.results)
              || !reply.results.every(row => (row?.status === "succeeded" || row?.status === "failed") && expected.delete(row.itemId))
              || expected.size) throw new Error("Invalid import confirmation");
            return reply;
          },
        ).finally(finishAccountImportConfirmation);
        if (!captured.ok || !captured.value) { if (mounted.current) setFailed("confirm"); return; }
        const result = captured.value;
        if (result.results.every((item) => item.status === "succeeded")) active.current = null;
        const successes = result.results.filter((item) => item.status === "succeeded");
        completion = {
          result,
          proxyIds: assignProxy ? successes.flatMap((item) => {
            const id = item.account?.account?.id ?? item.accountId;
            return item.created === true && id && selection.localProxy.has(item.itemId) ? [id] : [];
          }) : [],
        };
      }
      if (!mounted.current) return;
      if (completion.proxyIds.length) {
        const ids = completion.proxyIds;
        const { ok, value } = await captureOperationResult(
          work => perform("import-proxy-assign", work, undefined, { backgroundRefresh: true, refreshOnError: true }),
          () => relayCommands.assignAutomaticProxies(ids),
        );
        if (!mounted.current) return;
        if (!ok || value?.unavailable !== 0) {
          setPending({ result: completion.result, proxyIds: ids, ...(ok && value && { unavailable: value.unavailable }) });
          return;
        }
      }
      setPending(null);
      const separate = savedSeparately || (completion.result.unlinkedGroups ?? 0) > 0;
      setSavedSeparately(separate);
      const remaining = importFailures(completion.result, session);
      if (remaining.length) {
        const added = completion.result.results.filter(item => item.status === "succeeded" && item.created)
          .map(item => item.itemId);
        setCreated(previous => new Set([...previous, ...added]));
        setFailures(remaining);
        replace(remaining.map((item) => item.itemId));
      } else if (separate) {
        setFailures([]);
        setDone(true);
      } else {
        onClose();
      }
    } finally {
      working.current = false;
      if (mounted.current) { setStep("idle"); setProgress(null); }
      else await release().catch(() => undefined);
    }
  };
  const chooseSource = (next: "files" | "paste") => {
    if (anchor) focusWithoutTooltip(anchor);
    setSource(next);
    setFailed(false);
    if (next === "files") void read("files");
  };
  if (source === "menu" && anchor?.isConnected) {
    return <TransferMenu anchor={anchor} label={t("accounts.importTitle")} onClose={onClose}>
      <ImportSource menu onSelect={chooseSource} />
    </TransferMenu>;
  }
  const review = !!session && !pending && !failures.length && !done && failed !== "confirm";
  const reviewBlocked = review && !rows.some(isImportable);
  const proxyCount = proxyPool?.total ?? 0;
  const canAssign = proxyCount > 0 && selection.localProxy.size > 0;
  const hasOptions = review && (selection.pool.size > 0 || canAssign || !!session.preview.description);
  const addingAccounts = selection.selected.every(row => !row.existing && !row.restoreNotes && row.authMode !== "api_key");
  const endpoints = selection.useBundleProxies
    ? new Set(selection.selected.flatMap(row => !row.existing && row.bundleProxyEndpoint ? [row.bundleProxyEndpoint] : [])) : null;
  return <Dialog className={`relay-editor-dialog account-transfer-dialog account-import-dialog${review ? " transfer-compact" : ""}`}
    title={t("accounts.importTitle")} dismissible={!busy} restoreFocus="after-paint"
    headerActions={review && <IconButton label={t("accounts.changeImportSource")} icon={<ArrowLeft aria-hidden />}
      disabled={busy} onClick={() => void leave(true)} />}
    onClose={() => void leave()} footer={<>
      {hasOptions && <Button className="transfer-options-button" variant="ghost" icon={<SlidersHorizontal aria-hidden />}
        disabled={busy} aria-expanded={!!options} onClick={() => setOptions(!options)}>{t("accounts.transferOptions")}</Button>}
      {(!review || reviewBlocked || failed === "close") && <Button variant={done || reviewBlocked ? "primary" : "secondary"} disabled={busy} onClick={() => void leave()}>
        {t(done || pending || failures.length || reviewBlocked || failed === "confirm" || failed === "close" ? "common.close" : "common.cancel")}
      </Button>}
      {done || reviewBlocked || failed === "confirm" ? null : session ? <Button variant="primary" aria-live="polite" busy={step === "writing"} disabled={busy || !canConfirm}
        onClick={() => void confirm()}>{pending ? t("accounts.retryProxyAssignment") : selection.linkBundleMethods ? t("accounts.importAndLink")
          : failures.length ? t("accounts.retryFailed")
          : addingAccounts ? t("accounts.addAccounts", { count: importGroups(selection.selected).length })
            : t("accounts.confirmImport", { count: selection.ids.length })}</Button>
        : passwordFile ? <Button variant="primary" disabled={busy || !filePassword} onClick={() => void read("files", [passwordFile], filePassword)}>{t("accounts.preview")}</Button>
        : source === "paste" && <Button variant="primary" disabled={busy || !content.trim()} onClick={() => void read("paste")}>{t("accounts.preview")}</Button>}
    </>}>
    {failed && <FailureNotice message={t(failed === "confirm" ? "accounts.importUnconfirmed" : failed === "close"
      ? "accounts.importCloseFailed" : passwordFile ? "accounts.protectedImportFailed" : "accounts.importCommandFailed")} />}
    {step === "reading" || step === "writing" ? <ImportActivity progress={progress} />
      : failed === "confirm" ? null
      : pending ? <div className="transfer-body">
        <FailureNotice message={pending.unavailable ? t("accounts.proxyAssignmentIncomplete", { count: pending.unavailable })
          : t("accounts.proxyAssignmentPending")} />
        {session && pending.result.results.some(item => item.status === "failed")
          && <ImportFailures failures={importFailures(pending.result, session)} />}
      </div>
      : done ? <div className="transfer-body" role="status">
        <p className="transfer-notice transfer-success"><Check aria-hidden />{t("accounts.importComplete")}</p>
        <p className="transfer-notice">{t("accounts.importMethodsSavedSeparately")}</p>
      </div>
      : failures.length ? <div className="transfer-body">
        <ImportFailures failures={failures} />
        {savedSeparately && <p className="transfer-notice">{t("accounts.importMethodsSavedSeparately")}</p>}
      </div>
      : session ? <div className="transfer-body import-preview" tabIndex={-1} ref={previewRef}>
        <ImportContents rows={rows} checked={checked} busy={busy} onChange={(ids, enabled) => {
          setInScope(ids, enabled);
          if (fileProxies && ids.some(id => selection.fileProxyIds.has(id) && checked.has(id) !== enabled)) {
            setFileProxies(false);
          }
        }} />
        <div className="transfer-slot" inert={!selection.canImportProxies}>
          {selection.canImportProxies && <div className="transfer-file-proxies">
            <TransferOption label={t("accounts.importProxies")}
              hint={t("accounts.importProxiesHint")} revealHint checked={fileProxies} disabled={busy} onChange={setFileProxies}>
              <div className="transfer-endpoints">
                {endpoints && Array.from(endpoints, endpoint => <small key={endpoint}>{t("accounts.importProxyEndpoint", { endpoint })}</small>)}
              </div>
            </TransferOption>
          </div>}
        </div>
        {hasOptions && options !== undefined && <div className="transfer-reveal" hidden={!options} inert={!options}>
          <div className="transfer-settings">
            {(selection.pool.size > 0 || canAssign) && <div className="transfer-options">
              {selection.pool.size > 0 && <TransferOption label={t("accounts.addImportedToPool")} hint={t("accounts.addToPoolHint")}
                checked={addToPool} disabled={busy} onChange={setAddToPool} />}
              {canAssign && <TransferOption label={t("proxies.assignStoredAfterAdd")}
                hint={t("proxies.importAssignmentHint", { total: proxyCount })}
                checked={assignProxy} disabled={busy} onChange={setAssignProxy} />}
            </div>}
            {session.preview.description && <TransferDisclosure label={t("accounts.importPackageDescription")} icon={<FileText aria-hidden />}>
              <MarkdownPreview content={session.preview.description} /></TransferDisclosure>}
          </div>
        </div>}
      </div> : passwordFile ? <form className="transfer-body" onSubmit={event => {
        event.preventDefault(); if (filePassword && !busy) void read("files", [passwordFile], filePassword);
      }}>
        <label className="relay-field"><span>{t("accounts.filePassword")}</span>
          <input type="password" autoFocus autoComplete="off" maxLength={1024} value={filePassword}
            onChange={event => { setFilePassword(event.currentTarget.value); setFailed(false); }} /></label>
        <Button variant="ghost" type="button" onClick={() => void leave(true)}>{t("accounts.changeImportSource")}</Button>
      </form> : source === "paste" ? <ImportPaste content={content} onContent={setContent} />
      : <div className="transfer-source-actions" data-import-file-target><ImportSource onSelect={chooseSource} /></div>}
  </Dialog>;
}
