import { useCallback, useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import type { CSSProperties } from "react";
import { createPortal } from "react-dom";
import { isTooltipFocusSuppressed } from "./focus";
import { positionTooltip, type TooltipPosition } from "@shared/ui/tooltipPosition";
import { observeHintDismissal } from "@shared/ui/observeHintDismissal";

export function mergeDescribedBy(...values: Array<string | undefined>) {
  const describedByIds = new Set(values.flatMap((describedByValue) => describedByValue?.split(/\s+/).filter(Boolean) ?? []));
  return describedByIds.size ? [...describedByIds].join(" ") : undefined;
}

// Both component-owned and delegated hints share one visible tooltip.
let dismissActiveTooltip: (() => void) | undefined;

export function useTooltip<T extends HTMLElement>(label: string) {
  const anchorRef = useRef<T>(null);
  const tooltipRef = useRef<HTMLDivElement>(null);
  const tooltipId = useId();
  const [visible, setVisible] = useState(false);
  const [instant, setInstant] = useState(false);
  const [activation, setActivation] = useState(0);
  const [position, setPosition] = useState<TooltipPosition | null>(null);

  const hide = useCallback(() => {
    setVisible(false);
    if (dismissActiveTooltip === hide) dismissActiveTooltip = undefined;
  }, []);
  const activate = useCallback((immediate: boolean) => {
    if (dismissActiveTooltip !== hide) dismissActiveTooltip?.();
    dismissActiveTooltip = hide;
    setInstant(immediate);
    setPosition(null);
    setActivation((activation) => activation + 1);
    setVisible(true);
  }, [hide]);
  const showNow = useCallback(() => activate(true), [activate]);
  const show = useCallback(() => activate(false), [activate]);
  const pointerStart = () => {
    hide();
  };

  useLayoutEffect(() => {
    if (!visible || !label) return;
    const anchor = anchorRef.current?.getBoundingClientRect();
    const tooltip = tooltipRef.current;
    if (!anchor || !tooltip) return;
    setPosition(positionTooltip(anchor, { width: tooltip.offsetWidth, height: tooltip.offsetHeight },
      { width: window.innerWidth, height: window.innerHeight }, anchorRef.current?.closest(".relay-sidebar") ? "right" : "bottom"));
  }, [label, visible, activation]);

  useEffect(() => () => {
    if (dismissActiveTooltip === hide) dismissActiveTooltip = undefined;
  }, [hide]);

  useEffect(() => {
    if (!visible) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || dismissActiveTooltip !== hide) return;
      // A hint must not swallow an editor's Escape-to-cancel shortcut.
      if (event.target instanceof HTMLElement && event.target.closest("input, textarea, [contenteditable='true']")) {
        hide();
        return;
      }
      // A passive hint must not make closing a dialog or menu require a second Escape.
      const dismissible = '[data-relay-dialog], [role="menu"], [aria-haspopup="menu"][aria-expanded="true"]';
      if (anchorRef.current?.closest(dismissible)
        || event.target instanceof Element && event.target.closest(dismissible)) {
        hide();
        return;
      }
      event.preventDefault();
      event.stopImmediatePropagation();
      hide();
    };
    const stopDismissal = observeHintDismissal(hide, anchorRef, () => setActivation(n => n + 1));
    document.addEventListener("keydown", onKeyDown, true);
    document.addEventListener("pointerdown", hide, true);
    const observer = new MutationObserver(() => {
      if (!anchorRef.current?.isConnected) hide();
    });
    observer.observe(document.body, { childList: true, subtree: true });
    return () => {
      observer.disconnect();
      stopDismissal();
      document.removeEventListener("keydown", onKeyDown, true);
      document.removeEventListener("pointerdown", hide, true);
    };
  }, [hide, visible]);

  const tooltip = visible && label && typeof document !== "undefined" ? createPortal(
    <div
      ref={tooltipRef}
      id={tooltipId}
      className="relay-tooltip"
      role="tooltip"
      data-placement={position?.placement}
      data-positioned={Boolean(position)}
      data-instant={instant}
      style={position ? {
        whiteSpace: label.includes("\n") ? "pre-line" : undefined,
        left: position.left,
        top: position.top,
        "--tooltip-arrow-x": `${position.arrowLeft}px`,
        "--tooltip-arrow-y": `${position.arrowTop}px`,
      } as CSSProperties : undefined}
    >
      {label}
    </div>,
    document.body,
  ) : null;

  return {
    anchorRef,
    describedBy: visible && label ? tooltipId : undefined,
    hide,
    hideAfterHover: () => { if (!anchorRef.current?.matches(":focus-visible")) hide(); },
    show,
    showNow,
    showAfterFocus: () => { if (!isTooltipFocusSuppressed() && anchorRef.current?.matches(":focus-visible")) showNow(); },
    pointerStart,
    tooltip,
  };
}

