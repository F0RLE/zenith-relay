import { useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { hasTooltipKeyboardFocus, observeHintDismissal } from "@shared/ui/observeHintDismissal";
import { HostedTooltipBubble, openHostedTooltip, placeHostedTooltip, tooltipHoverDelayMs } from "./HostedTooltipBubble";

const selector = "[data-relay-tooltip]";
type Hint = { anchor: HTMLElement; label: string };

function findAnchor(target: EventTarget | null) {
  if (!(target instanceof Element)) return null;
  const anchor = target.closest<HTMLElement>(selector);
  if (!anchor?.closest(".hosted-app")) return null;
  const control = target.closest("button, input, select, textarea, a, summary, [tabindex]");
  return control && control !== anchor && anchor.contains(control) && anchor.tagName !== "LABEL" ? null : anchor;
}

function hintText(anchor: HTMLElement) {
  const label = anchor.dataset["relayTooltip"]?.trim() ?? "";
  const normalize = (value: string) => value.replace(/\s+/g, " ").trim();
  if (normalize(label) !== normalize(anchor.innerText)) return label;
  return [anchor, ...anchor.querySelectorAll<HTMLElement>("*")].some(node => node.clientWidth > 0
    && (node.scrollWidth > node.clientWidth + 1 || node.scrollHeight > node.clientHeight + 1)) ? label : "";
}

function placeHint(tooltip: HTMLElement, anchor: HTMLElement) {
  const preferred = anchor.dataset["relayTooltipPlacement"];
  const placement = preferred === "top" || preferred === "bottom" || preferred === "left" || preferred === "right"
    ? preferred : anchor.closest(".relay-sidebar") ? "right" : "bottom";
  placeHostedTooltip(tooltip, anchor.getBoundingClientRect(), placement);
}

// Browser-only hints use Relay's styling. A native popover keeps them above
// modal dialogs without bringing Desktop IPC or runtime into Hosted.
export function HostedTooltips() {
  const [hint, setHint] = useState<Hint | null>(null);
  const tooltipRef = useRef<HTMLDivElement>(null);
  const currentAnchor = useRef<HTMLElement | null>(null);
  const id = useId();

  useEffect(() => {
    let timer: ReturnType<typeof setTimeout> | undefined;
    let held: HTMLElement | null = null;
    let pinned = false;
    let dismissedByEscape = false;
    const cancelTimer = () => { clearTimeout(timer); timer = undefined; };
    const hide = () => { cancelTimer(); pinned = false; currentAnchor.current = null; setHint(null); };
    const activate = (target: EventTarget | null, source: "hover" | "focus" | "press" | "hold") => {
      const anchor = findAnchor(target);
      if (!anchor || (source === "focus" && !anchor.matches(":focus-visible"))) { hide(); return; }
      hide();
      currentAnchor.current = anchor;
      const show = () => {
        if (!anchor.isConnected || currentAnchor.current !== anchor) return;
        const label = hintText(anchor);
        if (!label) { hide(); return; }
        if (source === "hold") held = anchor;
        setHint({ anchor, label });
      };
      if (source === "hover" || source === "hold") timer = setTimeout(show, tooltipHoverDelayMs); else show();
    };
    const over = (event: MouseEvent) => {
      // Let mouseout decide whether to retain a keyboard hint when a layout
      // change moves plain content under a stationary pointer.
      const next = findAnchor(event.target);
      if (next && next !== findAnchor(event.relatedTarget)) activate(next, "hover");
    };
    const out = (event: MouseEvent) => {
      // After a touch click, Chromium can synthesize mouseout to return the
      // pointer to its old position. Keep the held hint until the next action.
      if (pinned) return;
      if (findAnchor(event.relatedTarget) === currentAnchor.current) return;
      if (hasTooltipKeyboardFocus(currentAnchor.current)) return;
      hide();
    };
    // Closing a dialog with Escape can restore focus to its trigger.
    const focus = (event: FocusEvent) => {
      if (!dismissedByEscape) activate(event.target, "focus");
    };
    const pointerdown = (event: PointerEvent) => {
      dismissedByEscape = false;
      held = null;
      hide();
      if (event.pointerType === "touch" && findAnchor(event.target)?.dataset["relayTooltipPress"] === "hold") {
        activate(event.target, "hold");
      }
    };
    const endTouch = (event: PointerEvent) => {
      if (event.pointerType !== "touch") return;
      cancelTimer();
      if (event.type === "pointercancel") { held = null; hide(); }
    };
    const press = (event: MouseEvent) => {
      const anchor = findAnchor(event.target);
      const mode = anchor?.dataset["relayTooltipPress"];
      if (mode === undefined) return;
      // A short tap or keyboard click still performs the button's usual action.
      if (mode === "hold") {
        if (!held || anchor !== held || !event.detail) return;
        held = null;
        event.preventDefault();
        event.stopPropagation();
      }
      activate(anchor, "press");
      pinned = mode === "hold";
    };
    const keydown = (event: KeyboardEvent) => {
      dismissedByEscape = event.key === "Escape";
      if (dismissedByEscape) hide();
    };
    document.addEventListener("mouseover", over, true);
    document.addEventListener("mouseout", out, true);
    document.addEventListener("focusin", focus, true);
    document.addEventListener("focusout", hide, true);
    document.addEventListener("pointerdown", pointerdown, true);
    document.addEventListener("pointerup", endTouch, true);
    document.addEventListener("pointercancel", endTouch, true);
    document.addEventListener("click", press, true);
    document.addEventListener("keydown", keydown, true);
    const stopDismissal = observeHintDismissal(hide, currentAnchor, anchor => {
      if (tooltipRef.current) placeHint(tooltipRef.current, anchor);
    });
    return () => {
      cancelTimer();
      document.removeEventListener("mouseover", over, true);
      document.removeEventListener("mouseout", out, true);
      document.removeEventListener("focusin", focus, true);
      document.removeEventListener("focusout", hide, true);
      document.removeEventListener("pointerdown", pointerdown, true);
      document.removeEventListener("pointerup", endTouch, true);
      document.removeEventListener("pointercancel", endTouch, true);
      document.removeEventListener("click", press, true);
      document.removeEventListener("keydown", keydown, true);
      stopDismissal();
    };
  }, []);

  useLayoutEffect(() => {
    const tooltip = tooltipRef.current;
    if (!hint || !tooltip) return;
    openHostedTooltip(tooltip);
    placeHint(tooltip, hint.anchor);
    const ids = new Set(hint.anchor.getAttribute("aria-describedby")?.split(/\s+/).filter(Boolean));
    if ([...ids].some(value => document.getElementById(value)?.textContent?.trim() === hint.label)) return;
    ids.add(id);
    hint.anchor.setAttribute("aria-describedby", [...ids].join(" "));
    return () => {
      const remaining = hint.anchor.getAttribute("aria-describedby")?.split(/\s+/).filter(value => value && value !== id);
      if (remaining?.length) hint.anchor.setAttribute("aria-describedby", remaining.join(" "));
      else hint.anchor.removeAttribute("aria-describedby");
    };
  }, [hint, id]);

  useEffect(() => {
    if (!hint) return;
    const observer = new MutationObserver(() => {
      const label = hint.anchor.isConnected ? hintText(hint.anchor) : "";
      if (!label) setHint(null);
      else if (label !== hint.label) setHint({ anchor: hint.anchor, label });
    });
    observer.observe(document.body, { childList: true, subtree: true, attributes: true, attributeFilter: ["data-relay-tooltip"] });
    return () => observer.disconnect();
  }, [hint]);

  const host = hint?.anchor.closest("dialog[open]") ?? hint?.anchor.closest(".hosted-app");
  return hint && host ? createPortal(<HostedTooltipBubble ref={tooltipRef} id={id}>
    {hint.label}
  </HostedTooltipBubble>, host) : null;
}
