import { useEffect, useRef, useState } from "react";
import { ControlError, readControlOnce } from "@/api/control";
import { cancelPublication } from "@/api/models/publications";
import { changeNotice, noticeFields, ownerNotices, type OwnerNotice } from "@/api/notices";
import type { readOwnerOverview } from "@/api/owner/ownerSession";
import { Dialog } from "@/components/Dialog";
import { Bell, Plus } from "@/components/Icons";
import { WorkspaceEmpty } from "@/components/WorkspaceEmpty";
import { WorkspacePending } from "@/components/WorkspacePending";
import { ownerPoolModelsPath } from "@/features/app/routes";
import { rememberRead, useWorkspaceReads } from "@/features/app/WorkspaceReads";
import { WorkspaceTitle } from "@/features/app/WorkspaceTitle";
import { EntryContent } from "@/features/notifications/InboxEntry";
import { refreshAtPublication } from "@/features/models/publicationTime";
import { useLocale } from "@/i18n/LocaleProvider";
import { FailureNotice } from "@shared/ui/FailureNotice";
import { useWorkspaceFeedback, WorkspaceFailure } from "@/features/app/WorkspaceFeedback";
import { readFailure } from "@/features/changeFailure";
import { ControlFailureDetails } from "@/features/ControlFailureDetails";
import type { MessageKey } from "@/i18n/types";
import { NoticeFields } from "./NoticeFields";
import { NoticeList, type NoticeAction, type NoticeFilter } from "./NoticeList";
import "./owner-notifications.css";

type Session = Awaited<ReturnType<typeof readOwnerOverview>>;
type Intent = { action: Exclude<NoticeAction, "duplicate" | "reschedule">; notice: OwnerNotice; operation: string };
const confirmations = {
  publish: ["ownerNotices.publishQuestion", "ownerNotices.confirmPublish"],
  discard: ["ownerNotices.deleteQuestion", "ownerNotices.delete"],
  retract: ["ownerNotices.retractQuestion", "ownerNotices.delete"],
  cancel: ["ownerNotices.cancelQuestion", "ownerNotices.cancelPlan"],
} as const;

