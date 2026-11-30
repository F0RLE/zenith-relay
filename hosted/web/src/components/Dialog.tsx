import { useEffect, useId, useRef } from "react";
import type { ReactNode } from "react";
import { X } from "./Icons";
import { useLocale } from "../i18n/LocaleProvider";

export function Dialog({ title, onClose, children, className = "", dismissible = true, focusFallback }: {
  title: string; onClose: () => void; children: ReactNode; className?: string; dismissible?: boolean;
  focusFallback?: () => void;
}) {
  const { t } = useLocale();
  const ref = useRef<HTMLDialogElement>(null);
  const heading = useId();
  useEffect(() => {
    const dialog = ref.current!;
    const origin = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    const overflow = document.body.style.overflow;
    document.body.style.overflow = "hidden";
    dialog.showModal();
    dialog.querySelector<HTMLElement>("[data-initial-focus]")?.focus({ preventScroll: true });
    return () => {
      dialog.close();
      document.body.style.overflow = overflow;
      if (origin?.isConnected && origin !== document.body && !origin.matches(":disabled")) origin.focus({ preventScroll: true });
      else focusFallback?.();
    };
  }, [focusFallback]);

  return <dialog ref={ref} className={`request-dialog ${className}`.trim()} aria-labelledby={heading}
    onPointerDown={event => {
      if (event.target !== event.currentTarget || !event.isPrimary || event.button !== 0) return;
      // Native dialogs also receive pointer events from their backdrop.
      const { left, right, top, bottom } = event.currentTarget.getBoundingClientRect();
      const { clientX, clientY } = event;
      if (clientX >= left && clientX < right && clientY >= top && clientY < bottom) return;
      event.preventDefault();
      if (dismissible) onClose();
    }}
    onCancel={event => { event.preventDefault(); if (dismissible) onClose(); }}>
    <header className="dialog-header"><h2 id={heading}>{title}</h2>
      <button type="button" className="icon-button" aria-label={t("common.close")} disabled={!dismissible} onClick={onClose}><X aria-hidden="true" /></button>
    </header>
    <div className="dialog-body">{children}</div>
  </dialog>;
}
