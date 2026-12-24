import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import { ControlError, createControlReadGate, observeControl } from "@/api/control";
import { changeFailure, readFailure } from "@/features/changeFailure";
import { useWorkspaceFeedback, WorkspaceFailure, WorkspaceReadFailure } from "@/features/app/WorkspaceFeedback";
import { redirectOnOwnerUnauthorized } from "@/api/owner/ownerNavigation";
import { OwnerConfirmationCancelled, ownerConfirmationMessage } from "@/api/owner/ownerSession";
import { changeWorker, readWorkers, type Change, type WorkerNode } from "@/api/owner/workers";
import { CopyButton } from "@/components/CopyButton";
import { ActionConfirmationDialog } from "@/components/ActionConfirmationDialog";
import { Dialog } from "@/components/Dialog";
import { Plus } from "@/components/Icons";
import { WorkspacePending } from "@/components/WorkspacePending";
import { OverviewHeading } from "@/features/overview/OverviewScreen";
import { useLocale } from "@/i18n/LocaleProvider";
import { FailureNotice } from "@shared/ui/FailureNotice";
import type { MessageKey } from "@/i18n/types";
import { WorkerCard } from "./WorkerCard";
import "./worker-servers.css";

type View = Awaited<ReturnType<typeof readWorkers>>;
type Editor = { kind: "add" } | { kind: "rename" | "remove"; node: WorkerNode }
  | { kind: "command"; command: string; id: string };

export default function WorkerServers({ csrf, navigation }: { csrf: string; navigation: ReactNode }) {
  const { t } = useLocale();
  const { success } = useWorkspaceFeedback();
  const root = useRef<HTMLDivElement>(null);
  const focusTab = useCallback(() => {
    root.current?.querySelector<HTMLButtonElement>(".owner-overview-tabs button[aria-pressed=true]")?.focus({ preventScroll: true });
  }, []);
  const [view, setView] = useState<View>();
  const [readError, setReadError] = useState<MessageKey>();
  const failed = !!readError;
  const acknowledged = useRef(false);
  const [error, setError] = useState<MessageKey>();
  const [editor, edit] = useState<Editor>();
  const [revision, refresh] = useState(0);
  const [saving, setSaving] = useState<Change>();
  const [gate] = useState(() => createControlReadGate(() => refresh(n => n + 1)));
  const busy = !!saving;
  const node = editor && "node" in editor ? editor.node : undefined;
  const stale = !!node && view?.rows.find(row => row.id === node.id)?.revision !== node.revision;
  const ticket = editor?.kind === "command" ? editor : undefined;
  const open = (next: Editor) => { setError(undefined); edit(next); };
  const close = () => { edit(undefined); setError(undefined); };
  const cannotAdd = busy || failed || (view?.rows.length ?? 0) >= 32;
  useEffect(() => observeControl(readWorkers, v => {
    setSaving(undefined);
    setView(v); setReadError(undefined); acknowledged.current = false;
    if (ticket && v.rows.some(row => row.id === ticket.id && !row.pending)) close();
  }, e => {
    if (!redirectOnOwnerUnauthorized(e)) {
      setSaving(undefined); setReadError(acknowledged.current ? "change.stale" : readFailure(e));
    }
  }, { pollMs: 4000, gate }), [gate, revision, ticket]);
  useEffect(() => {
    if (!ticket) return;
    const timer = window.setTimeout(close, 300_000);
    return () => clearTimeout(timer);
  }, [ticket]);
  async function change(action: Change) {
    if (busy || stale || failed || !gate.startWrite()) return;
    setSaving(action); setError(undefined);
    try {
      const result = await changeWorker(csrf, action);
      acknowledged.current = true;
      if (result.command) edit({ kind: "command", ...result });
      else { close(); success(t("feedback.saved")); }
    } catch (e) {
      setSaving(undefined);
      if (!(e instanceof OwnerConfirmationCancelled) && !redirectOnOwnerUnauthorized(e))
        setError(ownerConfirmationMessage(e) ?? (e instanceof ControlError && e.code === "worker_changed"
          ? "workers.changed" : changeFailure(e, "workers.failed")));
    } finally {
      // A second toggle must use the revision returned by the fresh read.
      gate.refresh();
      gate.finishWrite();
    }
  }
  if (!view && !failed) return <WorkspacePending />;
  const message = error ?? (stale ? "workers.changed" : editor ? readError : undefined);
  const feedback = message && <FailureNotice message={t(message)} />;
  const title = ticket ? t("workers.install") : editor?.kind === "rename" ? t("workers.rename") : t("workers.add");
  return <div className="hosted-overview owner-overview" ref={root}>
    <OverviewHeading id="owner-overview-title">
      {navigation}
      {view?.secure && <button className="relay-button primary worker-add" type="button" aria-haspopup="dialog"
        aria-label={t("workers.add")} aria-disabled={cannotAdd} onClick={() => { if (!cannotAdd) open({ kind: "add" }); }}>
        <Plus aria-hidden="true" /><span>{t("common.add")}</span>
      </button>}
    </OverviewHeading>
    <section className="worker-servers" aria-label={t("workers.title")}>
      {view && !view.secure && <p className="form-note">{t("workers.https")}</p>}
      {!editor && readError && view && <WorkspaceReadFailure message={t(readError)} retry={() => gate.refresh()} />}
      {!view && readError && <FailureNotice message={t(readError)}><button className="relay-button" type="button"
        onClick={() => gate.refresh()}>{t("common.retry")}</button></FailureNotice>}
      {!editor && message && <WorkspaceFailure message={t(message)} />}
      {view && <div className="owner-resource-grid">
        <WorkerCard primary={view.primary} />
        {view.rows.map(row => <WorkerCard node={row} key={row.id} busy={busy} failed={failed}
          toggling={(saving?.action === "pause" || saving?.action === "resume") && saving.node.id === row.id}
          change={change} rename={() => open({ kind: "rename", node: row })}
          remove={() => open({ kind: "remove", node: row })}
          canUpdate={!!view.build && !!row.build && view.build !== row.build && !row.updating} />)}
      </div>}
    </section>
    {editor?.kind === "remove" ? <ActionConfirmationDialog title={t("workers.remove")} subject={editor.node.label}
      consequence={t("workers.removeNote")} confirmLabel={t("workers.remove")} destructive busy={busy}
      blocked={failed || stale} close={close} focusFallback={focusTab} confirm={() => void change({ action: "remove", node: editor.node })}>
      {feedback}
    </ActionConfirmationDialog> : editor && view && <Dialog className="worker-editor" title={title}
      dismissible={!busy || !!ticket} onClose={close} closeOnBackdrop={!ticket} focusFallback={focusTab}>
      {ticket ? <>
        <p>{t(view?.build ? "workers.command" : "workers.manual")}</p>
        <CopyButton text={ticket.command} label={t("workers.copy")} primary />
      </> : <form className="owner-setup-form" onSubmit={event => {
        event.preventDefault();
        const label = String(new FormData(event.currentTarget).get("label")).trim();
        void change(node ? { action: "rename", node, label } : { action: "add", label });
      }}>
        <label>{t("workers.name")}<input data-initial-focus name="label" required maxLength={48} defaultValue={node?.label}
          disabled={busy} autoComplete="off" pattern=".*\S.*" /></label>
        {!node && <p>{t("workers.trust")}</p>}
        <button type="submit" disabled={node ? busy || failed || stale : cannotAdd}
          className="relay-button primary">{t(node ? "common.save" : "workers.create")}</button>
      </form>}
      {feedback}
    </Dialog>}
  </div>;
}
