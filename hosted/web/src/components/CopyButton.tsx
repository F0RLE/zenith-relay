import { useRef, type RefObject } from "react";
import { Check, Copy } from "./Icons";
import { useClipboardCopy } from "./useClipboardCopy";
import { useLocale } from "../i18n/LocaleProvider";

const COMPACT_COPY_CONFIRMATION_MS = 1_800;

export function CopyValueButton({ text, label }: { text: string; label: string }) {
  const { t } = useLocale();
  const { status, copy } = useClipboardCopy(COMPACT_COPY_CONFIRMATION_MS);
  const Icon = status === "copied" ? Check : Copy;
  return <span className="copy-control">
    {status === "failed"
      ? <input dir="ltr" aria-label={label} readOnly value={text} autoFocus onFocus={event => event.currentTarget.select()} />
      : <button type="button" aria-label={`${label}: ${text}`} onClick={() => { void copy(text); }}>
        <code dir="ltr">{text}</code><Icon aria-hidden="true" />
      </button>}
    <span role="status" className={status === "failed" ? "form-note" : "sr-only"}>
      {status === "failed" ? t("common.copyUnavailable") : status === "copied" ? t("common.copied") : ""}
    </span>
  </span>;
}

export function CopyButton({ text, label, compact = false, primary = false, manualField, manualLabel, disabled = false }: {
  text: string; label: string; compact?: boolean; primary?: boolean; disabled?: boolean;
  manualField?: RefObject<HTMLInputElement | null>; manualLabel?: string;
}) {
  const { t } = useLocale();
  const { status, copy } = useClipboardCopy(compact || primary ? COMPACT_COPY_CONFIRMATION_MS : undefined);
  const fallback = useRef<HTMLInputElement>(null);
  const manualHint = manualField || manualLabel ? "common.copySelection" : "common.copyUnavailable";
  const copied = status === "copied";
  const Icon = copied && (compact || primary) ? Check : Copy;

  async function copyValue() {
    if (await copy(text) !== "failed") return;
    const field = (manualField ?? fallback).current;
    field?.focus({ preventScroll: true });
    field?.select();
  }

  return <span className="copy-control">
    <button type="button" className={compact ? "copy-icon-button" : primary ? "button primary-button" : "button"}
      aria-label={label} disabled={disabled}
      data-relay-tooltip={compact ? label : undefined} onClick={() => { void copyValue(); }}>
      <Icon aria-hidden="true" />
      {!compact && (primary ? <span className="copy-button-label" data-label={label}>
        <span>{copied ? t("common.copied") : label}</span>
      </span> : label)}
    </button>
    {(primary || status !== "idle") && <span className={status === "idle" || (copied && (compact || primary)) ? "sr-only" : "form-note"}
      role="status">{status === "idle" ? "" : t(copied ? "common.copied" : manualHint)}</span>}
    {status === "failed" && !manualField && (manualLabel
      ? <input ref={fallback} className="copy-fallback" type="text" dir="ltr" aria-label={manualLabel}
        readOnly value={text} autoFocus onFocus={event => event.currentTarget.select()} />
      : <label className="copy-fallback">{label}<textarea readOnly value={text} onFocus={event => event.currentTarget.select()} /></label>)}
  </span>;
}
