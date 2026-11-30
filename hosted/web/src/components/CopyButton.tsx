import { useEffect, useState, type RefObject } from "react";
import { Check, Copy } from "./Icons";
import { useLocale } from "../i18n/LocaleProvider";

function useCopy(text: string, resetOnSuccess: boolean, manualField?: RefObject<HTMLInputElement | null>) {
  const [status, setStatus] = useState<"idle" | "copied" | "manual">("idle");
  useEffect(() => {
    if (!resetOnSuccess || status !== "copied") return;
    const timeout = window.setTimeout(() => setStatus("idle"), 1800);
    return () => window.clearTimeout(timeout);
  }, [resetOnSuccess, status]);
  async function copy() {
    try {
      await navigator.clipboard.writeText(text);
      setStatus("copied");
    } catch {
      const field = manualField?.current;
      field?.focus({ preventScroll: true });
      field?.select();
      setStatus("manual");
    }
  }
  return { status, copy };
}

export function CopyValueButton({ text, label }: { text: string; label: string }) {
  const { t } = useLocale();
  const { status, copy } = useCopy(text, true);
  const Icon = status === "copied" ? Check : Copy;
  return <span className="copy-control">
    {status === "manual"
      ? <input dir="ltr" aria-label={label} readOnly value={text} autoFocus onFocus={event => event.currentTarget.select()} />
      : <button type="button" aria-label={`${label}: ${text}`} onClick={() => { void copy(); }}>
        <code dir="ltr">{text}</code><Icon aria-hidden="true" />
      </button>}
    <span role="status" className={status === "manual" ? "form-note" : "sr-only"}>
      {status === "manual" ? t("common.copyUnavailable") : status === "copied" ? t("common.copied") : ""}
    </span>
  </span>;
}

export function CopyButton({ text, label, compact = false, manualField, disabled = false }: {
  text: string; label: string; compact?: boolean; manualField?: RefObject<HTMLInputElement | null>; disabled?: boolean;
}) {
  const { t } = useLocale();
  const { status, copy } = useCopy(text, compact, manualField);
  const manualHint = manualField ? "common.copySelection" : "common.copyUnavailable";
  return <span className="copy-control">
    <button type="button" className={compact ? "copy-icon-button" : "button"} aria-label={label} disabled={disabled}
      data-relay-tooltip={compact ? label : undefined} onClick={() => { void copy(); }}>
      {compact && status === "copied" ? <Check aria-hidden="true" /> : <Copy aria-hidden="true" />}{!compact && label}
    </button>
    {status !== "idle" && <span className={compact && status === "copied" ? "sr-only" : "form-note"} role="status">{t(status === "copied" ? "common.copied" : manualHint)}</span>}
    {status === "manual" && !manualField && <label className="copy-fallback">{label}<textarea readOnly value={text} onFocus={event => event.target.select()} /></label>}
  </span>;
}
