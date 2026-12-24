import { useId, useState, type RefObject } from "react";
import { ArrowUpRight, Eye, EyeOff } from "@/components/Icons";
import { useLocale } from "@/i18n/LocaleProvider";

export function ApiSourceKeyField({ input, value, disabled, edit = false, keyPage, hint, onChange }: {
  input?: RefObject<HTMLInputElement | null>; value?: string; disabled: boolean; edit?: boolean;
  keyPage?: string | undefined; hint?: string; onChange: (value: string) => void;
}) {
  const { t } = useLocale();
  const id = useId();
  const [visible, setVisible] = useState(false);
  const show = visible && !disabled;
  return <div className="api-provider-key-field owner-source-key-field">
    <div className="relay-field-label-row owner-source-key-label">
      <label htmlFor={id}>{t(edit ? "source.replaceKey" : "sourceIntake.key")}</label>
      {keyPage && <a className="api-key-link" href={keyPage} target="_blank" rel="noopener noreferrer">
        <ArrowUpRight aria-hidden />{t("sourceIntake.getKey")}
      </a>}
    </div>
    <div className="owner-source-key-input">
      <input id={id} ref={input} value={value} type={show ? "text" : "password"} maxLength={1024}
        autoComplete="new-password" spellCheck={false} autoCapitalize="none" disabled={disabled}
        placeholder={edit ? "••••••••" : undefined} data-relay-tooltip={hint}
        onChange={event => onChange(event.currentTarget.value)} />
      <button type="button" className="relay-icon-button" aria-label={t(show ? "sourceIntake.hideKey" : "sourceIntake.showKey")}
        aria-controls={id} aria-pressed={show} disabled={disabled} onClick={() => setVisible(state => !state)}>
        {show ? <EyeOff aria-hidden /> : <Eye aria-hidden />}
      </button>
    </div>
  </div>;
}
