import { useEffect, useRef, useState } from "react";
import { ControlError, isUuid } from "@/api/control";
import { changeFailure, readFailure } from "@/features/changeFailure";
import { ControlFailureDetails } from "@/features/ControlFailureDetails";
import { FailureNotice } from "@shared/ui/FailureNotice";
import { issueKey, readKeyModels, readKeys, revokeKey, saveKeyBudget, saveKeyModels, setKeyPaused, type OwnKey } from "@/api/customer/keys";
import { CopyValueButton } from "@/components/CopyButton";
import { KeyRound, Models, Pause, Play, Plus, RefreshCw, Trash, Wallet } from "@/components/Icons";
import { WorkspaceEmpty } from "@/components/WorkspaceEmpty";
import { useLocale } from "@/i18n/LocaleProvider";
import type { MessageKey } from "@/i18n/types";
import { hostedApiBase } from "@/installation";
import { KeyBudgetEditor } from "./KeyBudget";
import { KeyDisclosure } from "./KeyDisclosure";
import { KeyEditor } from "./KeyEditor";
import { focusKey, KeyConfirmation, KeyList, type KeyIntent, type KeyListRow } from "./KeyList";
import { KeyPanel } from "./KeyPanel";
import { KeysGuideLink } from "./KeysGuideLink";
import "./keys.css";
import { WorkspacePending } from "@/components/WorkspacePending";
import { rememberRead, useWorkspaceReads } from "../app/WorkspaceReads";
import { WorkspaceTitle } from "../app/WorkspaceTitle";
import { WorkspaceFailure, useWorkspaceFeedback } from "../app/WorkspaceFeedback";

type Intent = { kind: KeyIntent | "models" | "budget"; key: OwnKey };
type KeyProblem = { title: MessageKey; name: string };
function pendingOperation(storage: string) {
  try { const id = sessionStorage.getItem(storage); return isUuid(id) ? id : null; } catch { return null; }
}

