import { useEffect, useEffectEvent, useRef, useState } from "react";
import type { RenderNotesDialog } from "@shared/accounts/sign-in/AccountLoginFields";
import { revealLocalAccountNotes, updateLocalAccountNotes, type LocalAccount } from "@/api/accounts/localAccounts";
import { Dialog } from "@/components/Dialog";
import { WorkspacePending } from "@/components/WorkspacePending";
import { useLocale } from "@/i18n/LocaleProvider";
import {
  emptyLoginNotes,
  loginNotePatch,
  type AccountLoginValues as LoginNotes,
  type LoginNotePatch,
} from "@shared/accounts/sign-in/loginNotes";
import { AccountLoginNotes } from "./AccountLoginNotes";

type NotesWriteQueue = {
  saved?: LoginNotes;
  next?: LoginNotes;
  unconfirmed?: LoginNotePatch;
  pending?: Promise<boolean>;
};

export function useLocalAccountNotes(csrf: string, id: string | undefined, reveal: boolean) {
  const [original, setOriginal] = useState<LoginNotes>();
  const [draft, setDraft] = useState<LoginNotes>();
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    if (!reveal || !id || original) return;
    const request = new AbortController();
    setFailed(false);
    void revealLocalAccountNotes(csrf, id, request.signal).then(values => {
      if (!request.signal.aborted) setOriginal(values);
    }, () => {
      if (!request.signal.aborted) setFailed(true);
    });
    return () => request.abort();
  }, [csrf, id, reveal, original]);

  return {
    original,
    values: draft ?? original ?? emptyLoginNotes,
    setDraft,
    ready: !id || !!original,
    failed,
  };
}

export function LocalAccountNotes({ csrf, account, onClose }: { csrf: string; account: LocalAccount; onClose: () => void }) {
  const { t } = useLocale();
  const notes = useLocalAccountNotes(csrf, account.id, true);
  const writes = useRef<NotesWriteQueue>({});
  const mounted = useRef(false);
  const closed = useRef(false);
  const [closing, setClosing] = useState(false);
  const [saveFailed, setSaveFailed] = useState(false);
  const flushOnUnmount = useEffectEvent(() => { if (!closed.current) void save(); });
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
      flushOnUnmount();
    };
  }, []);

  function save() {
    const { original, values } = notes;
    if (!original || closed.current) return Promise.resolve(true);
    const queue = writes.current;
    queue.next = values;
    return queue.pending ??= Promise.resolve().then(async () => {
      try {
        while (queue.next) {
          const baseline = queue.saved ?? original;
          const patch = loginNotePatch(baseline, queue.next, { unconfirmed: queue.unconfirmed });
          delete queue.next;
          if (!Object.keys(patch).length) continue;
          if (mounted.current) setSaveFailed(false);
          queue.unconfirmed = patch;
          await updateLocalAccountNotes(csrf, account.id, patch);
          queue.saved = { ...baseline, ...patch };
          delete queue.unconfirmed;
        }
        if (mounted.current) setSaveFailed(false);
        return true;
      } catch {
        if (mounted.current) setSaveFailed(true);
        return false;
      } finally {
        delete queue.pending;
      }
    });
  }

  function dismiss() {
    closed.current = true;
    delete writes.current.next;
    onClose();
  }

  async function close() {
    if (closing) return;
    setClosing(true);
    const saved = await save();
    if (!mounted.current) return;
    if (saved) dismiss();
    else setClosing(false);
  }

  const renderDialog: RenderNotesDialog = (actions, fields) => <Dialog title={t("connections.notes")}
    className="account-login-dialog" headerActions={<>{actions}</>} onClose={() => void close()} dismissible={!closing}>
    <div className="relay-form" aria-busy={(!notes.ready && !notes.failed) || closing}>
      {fields}
      {notes.failed ? <p className="account-notes-hint" role="alert">{t("localAccounts.notesFailed")}</p>
        : !notes.ready && <WorkspacePending className="account-notes-hint" />}
      {saveFailed && <>
        <p className="account-notes-hint" role="alert">{t("localAccounts.saveNotesFailed")}</p>
        <button type="button" className="relay-button" disabled={closing}
          onPointerDown={event => event.preventDefault()} onClick={dismiss}>{t("localAccounts.discardNotes")}</button>
      </>}
    </div>
  </Dialog>;

  return <AccountLoginNotes csrf={csrf} notes={notes.values} onChange={notes.setDraft} disabled={!notes.ready || closing}
    onBlur={() => void save()} renderDialog={renderDialog} />;
}
