import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { AccountLoginFields, type RenderNotesDialog } from "@shared/accounts/sign-in/AccountLoginFields";
import { mailboxLinkTarget } from "@shared/accounts/sign-in/emailCode";
import { emptyLoginNotes, type LoginNoteField, type LoginNotePatch } from "@shared/accounts/sign-in/loginNotes";
import { relayCommands } from "@/features/relay/api/commands";
import {
  editedLoginNotes,
  loginDraftFromDetails,
  type AccountLoginDraft,
  type SignInNotesDraft,
} from "@/features/relay/accountLoginDraft";
import { useRelayState } from "@/features/relay/state/RelayStateProvider";
import { SecretField, copyText } from "../Ui";

type AccountLoginNotesProps =
  | { accountId: string; draft?: never; renderDialog?: RenderNotesDialog }
  | { accountId?: never; draft: SignInNotesDraft; renderDialog?: never };

type NotesEditorState = {
  saved: AccountLoginDraft;
  active?: AccountLoginDraft;
  queued?: AccountLoginDraft;
  edits: LoginNotePatch;
  mounted: boolean;
};

async function readTotpPreview(secret: string) {
  const { code, expiresAtMs } = await relayCommands.previewTotpCode(secret);
  return code && expiresAtMs != null ? { code, expiresAtMs } : null;
}

export function AccountLoginNotes(props: AccountLoginNotesProps) {
  // Each card owns its pending writes, even if the next editor is already open.
  return <NotesEditor key={props.accountId} {...props} />;
}

function NotesEditor({ accountId, draft, renderDialog }: AccountLoginNotesProps) {
  const { t } = useTranslation();
  const { refresh, perform } = useRelayState();
  const [values, setValues] = useState<AccountLoginDraft>();
  const [loadFailed, setLoadFailed] = useState(false);
  const [saveFailed, setSaveFailed] = useState(false);
  const editor = useRef<NotesEditorState>({
    saved: emptyLoginNotes, edits: {}, mounted: true,
  }).current;
  const showDraftResult = (saved: boolean) => {
    if (editor.mounted) setSaveFailed(!saved);
  };
  const updateDraftField = (field: LoginNoteField, fieldValue: string) => {
    editor.edits[field] = fieldValue;
    const next = { ...editor.saved, ...editor.edits };
    if (draft) void draft.change(next).then(showDraftResult);
    setValues(next);
  };

  const saveCard = async () => {
    if (!accountId) return;
    const baseline = editor.queued ?? editor.active ?? editor.saved;
    const changed = editedLoginNotes(baseline, editor.edits);
    if (changed) editor.queued = changed;
    if (editor.active) return;
    while (editor.queued) {
      const writing = editor.queued;
      editor.active = writing;
      delete editor.queued;
      try {
        await relayCommands.updateAccountLogin({ accountId, ...writing });
      } catch {
        editor.queued ??= writing;
        if (editor.mounted) setSaveFailed(true);
        return;
      } finally {
        delete editor.active;
      }
      const emailChanged = writing.email !== editor.saved.email;
      editor.saved = writing;
      if (!editor.mounted) continue;
      setSaveFailed(false);
      if (emailChanged) {
        void perform("account-notes-refresh", refresh, undefined, { skipRefresh: true, uiLock: false });
      }
    }
  };

  useEffect(() => {
    const controller = new AbortController();
    const { signal } = controller;
    editor.mounted = true;
    const load = draft ? draft.open(signal) : relayCommands.revealLocalAccountLogin(accountId)
      .then(details => ({ values: loginDraftFromDetails(details), saveFailed: false }));
    void load.then((loaded) => {
      if (signal.aborted || !loaded) return;
      setSaveFailed(loaded.saveFailed);
      editor.saved = loaded.values;
      setValues(loaded.values);
    }).catch(() => {
      if (!signal.aborted) setLoadFailed(true);
    });
    return () => {
      controller.abort();
      editor.mounted = false;
      if (accountId) void saveCard();
    };
  }, [accountId, draft]);

  const save = () => {
    if (draft) void draft.flush().then(showDraftResult);
    else void saveCard();
  };

  return (
    <AccountLoginFields
      values={values ?? emptyLoginNotes}
      renderDialog={renderDialog}
      labels={{
        edit: t("common.edit"), done: t("common.done"), addLink: t("accounts.addMailboxLink"),
        getCode: t("accounts.getEmailCode"),
        email: t("accounts.loginEmail"),
        emailLink: t("accounts.loginEmailLink"),
        emailLinkHint: t("accounts.loginEmailLinkHint"),
        emailLinkInvalid: t("accounts.loginEmailLinkInvalid"),
        password: t("accounts.loginPassword"),
        totpSecret: t("accounts.loginTotpSecret"),
      }}
      onChange={updateDraftField}
      onBlur={save}
      disabled={!values}
      Field={SecretField}
      totpCode={{
        read: readTotpPreview,
        label: t("accounts.loginTotpCode"),
        formatRemaining: count => t("accounts.loginCodeRemaining", { count }),
      }}
      emailCode={{
        target: mailboxLinkTarget,
        read: relayCommands.fetchLoginEmailCode,
        label: t("accounts.loginEmailCode"),
        errorLabel: t("accounts.loginEmailCodeFailed"),
        unavailableLabel: t("accounts.loginEmailCodeUnavailable"),
        refreshLabel: t("accounts.loginEmailCodeRefresh"),
      }}
      codeActions={{
        write: copyText,
        copyLabel: label => `${t("common.copy")}: ${label}`,
        copied: t("feedback.copied"),
        copyFailed: t("common.copyFailed"),
      }}>
      {(loadFailed || saveFailed) && (
        <p role="alert" className="account-login-feedback form-note error-text">
          {t(loadFailed ? "accounts.loginLoadFailed" : "accounts.loginSaveFailed")}
        </p>
      )}
    </AccountLoginFields>
  );
}
