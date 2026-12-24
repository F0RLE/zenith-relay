import { useId, useRef, useState, type ComponentType, type InputHTMLAttributes, type ReactNode } from "react";
import { Check, Pencil } from "../../ui/Icons";
import { AccountEmailCode, type EmailCodeOptions } from "./AccountEmailCode";
import { AccountLoginCode, type LoginCodeActions, type TotpCodeOptions } from "./AccountLoginCode";
import { parseMailboxBookmark } from "./emailCode";
import type { EditableLoginNotes, LoginNoteField } from "./loginNotes";

export type LoginNoteFieldProps = {
  label: string;
  value: string;
  disabled: boolean;
  copyable: boolean;
  readOnly?: boolean;
  textInput?: Pick<InputHTMLAttributes<HTMLInputElement>,
    "inputMode" | "maxLength" | "autoFocus" | "onKeyDown" | "aria-invalid" | "aria-errormessage">;
  hint?: string | undefined;
  onChange: (value: string) => void;
  onBlur?: (() => void) | undefined;
};

export type RenderNotesDialog = (headerActions: ReactNode, fields: ReactNode) => ReactNode;

type AccountLoginFieldsProps = {
  values: EditableLoginNotes;
  labels: EditableLoginNotes & {
    emailLinkHint: string; emailLinkInvalid: string;
    edit: string; done: string; addLink: string; getCode: string;
  };
  renderDialog?: RenderNotesDialog | undefined;
  children?: ReactNode;
  onChange: (field: LoginNoteField, value: string) => void;
  onBlur?: (() => void) | undefined;
  disabled?: boolean;
  Field: ComponentType<LoginNoteFieldProps>;
  totpCode: TotpCodeOptions;
  emailCode: EmailCodeOptions;
  codeActions: LoginCodeActions;
};

export function AccountLoginFields({
  values, labels, renderDialog, children, onChange, onBlur, disabled = false,
  Field, totpCode, emailCode, codeActions,
}: AccountLoginFieldsProps) {
  // Opening a stored bookmark must not contact the mailbox. Only a new entry
  // or an explicit request activates the code preview for this panel.
  const [entry, setEntry] = useState<string>();
  const [showError, setShowError] = useState(false);
  const errorId = useId();
  const [mode, setMode] = useState<"view" | "edit" | "link">("view");
  const codes = useRef<HTMLDivElement>(null);
  const { email, password, emailLink, totpSecret } = values;
  const link = entry ?? emailLink;
  // Only a rejected edit differs from the value in the save queue.
  const invalid = link !== emailLink;
  const mailbox = disabled || invalid ? null : emailCode.target(email, link);
  const hasDetails = !!(email.trim() || password || emailLink || totpSecret.trim());
  const preview = mode !== "edit" && (hasDetails || disabled);
  const quick = mode === "link";
  const mailAction = mailbox || (preview && email.trim() && !emailLink);
  const editLabel = preview ? labels.edit : labels.done;
  function field(name: LoginNoteField): LoginNoteFieldProps {
    return {
      label: labels[name], value: values[name], disabled, readOnly: preview, copyable: name !== "totpSecret",
      onChange(value: string) {
        if (!quick) setMode("edit");
        if (name === "emailLink") {
          value = value.trim();
          setShowError(false);
          setEntry(value);
          if (value && !parseMailboxBookmark(value)) return;
        }
        onChange(name, value);
      },
      onBlur: preview ? undefined : onBlur,
    };
  }
  const edit = hasDetails && <button type="button" className="account-login-edit"
    aria-label={editLabel} data-relay-tooltip={editLabel} disabled={disabled || (!preview && invalid)}
    onClick={() => setMode(preview ? "edit" : "view")}>
    {preview ? <Pencil aria-hidden /> : <Check aria-hidden />}
  </button>;
  const fields = <div className="account-login-notes">
    <div className="account-login-fields" data-bookmark={preview && email.trim() && (quick || !!emailLink) || undefined}>
      {(!preview || email.trim() || disabled) && <Field {...field("email")} textInput={{ inputMode: "email", maxLength: 320 }} />}
      {(!preview || password || disabled) && <Field key={String(preview)} {...field("password")} />}
      {!preview || quick
        ? <Field key="url" {...field("emailLink")} readOnly={false} value={link} hint={link ? undefined : labels.emailLinkHint}
          textInput={{
            inputMode: "url", autoFocus: quick, "aria-invalid": showError || undefined,
            "aria-errormessage": showError ? errorId : undefined,
            onKeyDown(event) {
              if (event.key !== "Enter") return;
              event.preventDefault();
              if (invalid) setShowError(true);
              else {
                event.currentTarget.blur();
                codes.current?.focus();
              }
            },
          }}
          onBlur={() => {
            setShowError(invalid);
            if (quick && !invalid) setMode("view");
            onBlur?.();
          }} />
        : emailLink && <Field {...field("emailLink")} />}
      {showError && (!preview || quick) && <small className="account-link-error" role="alert" id={errorId}>{labels.emailLinkInvalid}</small>}
      {!preview && <Field {...field("totpSecret")} />}
    </div>
    {(totpSecret.trim() || mailAction) && <div className="account-login-codes" ref={codes} tabIndex={-1}>
      <AccountLoginCode secret={totpSecret} disabled={disabled} {...totpCode} {...codeActions} />
      {mailbox && entry !== undefined ? <AccountEmailCode key={link} email={mailbox} link={link} {...emailCode} {...codeActions} />
        : mailAction && <div className="account-email-start">
        <span className="account-code-label">{emailCode.label}</span>
        <button type="button" aria-expanded={mailbox ? undefined : quick} disabled={disabled}
          onClick={() => mailbox ? setEntry(link) : setMode(quick ? "view" : "link")}>
          {mailbox ? labels.getCode : labels.addLink}
        </button>
      </div>}
    </div>}
    {children}
  </div>;
  return renderDialog ? renderDialog(edit, fields) : <>{edit}{fields}</>;
}
