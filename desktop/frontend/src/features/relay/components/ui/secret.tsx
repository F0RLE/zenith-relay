import { useId, useState } from "react";
import type { FocusEventHandler, InputHTMLAttributes, ReactNode } from "react";
import { CircleCheck, Copy, Eye, EyeOff } from "@shared/ui/Icons";
import { useTranslation } from "react-i18next";
import { Button, IconButton } from "./buttons";
import { useClipboardCopy } from "./useClipboardCopy";

export { copyText } from "./clipboard";

function useCopyAction(value: string, label: string) {
  const { t } = useTranslation();
  const { copy, copied, failed, reset } = useClipboardCopy();
  const message = failed ? t("common.copyFailed") : copied ? t("feedback.copied") : "";
  return {
    copy, copied, reset,
    label: message ? `${label}: ${message}` : label,
    title: message || t("common.copy"),
    icon: copied ? <CircleCheck /> : <Copy />,
    onClick: () => void copy(value),
  };
}

export function SecretField({
  label,
  value,
  onChange,
  placeholder,
  hint,
  labelAction,
  disabled = false,
  copyable = true,
  readOnly,
  textInput,
  onBlur,
}: {
  label: string;
  value: string;
  onChange: (value: string) => void;
  placeholder?: string;
  hint?: string | undefined;
  labelAction?: ReactNode;
  disabled?: boolean;
  copyable?: boolean;
  readOnly?: boolean;
  textInput?: Pick<InputHTMLAttributes<HTMLInputElement>,
    "inputMode" | "maxLength" | "autoFocus" | "onKeyDown" | "aria-invalid" | "aria-errormessage">;
  onBlur?: FocusEventHandler<HTMLInputElement> | undefined;
}) {
  const { t } = useTranslation();
  const [visible, setVisible] = useState(false);
  const action = useCopyAction(value, `${t("common.copy")}: ${label}`);
  const inputId = useId();
  return <div className="relay-field">
    {labelAction
      ? <div className="relay-field-label-row">
        <label htmlFor={inputId}>{label}</label>
        {labelAction}
      </div>
      : <label htmlFor={inputId}>{label}</label>}
    <div className="secret-field">
      <input
        id={inputId}
        type={textInput || visible ? "text" : "password"}
        value={value}
        onChange={(event) => { action.reset(); onChange(event.target.value); }}
        onKeyDown={(event) => {
          if (!copyable || !(event.ctrlKey || event.metaKey) || event.altKey || event.shiftKey || (event.code !== "KeyC" && event.key.toLowerCase() !== "c")) return;
          event.preventDefault();
          event.stopPropagation();
          const input = event.currentTarget;
          const start = input.selectionStart ?? 0;
          const end = input.selectionEnd ?? start;
          if (end > start) void action.copy(input.value.slice(start, end));
        }}
        onBlur={onBlur}
        disabled={disabled}
        readOnly={readOnly}
        placeholder={placeholder}
        data-relay-tooltip={hint}
        autoComplete="off"
        autoCapitalize="none"
        spellCheck={false}
        {...textInput}
      />
      <div className="secret-field-actions">
        {copyable ? <IconButton
          label={action.label}
          title={action.title}
          icon={action.icon}
          onClick={action.onClick}
          onPointerDown={(event) => event.preventDefault()}
          disabled={disabled || !value}
          data-copied={action.copied}
          aria-controls={inputId}
          aria-live="polite"
        /> : null}
        {!textInput && <IconButton
          label={`${visible ? t("common.hide") : t("common.reveal")}: ${label}`}
          title={visible ? t("common.hide") : t("common.reveal")}
          icon={visible ? <EyeOff aria-hidden /> : <Eye aria-hidden />}
          onClick={() => setVisible((previousVisibility) => !previousVisibility)}
          disabled={disabled}
          aria-controls={inputId}
          aria-pressed={visible}
        />}
      </div>
    </div>
  </div>;
}

export function CopyButton({ value, label, children, disabled }: {
  value: string;
  label: string;
  children?: ReactNode;
  disabled?: boolean;
}) {
  const { label: accessibleLabel, icon, onClick } = useCopyAction(value, label);
  return children !== undefined
    ? <Button aria-label={accessibleLabel} icon={icon} onClick={onClick} disabled={disabled}>{children}</Button>
    : <IconButton label={accessibleLabel} icon={icon} onClick={onClick} disabled={disabled} />;
}