export function ServiceNotices({ session }: { session: Session }) {
  const canPublish = session.mode === "qualification";
  const { t } = useLocale();
  const { success } = useWorkspaceFeedback();
  const reads = useWorkspaceReads();
  const [currentRows, setRows] = useState<OwnerNotice[]>();
  const rows = currentRows ?? reads?.get("notice-list") as OwnerNotice[] | undefined;
  const [reload, setReload] = useState(0);
  const [readFailed, setReadFailed] = useState<{ cause: unknown }>();
  const confirmed = useRef(false);
  const [filter, setFilter] = useState<NoticeFilter>("all");
  const [search, setSearch] = useState("");
  const [intent, setIntent] = useState<Intent>();
  const [fault, setFault] = useState<MessageKey>();
  const [busy, setBusy] = useState(false);
  const flight = useRef(false);
  const create = useRef<HTMLButtonElement>(null);
  const uncertain = fault === "ownerNotices.actionFailed";
  const editing = intent?.action === "save" || intent?.action === "amend";

  useEffect(() => readControlOnce(ownerNotices, current => {
    rememberRead(reads, "notice-list", current);
    confirmed.current = false;
    setReadFailed(undefined);
    setRows(current);
  }, error => {
    reads?.delete("notice-list");
    setRows(undefined);
    if (error instanceof ControlError && error.status === 401) location.replace("/admin/login");
    else setReadFailed({ cause: error });
  }), [reload, reads]);

  useEffect(() => {
    if (intent || !currentRows?.some(n => n.pendingPlan)) return;
    const reloadPlans = () => setReload(n => n + 1);
    const stop = refreshAtPublication(currentRows.flatMap(n =>
      n.pendingPlan && n.modelChange ? [n.modelChange.effective_at_s] : []), reloadPlans);
    window.addEventListener("focus", reloadPlans);
    return () => { stop?.(); window.removeEventListener("focus", reloadPlans); };
  }, [intent, currentRows]);

  const refresh = () => { setRows(undefined); setReadFailed(undefined); setReload(n => n + 1); };
  function close(check = uncertain) {
    setIntent(undefined);
    setFault(undefined);
    if (check) refresh();
    if (editing || check) requestAnimationFrame(() => {
      const row = document.getElementById(`notice-${intent?.notice.id}`);
      (row && !row.closest("[inert]") ? row : create.current)?.focus({ preventScroll: true });
    });
  }
  function begin(action: NoticeAction, item?: OwnerNotice) {
    if (action === "reschedule") {
      if (item?.pendingPlan && item.modelChange?.action === "price")
        location.assign(`${ownerPoolModelsPath}&model=${encodeURIComponent(item.modelChange.model)}`);
      return;
    }
    const notice = item && action !== "duplicate" ? item : {
      id: crypto.randomUUID(), revision: 0, title: item?.title ?? "", message: item?.message ?? "",
      publishedAt: null, recipients: null,
    };
    setFault(undefined);
    setIntent({ action: action === "duplicate" ? "save" : action, notice, operation: crypto.randomUUID() });
  }

  async function mutate() {
    if (!intent || flight.current || intent.action === "preview") return;
    const { action, notice, operation } = intent;
    const { pendingPlan, modelChange, id, revision } = notice;
    flight.current = true;
    setBusy(true);
    setFault(undefined);
    try {
      if (action === "cancel") {
        if (!pendingPlan || !modelChange) return;
        await cancelPublication(session.csrf, operation, modelChange.model, pendingPlan);
      } else {
        const fields = noticeFields(notice.title, notice.message);
        if (!fields) return;
        await changeNotice(id, session.csrf, {
          operation_id: operation, expected_revision: revision,
          command: action === "save" || action === "amend" ? { action, ...fields } : { action },
        });
        if (editing || action === "publish") {
          setSearch("");
          if (filter !== "all") setFilter(action === "save" ? "drafts" : "sent");
        }
      }
      confirmed.current = true;
      success(t("feedback.saved"));
      close(true);
    } catch (error) {
      const code = error instanceof ControlError ? error.code : undefined;
      if (error instanceof ControlError && error.status === 401) location.replace("/admin/login");
      else if (code === "notice_changed" || code === "model_publication_changed" || code === "model_publication_due") {
        close(true);
        setFault("ownerNotices.changed");
      } else if (code === "notice_no_audience" || code === "notice_capacity" || code === "invalid_notice") {
        setIntent({ ...intent, operation: crypto.randomUUID() });
        setFault(code === "notice_no_audience" ? "ownerNotices.noAudience"
          : code === "notice_capacity" ? "ownerNotices.capacity" : "ownerNotices.invalid");
      } else setFault("ownerNotices.actionFailed");
    } finally { setBusy(false); flight.current = false; }
  }

  const error = fault && <FailureNotice message={t(fault)} />;
  const confirm = intent && intent.action !== "preview" && intent.action !== "save" && intent.action !== "amend"
    ? confirmations[intent.action] : undefined;
  return <>
    <header className="relay-page-header relay-workspace-header">
      <WorkspaceTitle>{t("shell.notifications")}</WorkspaceTitle>
      <div className="relay-page-actions">
        {!editing && <button ref={create} type="button" className="relay-button primary" onClick={() => begin("save")}>
          <Plus />{t("ownerNotices.create")}</button>}
      </div>
    </header>
    <section className="entry-owner-notices" aria-label={t("shell.notifications")}>
      {intent && editing ? <form className="owner-notice-editor owner-notices-surface"
        aria-label={t(intent.action === "amend" ? "ownerNotices.correct" : "ownerNotices.editor")}
        onSubmit={event => { event.preventDefault(); void mutate(); }}>
        <h2>{t(intent.action === "amend" ? "ownerNotices.correct" : "ownerNotices.editor")}</h2>
        {intent.action === "amend" && <p>{t("ownerNotices.correctHint")}</p>}
        <NoticeFields title={intent.notice.title} message={intent.notice.message} disabled={busy || uncertain} onChange={fields => {
          setFault(undefined);
          setIntent({ ...intent, notice: { ...intent.notice, ...fields } });
        }} />
        {error}
        <div className="owner-notice-actions">
          <button type="button" className="relay-button" disabled={busy} onClick={() => close()}>{t("common.cancel")}</button>
          <button type="submit" className="relay-button primary" disabled={busy || !noticeFields(intent.notice.title, intent.notice.message)}>
            {t(uncertain ? "common.retry" : intent.action === "amend" ? "ownerNotices.apply" : "ownerNotices.saveDraft")}</button>
        </div>
      </form> : <>
        {!intent && fault && <WorkspaceFailure message={t(fault)} />}
        {readFailed && <FailureNotice message={t(confirmed.current ? "change.stale" : readFailure(readFailed.cause))}
          details={<ControlFailureDetails error={readFailed.cause} />}>
          <button type="button" className="relay-button" onClick={refresh}>{t("common.retry")}</button></FailureNotice>}
        {!rows && !readFailed && <WorkspacePending className="notice-feedback" />}
        {rows?.length === 0 && <WorkspaceEmpty heading icon={Bell} title={t("notifications.empty")} />}
        {rows && rows.length > 0 && <NoticeList rows={rows} canPublish={canPublish} active={!!currentRows}
          filter={filter} setFilter={setFilter} search={search} setSearch={setSearch} begin={begin} />}
        {intent && <Dialog key={intent.action} className="owner-notice-dialog" title={t(confirm ? confirm[1] : "ownerNotices.preview")}
          dismissible={!busy} onClose={() => close()} footer={<>
            {confirm ? <>
              <button type="button" className="relay-button" data-initial-focus disabled={busy} onClick={() => close()}>
                {t(intent.notice.pendingPlan ? "ownerNotices.keepPlan" : "common.cancel")}</button>
              <button type="button" disabled={busy} className={`relay-button ${intent.action === "publish" ? "primary" : "owner-notice-delete"}`}
                onClick={() => void mutate()}>{t(uncertain ? "common.retry" : confirm[1])}</button>
            </> : <>
              {intent.notice.publishedAt === null && canPublish && <button type="button" className="relay-button primary"
                onClick={() => begin("publish", intent.notice)}>{t("ownerNotices.send")}</button>}
              {!intent.notice.modelChange && !intent.notice.suspendedModel && <button type="button" className="relay-button"
                onClick={() => begin(intent.notice.publishedAt === null ? "save" : "amend", intent.notice)}>{t("common.edit")}</button>}
              {intent.notice.pendingPlan && <button type="button" className="relay-button owner-notice-delete"
                onClick={() => begin("cancel", intent.notice)}>{t("ownerNotices.cancelPlan")}</button>}
              {canPublish && intent.notice.pendingPlan && intent.notice.modelChange?.action === "price" &&
                <button type="button" className="relay-button" onClick={() => begin("reschedule", intent.notice)}>
                  {t("ownerNotices.reschedule")}</button>}
            </>}
          </>}>
          <div className="notification-feed"><EntryContent notice={intent.notice} /></div>
          {confirm && <p className="owner-notice-question">{t(confirm[0])}</p>}
          {error}
        </Dialog>}
      </>}
    </section>
  </>;
}
