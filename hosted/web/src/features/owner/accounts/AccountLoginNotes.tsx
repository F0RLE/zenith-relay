import { useCallback, useId, useRef, useState } from "react";
import { AccountLoginFields, type LoginNoteFieldProps, type RenderNotesDialog } from "@shared/accounts/sign-in/AccountLoginFields";
import { emailCodeTarget } from "@shared/accounts/sign-in/emailCode";
import type { AccountLoginValues } from "@shared/accounts/sign-in/loginNotes";
import { fetchLocalAccountEmailCode } from "@/api/accounts/localAccounts";
import { CopyButton } from "@/components/CopyButton";
import { Eye, EyeOff } from "@/components/Icons";
import { writeClipboardText } from "@/components/useClipboardCopy";
import { useLocale } from "@/i18n/LocaleProvider";
import { previewAccountTotp } from "./accountTotp";
import "./sign-in/owner-account-sign-in.css";

function NoteField({ label, value, onChange, onBlur, copyable, disabled, readOnly, textInput, hint }: LoginNoteFieldProps) {
  const { t } = useLocale();
  const id = useId();
  const input = useRef<HTMLInputElement>(null);
  const [visible, setVisible] = useState(false);
  const showLabel = t(visible ? "connections.hideNote" : "connections.showNote", { field: label });
  return <div className="relay-field">
    <label htmlFor={id}>{label}</label>
    <div className="secret-field">
      <input id={id} ref={input} type={textInput || visible ? "text" : "password"}
        autoComplete="off" autoCapitalize="none" spellCheck={false} maxLength={textInput ? undefined : copyable ? 1024 : 256}
        {...textInput} data-relay-tooltip={hint}
        value={value} disabled={disabled} readOnly={readOnly} onChange={event => onChange(event.currentTarget.value)} onBlur={onBlur} />
      <div className="secret-field-actions">
        {copyable && <CopyButton text={value} label={t("connections.copyNote", { field: label })}
          compact disabled={disabled || !value} manualField={input} />}
        {!textInput && <button type="button" className="relay-icon-button" aria-label={showLabel} data-relay-tooltip={showLabel}
          aria-controls={id} aria-pressed={visible} disabled={disabled} onClick={() => setVisible(current => !current)}>
          {visible ? <EyeOff /> : <Eye />}
        </button>}
      </div>
    </div>
  </div>;
}

type AccountLoginNotesProps = {
  csrf: string;
  notes: AccountLoginValues;
  onChange: (notes: AccountLoginValues) => void;
  onBlur?: () => void;
  disabled?: boolean;
  renderDialog?: RenderNotesDialog;
};

export function AccountLoginNotes({ csrf, notes, onChange, onBlur, disabled = false, renderDialog }: AccountLoginNotesProps) {
  const { t } = useLocale();
  const readEmailCode = useCallback(async (email: string) => (await fetchLocalAccountEmailCode(csrf, email)).code, [csrf]);
  return (
    <AccountLoginFields
      values={notes}
      renderDialog={renderDialog}
      labels={{
        edit: t("common.edit"), done: t("common.done"), addLink: t("connections.addMailboxLink"),
        getCode: t("connections.getEmailCode"),
        email: t("customer.email"),
        emailLink: t("connections.noteEmailLink"),
        emailLinkHint: t("connections.noteEmailLinkHint"),
        emailLinkInvalid: t("connections.noteEmailLinkInvalid"),
        password: t("profile.password"),
        totpSecret: t("connections.noteTotp"),
      }}
      onChange={(field, value) => onChange({ ...notes, [field]: value })}
      onBlur={onBlur}
      disabled={disabled}
      Field={NoteField}
      totpCode={{
        read: previewAccountTotp,
        label: t("connections.noteTotpCode"),
        formatRemaining: count => t("connections.noteCodeRemaining", { count }),
      }}
      emailCode={{
        target: emailCodeTarget,
        read: readEmailCode,
        label: t("connections.noteEmailCode"),
        errorLabel: t("connections.noteEmailCodeFailed"),
        unavailableLabel: t("connections.noteEmailCodeUnavailable"),
        refreshLabel: t("connections.noteEmailCodeRefresh"),
      }}
      codeActions={{
        write: writeClipboardText,
        copyLabel: field => t("connections.copyNote", { field }),
        copied: t("common.copied"),
        copyFailed: t("common.copyUnavailable"),
      }} />
  );
}