export function OwnKeys({ csrf, workspace, paused, apiEnabled, onRefresh, createRequested, onCreateHandled, onKeysChanged }: {
  csrf: string; workspace: string; paused: boolean; apiEnabled: boolean; onRefresh: () => void;
  createRequested: boolean; onCreateHandled: () => void; onKeysChanged: () => void;
}) {
  const { t } = useLocale();
  const { success } = useWorkspaceFeedback();
  const storage = "relay.pendingKey." + workspace;
  const op = useRef(pendingOperation(storage));
  const locked = useRef(false);
  const [busy, setBusy] = useState(false);
  const [refreshing, setRefreshing] = useState(false);
  const [retry, setRetry] = useState(0);
  const reads = useWorkspaceReads();
  const [currentPage, setPage] = useState<Awaited<ReturnType<typeof readKeys>>>();
  const page = currentPage ?? reads?.get("key-list") as typeof currentPage;
  const [fault, setFault] = useState<{ key: MessageKey; cause: ControlError | undefined; task: KeyProblem | undefined }>();
  const error = fault?.key;
  function setError(key: MessageKey | null, cause?: unknown, task?: KeyProblem) {
    setFault(key ? { key, cause: cause instanceof ControlError ? cause : undefined, task } : undefined);
  }
  const [recovered, setRecovered] = useState<string | null>(null);
  const [secret, setSecret] = useState<{ value: string; target: string | null } | null>(null);
  const [intent, setIntent] = useState<Intent | null>(null);
  const [selected, setSelected] = useState<string | null>(null);
  const selectedOp = currentPage?.keys.find(item => item.id === selected)?.operation_id;
  const generation = useRef(0);
  const hidden = useRef(false);
  const [creating, setCreating] = useState(false);
  const [modelChoices, setModelChoices] = useState<string[]>();
  const [modelReadFailed, setModelReadFailed] = useState<MessageKey>();
  const [modelAttempt, setModelAttempt] = useState(0);
  const createButton = useRef<HTMLButtonElement>(null);
  const focusAfter = useRef<"create" | number | null>(null);
  const canIssue = !paused && apiEnabled;
  useEffect(() => {
    if (!createRequested || (!currentPage && !error)) return;
    onCreateHandled();
    if (!currentPage || !canIssue || busy || secret || intent || op.current) return;
    setError(null);
    setCreating(true);
  }, [createRequested, currentPage, error, onCreateHandled, canIssue, busy, secret, intent]);
  const remember = (id: string | null) => {
    op.current = id;
    try { if (id) sessionStorage.setItem(storage,id); else sessionStorage.removeItem(storage); } catch { /* In-memory recovery still works. */ }
  };
  function recoverIssue(key: OwnKey) {
    remember(null);
    setRecovered(key.status === "revoked" ? null : key.id);
    onKeysChanged();
  }
  function failure(e: unknown, fallback: MessageKey = readFailure(e)) {
    if (e instanceof ControlError && e.status === 401) { setSecret(null); location.replace("/login"); return; }
    const apiDisabled = e instanceof ControlError && e.code === "customer_api_disabled";
    if (apiDisabled || fallback === "keys.notConfirmed") {
      setCreating(false); setIntent(null);
      if (apiDisabled) onRefresh();
    }
    if (!apiDisabled && (fallback === "keys.changeUnknown" || fallback === "change.invalidReply" || fallback === "change.timeout")) {
      // The write may have succeeded. Do not offer actions on a stale key.
      setIntent(null); setSelected(null); setPage(undefined);
    }
    // A later read failure cannot change what was already acknowledged.
    if (fallback === "keys.issuedRefreshFailed" || fallback === "keys.removedRefreshFailed" || fallback === "keys.notConfirmed") {
      setError(fallback, e);
      return;
    }
    setError(apiDisabled ? "keys.apiPaused"
      : e instanceof ControlError && e.code === "service_paused" ? "customer.maintenance"
      : e instanceof ControlError && e.code === "invalid_key_request" ? "keys.invalidRequest"
      : e instanceof ControlError && e.code === "invalid_key_models" ? "keys.invalidModels"
      : e instanceof ControlError && e.code === "key_issue_limit" ? "keys.issueLimit"
      : e instanceof ControlError && e.status === 429 ? "keys.rateLimit" : fallback, e);
  }
  useEffect(() => {
    const c = new AbortController();
    let active = true;
    const version = generation.current;
    const clearSecret = () => { hidden.current = true; setSecret(null); };
    const resume = () => { hidden.current = false; };
    window.addEventListener("pagehide", clearSecret);
    window.addEventListener("pageshow", resume);
    // Recovery is a read. A reload must never repeat issuance or redisplay a secret.
    const saved = op.current;
    void Promise.all([readKeys(undefined,c.signal), saved ? readKeys({operation_id:saved},c.signal) : null]).then(([p, found]) => {
      if (!active || generation.current !== version) return;
      rememberRead(reads, "key-list", p); setPage(p); setError(null);
      if (found?.keys[0]) recoverIssue(found.keys[0]);
      else if (saved) setError("keys.notConfirmed");
    }).catch(e => { if (active && generation.current === version) {
      reads?.delete("key-list");
      if (refreshing && fault?.task && !(e instanceof ControlError && e.status === 401)) {
        setIntent(null); setSelected(null); setPage(undefined);
        setError("keys.refreshFailed", fault.cause, fault.task);
      } else failure(e, saved ? "keys.notConfirmed" : readFailure(e));
    } }).finally(() => { if (active) setRefreshing(false); });
    return () => {
      active = false; c.abort();
      window.removeEventListener("pagehide", clearSecret);
      window.removeEventListener("pageshow", resume);
    };
  }, [workspace,retry,reads]);
  function replaceKey(updated: OwnKey) {
    setPage(current => current && { ...current, keys: current.keys.map(item => item.id === updated.id ? updated : item) });
  }
  useEffect(() => {
    if (!selectedOp || busy || intent || creating || secret) return;
    const controller = new AbortController();
    const version = generation.current;
    let loading = false;
    const refresh = async () => {
      if (loading || document.hidden || locked.current) return;
      loading = true;
      try {
        const result = await readKeys({ operation_id: selectedOp }, controller.signal);
        const updated = result.keys[0];
        if (!controller.signal.aborted && generation.current === version && updated?.id === selected) {
          if (updated.status === "revoked") await act(() => removeFromList(updated.id));
          else replaceKey(updated);
        }
      } catch (e) {
        if (!controller.signal.aborted && generation.current === version) failure(e);
      } finally { loading = false; }
    };
    void refresh();
    const timer = window.setInterval(refresh, 30000);
    window.addEventListener("focus", refresh);
    return () => { controller.abort(); clearInterval(timer); window.removeEventListener("focus", refresh); };
  }, [selectedOp, selected, busy, intent, creating, secret]);
  const editModels = creating || intent?.kind === "models";
  useEffect(() => {
    if (!editModels) return;
    const controller = new AbortController();
    setModelReadFailed(undefined);
    void readKeyModels(controller.signal).then(choices => {
      if (!controller.signal.aborted) setModelChoices(choices);
    }).catch(e => {
      if (controller.signal.aborted) return;
      if (e instanceof ControlError && e.status === 401) { failure(e); return; }
      setModelReadFailed(readFailure(e));
    });
    return () => controller.abort();
  }, [editModels, modelAttempt, workspace]);
  useEffect(() => {
    if (!canIssue) setCreating(false);
    if (paused && intent?.kind !== "revoke" || !canIssue && intent?.kind === "reissue") setIntent(null);
  }, [canIssue, paused, intent?.kind]);
  useEffect(() => {
    if (focusAfter.current === null || busy || creating || secret) return;
    const target = focusAfter.current;
    focusAfter.current = null;
    const neighbor = target !== "create" && (currentPage?.keys[target] ?? currentPage?.keys.at(-1));
    if (neighbor) focusKey(neighbor.id);
    else createButton.current?.focus();
  }, [busy, creating, secret, currentPage]);

  function closeCreate() {
    focusAfter.current = "create";
    setError(null);
    setCreating(false);
  }

  async function act(fn: () => Promise<void>, write = false) {
    if (locked.current) return;
    generation.current++;
    reads?.delete("key-list");
    locked.current = true; setBusy(true); setError(null);
    try { await fn(); }
    catch (e) { failure(e, write ? changeFailure(e, "keys.changeUnknown") : readFailure(e)); }
    finally { locked.current = false; setBusy(false); }
  }
  async function conflict(key: OwnKey, refusal: ControlError, title: MessageKey) {
    setIntent(null);
    const task = { title, name: key.name };
    try {
      setPage(await readKeys());
      setError(refusal.status === 404 ? "keys.missing" : "keys.stateChanged", refusal, task);
      focusKey(key.id, true);
    } catch (e) {
      if (e instanceof ControlError && e.status === 401) { failure(e); return; }
      // Drop the stale actions, not the original reason the write was refused.
      setPage(undefined); setSelected(null);
      setError(refusal.status === 404 ? "keys.staleMissing"
        : title === "keys.pauseFailed" ? "keys.stalePause" : "keys.staleConflict", refusal, task);
    }
  }
  async function issue(label: string, original: OwnKey | null, expires: string | null = null,
    models: string[] | null = null, limit: string | null = null) {
    const id = op.current ?? crypto.randomUUID();
    remember(id); setRecovered(null);
    let result: Awaited<ReturnType<typeof issueKey>>;
    try {
      result = await issueKey(csrf,id,label,original,expires,models,limit);
    } catch (e) {
      if (original && e instanceof ControlError && (e.code === "key_conflict" || e.status === 404)) {
        remember(null); setSelected(null);
        return conflict(original, e, "keys.reissueFailed");
      }
      if (e instanceof ControlError && ([400,401,403,404,429].includes(e.status)
        || e.code === "key_conflict" || e.code === "service_paused" || e.code === "customer_api_disabled")) {
        remember(null); throw e;
      }
      let found: Awaited<ReturnType<typeof readKeys>>;
      try { found = await readKeys({operation_id:id}); }
      catch (error) { failure(error, "keys.notConfirmed"); return; }
      const key = found.keys[0];
      if (!key || (original && key.id !== original.id)) { failure(e, "keys.notConfirmed"); return; }
      result = { key, secret: null };
    }
    setIntent(null); setCreating(false);
    if (hidden.current || !result.secret) recoverIssue(result.key);
    else {
      remember(null); onKeysChanged();
      setSecret({ value: result.secret, target: original?.id ?? null });
    }
    if (original) {
      if (result.key.status === "revoked") await removeFromList(result.key.id);
      else replaceKey(result.key);
      return;
    }
    setSelected(null);
    if (result.key.status !== "revoked") {
      setPage(current => current && { ...current, keys: [result.key, ...current.keys.filter(k => k.id !== result.key.id)] });
    }
    if (!result.secret) focusAfter.current = "create";
    try { setPage(await readKeys()); }
    catch (error) { failure(error, "keys.issuedRefreshFailed"); }
  }
  async function removeFromList(id: string) {
    if (!page) return;
    const index = page.keys.findIndex(key => key.id === id);
    if (index < 0) return;
    const keys = page.keys.filter(key => key.id !== id);
    focusAfter.current = index;
    setIntent(null); setSelected(null);
    setRecovered(current => current === id ? null : current);
    setPage({ keys, next: page.next });
    onKeysChanged();
    // Preserve already loaded pages. Even a removed boundary is a valid cursor.
    if (!keys.length && page.next) {
      try { setPage(await readKeys({ before: page.next })); }
      catch (error) { failure(error, "keys.removedRefreshFailed"); }
    }
  }
  async function removeKey(key: OwnKey) {
    try { await revokeKey(csrf, key.id); }
    catch (cause) {
      if (cause instanceof ControlError && cause.status < 500 && cause.status !== 404) throw cause;
      const task = { title: "keys.removalUnknown", name: key.name } as const;
      // Neither a lost reply nor an acknowledgement for another key proves deletion.
      let current: OwnKey | undefined;
      try { current = (await readKeys({ operation_id: key.operation_id })).keys[0]; }
      catch (check) {
        if (check instanceof ControlError && check.status === 401) throw check;
      }
      if (!current || current.id !== key.id) {
        setIntent(null); setSelected(null); setPage(undefined);
        setError("keys.checkRemoval", cause, task);
        return;
      }
      if (current.status !== "revoked") {
        replaceKey(current);
        if (current.status !== key.status) setIntent(null);
        setError("keys.stillListed", cause, task);
        return;
      }
    }
    await removeFromList(key.id);
  }
  async function updatePolicy(key: OwnKey, mutation: () => Promise<OwnKey>) {
    try {
      replaceKey(await mutation());
      onKeysChanged();
      setIntent(null);
      success(t("feedback.saved"));
    } catch (e) {
      if (e instanceof ControlError && e.code === "invalid_key_models") setModelAttempt(n => n+1);
      if (!(e instanceof ControlError && (e.code === "key_conflict" || e.status === 404))) throw e;
      await conflict(key, e, intent?.kind === "budget" ? "keys.limitFailed" : "keys.modelsFailed");
    }
  }
  async function changePause(key: OwnKey) {
    try {
      replaceKey(await setKeyPaused(csrf, key.id, key.status === "active"));
      onKeysChanged();
      success(t("feedback.saved"));
    } catch (e) {
      if (!(e instanceof ControlError && (e.code === "key_conflict" || e.status === 404))) throw e;
      await conflict(key, e, key.status === "active" ? "keys.pauseFailed" : "keys.resumeFailed");
    }
  }
  const disabled = busy || refreshing || !currentPage || !!secret;
  const modelFeedback = modelReadFailed && <FailureNotice message={t(modelReadFailed)}>
    <button type="button" className="text-button" onClick={() => setModelAttempt(n => n+1)}>{t("common.retry")}</button>
  </FailureNotice>;
  const modal = creating || intent?.kind === "models" || intent?.kind === "budget";
  function refreshKeys() {
    if (busy || refreshing) return;
    setRefreshing(true);
    setRetry(n => n + 1);
  }
  const canRefresh = !modal && error !== "keys.invalidRequest";
  const title = fault?.task && t(fault.task.title);
  const problem = error && (error !== "keys.apiPaused" || apiEnabled) && (
    !modal && page && !secret ? <WorkspaceFailure brief={title} cause={fault.cause}
      message={t(error, fault.task && { name: fault.task.name })}
      copyMessage={fault.task && t(error, { name: "…" })} keep={error === "keys.notConfirmed" ? "check" : undefined}
      action={canRefresh && !busy && !refreshing ? { label: t("keys.refresh"), run: refreshKeys } : undefined} />
    : <FailureNotice title={title} message={t(error, fault.task && { name: fault.task.name })}
        details={<ControlFailureDetails error={fault.cause} />}>
        {canRefresh && <button type="button" className="button primary-button" disabled={busy}
          aria-disabled={refreshing} aria-busy={refreshing} onClick={refreshKeys}>
          {t(refreshing ? "common.loading" : "keys.refresh")}</button>}
      </FailureNotice>);
  const closeEditor = () => { setIntent(null); setError(null); };
  const disclosure = secret && <KeyDisclosure secret={secret.value} reissued={!!secret.target} onDone={() => {
    if (secret.target) focusKey(secret.target, true);
    else focusAfter.current = "create";
    setSecret(null);
  }} />;
  const rows: KeyListRow[] = (page?.keys ?? []).map(key => {
    const live = key.status === "active" || key.status === "paused";
    const open = (kind: Intent["kind"]) => () => { setError(null); setIntent({ kind, key }); };
    const editModels = !paused && live ? open("models") : undefined;
    const editBudget = !paused && live && key.budget ? open("budget") : undefined;
    return {
      key, disabled, editModels, editBudget,
      actions: !live ? [] : [
        ...(editModels ? [{ label: t("keys.modelAccess"), icon: <Models />, disabled, dialog: true, run: editModels }] : []),
        ...(editBudget ? [{ label: t(key.budget?.monthly_limit_micro_usd ? "keys.editLimit" : "keys.addLimit"),
          icon: <Wallet />, disabled, dialog: true, run: editBudget }] : []),
        ...(canIssue ? [{ label: t("keys.reissue"), icon: <RefreshCw />, disabled, run: open("reissue") }] : []),
        { label: t(key.status === "paused" ? "keys.resume" : "keys.pause"),
          icon: key.status === "paused" ? <Play /> : <Pause />,
          disabled: disabled || (paused && key.status === "paused"),
          run: () => { setIntent(null); void act(() => changePause(key), true); } },
        { label: t("keys.delete"), icon: <Trash />, danger: true, disabled, run: open("revoke") },
      ],
      detail: secret?.target === key.id ? disclosure :
        live && intent?.key.id === key.id && (intent.kind === "reissue" || intent.kind === "revoke") &&
        <KeyConfirmation key={intent.kind} source={key} kind={intent.kind} busy={disabled}
          onCancel={restore => { setIntent(null); if (restore) focusKey(key.id, true); }} onConfirm={() => void act(async () => {
            if (intent.kind === "reissue") await issue(key.name, key);
            else await removeKey(key);
          }, intent.kind === "revoke")} />,
    };
  });
  const current = rows.find(row => row.key.id === selected);
  const select = (id: string | null) => { setIntent(null); setSelected(id); };
  return <section className="api-keys-page" aria-label={t("nav.keys")}>
    <header className="page-heading customer-page-heading"><WorkspaceTitle>{t("nav.keys")}</WorkspaceTitle></header>
    <div className="own-keys">
    <header className="own-keys-heading">
      <div className="key-address"><span>{t("keys.baseUrl")}</span>
        <CopyValueButton text={hostedApiBase()} label={t("landing.copyApiAddress")} />
      </div>
      <KeysGuideLink />
      {canIssue && <button ref={createButton} className="button primary-button" type="button"
        disabled={disabled} aria-haspopup="dialog" onClick={() => { closeEditor(); setCreating(true); }}>
        <Plus />{t("keys.createKey")}</button>}
    </header>
    {!paused && !apiEnabled && <p role="status">{t("keys.apiPaused")}</p>}
    {!secret?.target && disclosure}
    {canIssue && creating && <KeyEditor mode="create" disabled={disabled} modelChoices={modelChoices}
      modelFeedback={modelFeedback} error={problem} onCancel={closeCreate}
      onSave={draft => void act(() => issue(draft.name, null, draft.expires, draft.allowedModels, draft.limit))} />}
    {intent?.kind === "models" && !paused && <KeyEditor mode="models" disabled={disabled}
      initial={{ name: intent.key.name, allowedModels: intent.key.allowed_models }} modelChoices={modelChoices}
      modelFeedback={modelFeedback} error={problem} onCancel={closeEditor}
      onSave={draft => void act(() => updatePolicy(intent.key, () => saveKeyModels(csrf, intent.key, draft.allowedModels)), true)} />}
    {intent?.kind === "budget" && intent.key.budget && !paused && <KeyBudgetEditor disabled={disabled}
      budget={intent.key.budget} name={intent.key.name} error={problem} onCancel={closeEditor}
      onSave={amount => void act(() => updatePolicy(intent.key, () => saveKeyBudget(csrf, intent.key, amount)), true)} />}
    {recovered && <p role="status">{t("keys.issueRecovered")}</p>}
    {!modal && problem}
    {!page && !error && <WorkspacePending />}
    {page && !page.keys.length && !page.next && <WorkspaceEmpty icon={KeyRound} title={t("keys.empty")} />}
    {current ? <KeyPanel rows={rows} row={current} select={select} /> : rows.length > 0 && <KeyList rows={rows} select={select} />}
    {page?.next && <button type="button" className="button" disabled={disabled} onClick={() => void act(async () => {
      const more = await readKeys({before:page.next!}); setPage({keys:[...page.keys,...more.keys],next:more.next});
    })}>{t("pagination.nextPage")}</button>}
    </div>
  </section>;
}
