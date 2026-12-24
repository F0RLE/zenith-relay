import { useEffect, useId, useRef } from "react";
import type { ReactNode } from "react";
import { X } from "./Icons";
import { useLocale } from "../i18n/LocaleProvider";

export function Dialog({ title, subject, subtitle, descriptionId, onClose, children, footer, className = "", dismissible = true, closeOnBackdrop = true, focusFallback, headerActions }: {
  title: string; onClose: () => void; children: ReactNode; className?: string; dismissible?: boolean;
  subject?: string;
  subtitle?: string;
  descriptionId?: string;
  closeOnBackdrop?: boolean;
  focusFallback?: () => void;
  headerActions?: ReactNode;
  footer?: ReactNode;
}) {
  const { t } = useLocale();
  const ref = useRef<HTMLDialogElement>(null);
  const heading = useId();
  const subtitleId = `${heading}-subtitle`;
  useEffect(() => {
    const dialog = ref.current!;
    const origin = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    dialog.showModal();
    dialog.querySelector<HTMLElement>("[data-initial-focus]")?.focus({ preventScroll: true });
    return () => {
      dialog.close();
      if (origin?.isConnected && origin !== document.body && !origin.matches(":disabled")) origin.focus({ preventScroll: true });
      else focusFallback?.();
    };
  }, [focusFallback]);

  const close = <button type="button" className="icon-button" aria-label={t("common.close")} disabled={!dismissible}
    onClick={onClose}><X aria-hidden="true" /></button>;
  return <dialog ref={ref} className={`request-dialog ${className}`.trim()} aria-label={subject ? title : undefined}
    aria-labelledby={subject ? undefined : heading}
    aria-describedby={[subject && heading, subtitle && subtitleId, descriptionId].filter(Boolean).join(" ") || undefined}
    onPointerDown={event => {
      if (event.target !== event.currentTarget || !event.isPrimary || event.button !== 0) return;
      // Native dialogs also receive pointer events from their backdrop.
      const { left, right, top, bottom } = event.currentTarget.getBoundingClientRect();
      const { clientX, clientY } = event;
      if (clientX >= left && clientX < right && clientY >= top && clientY < bottom) return;
      event.preventDefault();
      if (dismissible && closeOnBackdrop) onClose();
    }}
    onCancel={event => { event.preventDefault(); if (dismissible) onClose(); }}>
    <header className="dialog-header">{subtitle
      ? <div className="dialog-heading"><h2 id={heading}>{subject || title}</h2>
        <p id={subtitleId} className="dialog-subtitle" data-relay-tooltip={subtitle}>{subtitle}</p></div>
      : <h2 id={heading}>{subject || title}</h2>}
      {headerActions ? <div className="dialog-header-actions">{headerActions}{close}</div> : close}
    </header>
    <div className="dialog-body">{children}</div>
    {footer && <footer className="dialog-footer">{footer}</footer>}
  </dialog>;
}
