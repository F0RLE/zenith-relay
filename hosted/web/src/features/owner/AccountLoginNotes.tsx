import { useId, useRef, useState } from "react";
import { CopyButton } from "../../components/CopyButton";
import { Eye, EyeOff } from "../../components/Icons";
import { useLocale } from "../../i18n/LocaleProvider";
import "./owner-account-sign-in.css";

export type LoginNotes = { email: string; password: string; phone: string; totpSecret: string };
export const emptyLoginNotes: LoginNotes = { email: "", password: "", phone: "", totpSecret: "" };

function NoteField({ label, value, onChange, type = "text", masked, copyable, initialFocus, maxLength }: {
  label: string;
  value: string;
  onChange: (value: string) => void;
  type?: "text" | "tel";
  masked?: boolean;
  copyable?: boolean;
  initialFocus?: boolean;
  maxLength: number;
}) {
  const { t } = useLocale();
  const id = useId();
  const input = useRef<HTMLInputElement>(null);
  const [visible, setVisible] = useState(false);
  const showLabel = t(visible ? "connections.hideNote" : "connections.showNote", { field: label });
  return <div className="account-note-field">
    <label htmlFor={id}>{label}</label>
    <div className="account-note-control">
      <input id={id} ref={input} type={masked && !visible ? "password" : type}
        autoComplete="off" autoCapitalize="none" spellCheck={false} maxLength={maxLength}
        data-initial-focus={initialFocus || undefined} value={value} onChange={event => onChange(event.currentTarget.value)} />
      {copyable && <CopyButton text={value} label={t("connections.copyNote", { field: label })} compact disabled={!value} manualField={input} />}
      {masked && <button type="button" className="relay-icon-button" aria-label={showLabel} data-relay-tooltip={showLabel}
        onClick={() => setVisible(current => !current)}>{visible ? <EyeOff /> : <Eye />}</button>}
    </div>
  </div>;
}

export function AccountLoginNotes({ notes, onChange, initialFocus = false }: {
  notes: LoginNotes; onChange: (notes: LoginNotes) => void; initialFocus?: boolean;
}) {
  const { t } = useLocale();
  const edit = (field: keyof LoginNotes) => (value: string) => onChange({ ...notes, [field]: value });
  return <div className="account-login-note-fields">
    <NoteField label={t("customer.email")} value={notes.email} onChange={edit("email")} initialFocus={initialFocus} copyable maxLength={320} />
    <NoteField label={t("profile.password")} value={notes.password} onChange={edit("password")} masked copyable maxLength={1024} />
    <NoteField label={t("connections.notePhone")} value={notes.phone} onChange={edit("phone")} type="tel" maxLength={64} />
    <NoteField label={t("connections.noteTotp")} value={notes.totpSecret} onChange={edit("totpSecret")} masked maxLength={256} />
    <p className="account-notes-hint">{t("connections.testNotes")}</p>
  </div>;
}
