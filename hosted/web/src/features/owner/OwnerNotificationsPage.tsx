import { useRef, useState } from "react";
import { noticeFields } from "../../api/notices";
import { Bell, Plus } from "../../components/Icons";
import { WorkspaceEmpty } from "../../components/WorkspaceEmpty";
import { useLocale } from "../../i18n/LocaleProvider";
import { NoticeBody } from "../notifications/NoticeBody";
import { NoticeFields } from "./NoticeFields";
import "./owner-notifications.css";

interface NotificationDraft {
  id: string;
  title: string;
  message: string;
}

export function OwnerNotificationsPage() {
  const { t } = useLocale();
  const [drafts, setDrafts] = useState<NotificationDraft[]>([]);
  const [editor, setEditor] = useState<NotificationDraft | null>(null);
  const [deleting, setDeleting] = useState<string | null>(null);
  const createButton = useRef<HTMLButtonElement>(null);
  const editButtons = useRef(new Map<string, HTMLButtonElement>());
  const returnTo = useRef<string | null>(null);
  const fields = editor ? noticeFields(editor.title, editor.message) : undefined;

  function finishEditor() {
    const target = returnTo.current;
    setEditor(null);
    requestAnimationFrame(() => (target ? editButtons.current.get(target) : createButton.current)?.focus());
  }

  return <section className="owner-notifications-page">
    <header className="page-heading">
      <h1>{t("shell.notifications")}</h1>
      {!editor && <button ref={createButton} type="button" className="relay-button primary" onClick={() => {
        returnTo.current = null;
        setDeleting(null);
        setEditor({ id: crypto.randomUUID(), title: "", message: "" });
      }}><Plus aria-hidden="true" />{t("ownerNotices.create")}</button>}
    </header>
    <div className="owner-notices-surface">
      <div className="owner-notices-toolbar"><span><Bell aria-hidden="true" />{t("ownerNotices.allUsers")}</span><span className="owner-notices-state">{t("ownerNotices.drafts")}</span></div>
      {editor ? <form className="owner-notice-editor" aria-label={t("ownerNotices.editor")} onSubmit={event => {
        event.preventDefault();
        if (!fields) return;
        const next = { ...editor, ...fields };
        setDrafts(current => current.some(item => item.id === next.id) ? current.map(item => item.id === next.id ? next : item) : [next, ...current]);
        finishEditor();
      }}>
        <NoticeFields title={editor.title} message={editor.message} onChange={fields => setEditor({ ...editor, ...fields })} />
        <div className="owner-notice-editor-footer">
          <p id="owner-notice-delivery">{t("ownerNotices.deliveryUnavailable")}</p>
          <div className="owner-notice-actions">
            <button type="button" className="relay-button" onClick={finishEditor}>{t("common.cancel")}</button>
            <button type="submit" className="relay-button" disabled={!fields}>{t("ownerNotices.saveDraft")}</button>
            <button type="button" className="relay-button primary" disabled aria-describedby="owner-notice-delivery">{t("ownerNotices.send")}</button>
          </div>
        </div>
      </form> : drafts.length === 0 ? <WorkspaceEmpty heading icon={Bell} title={t("ownerNotices.empty")} />
        : <ul className="owner-notice-list" aria-label={t("ownerNotices.drafts")}>
        {drafts.map(draft => <li key={draft.id}>
          <article className="owner-notice-row" aria-label={draft.title}>
            <div className="owner-notice-copy"><h2 dir="auto">{draft.title}</h2><NoticeBody message={draft.message} /><span className="owner-notice-draft-label">{t("ownerNotices.draft")}</span></div>
            <div className="owner-notice-actions">
              {deleting === draft.id ? <><span className="owner-notice-delete-question">{t("ownerNotices.deleteQuestion")}</span><button type="button" className="relay-button" onClick={() => { setDeleting(null); requestAnimationFrame(() => editButtons.current.get(draft.id)?.focus()); }}>{t("common.cancel")}</button><button type="button" className="relay-button owner-notice-delete" onClick={() => { setDrafts(current => current.filter(item => item.id !== draft.id)); setDeleting(null); requestAnimationFrame(() => createButton.current?.focus()); }}>{t("ownerNotices.delete")}</button></> : <><button ref={node => { if (node) editButtons.current.set(draft.id, node); else editButtons.current.delete(draft.id); }} type="button" className="relay-button" onClick={() => { returnTo.current = draft.id; setEditor({ ...draft }); }}>{t("common.edit")}</button><button type="button" className="relay-button" onClick={() => setDeleting(draft.id)}>{t("ownerNotices.delete")}</button></>}
            </div>
          </article>
        </li>)}
      </ul>}
    </div>
  </section>;
}
