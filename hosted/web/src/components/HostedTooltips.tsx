import { useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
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

// Browser-only hints use Relay's styling. A native popover keeps them above
// modal dialogs without bringing Desktop IPC or runtime into Hosted.
export function HostedTooltips() {
  const [hint, setHint] = useState<Hint | null>(null);
  const tooltipRef = useRef<HTMLDivElement>(null);
  const currentAnchor = useRef<HTMLElement | null>(null);
  const id = useId();

  useEffect(() => {
    let timer: ReturnType<typeof setTimeout> | undefined;
    let dismissedByEscape = false;
    const cancelTimer = () => { clearTimeout(timer); timer = undefined; };
    const hide = () => { cancelTimer(); currentAnchor.current = null; setHint(null); };
    const activate = (target: EventTarget | null, source: "hover" | "focus" | "press") => {
      const anchor = findAnchor(target);
      if (!anchor || (source === "focus" && !anchor.matches(":focus-visible"))) { hide(); return; }
      const label = hintText(anchor);
      if (!label) { hide(); return; }
      hide();
      currentAnchor.current = anchor;
      const show = () => {
        if (!anchor.isConnected || currentAnchor.current !== anchor) return;
        setHint({ anchor, label });
      };
      if (source === "hover") timer = setTimeout(show, tooltipHoverDelayMs); else show();
    };
    const over = (event: MouseEvent) => {
      if (findAnchor(event.target) !== findAnchor(event.relatedTarget)) activate(event.target, "hover");
    };
    const out = (event: MouseEvent) => {
      if (findAnchor(event.relatedTarget) === currentAnchor.current) return;
      if (currentAnchor.current === document.activeElement && currentAnchor.current?.matches(":focus-visible")) return;
      hide();
    };
    // Closing a dialog with Escape can restore focus to its trigger.
    const focus = (event: FocusEvent) => {
      if (!dismissedByEscape) activate(event.target, "focus");
    };
    const pointerdown = () => { dismissedByEscape = false; hide(); };
    const press = (event: MouseEvent) => {
      if (findAnchor(event.target)?.hasAttribute("data-relay-tooltip-press")) activate(event.target, "press");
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
    document.addEventListener("click", press, true);
    document.addEventListener("keydown", keydown, true);
    window.addEventListener("scroll", hide, true);
    window.addEventListener("resize", hide);
    window.addEventListener("blur", hide);
    return () => {
      cancelTimer();
      document.removeEventListener("mouseover", over, true);
      document.removeEventListener("mouseout", out, true);
      document.removeEventListener("focusin", focus, true);
      document.removeEventListener("focusout", hide, true);
      document.removeEventListener("pointerdown", pointerdown, true);
      document.removeEventListener("click", press, true);
      document.removeEventListener("keydown", keydown, true);
      window.removeEventListener("scroll", hide, true);
      window.removeEventListener("resize", hide);
      window.removeEventListener("blur", hide);
    };
  }, []);

  useLayoutEffect(() => {
    const tooltip = tooltipRef.current;
    if (!hint || !tooltip) return;
    openHostedTooltip(tooltip);
    const anchor = hint.anchor.getBoundingClientRect();
    const preferred = hint.anchor.dataset["relayTooltipPlacement"];
    const placement = preferred === "top" || preferred === "bottom" || preferred === "left" || preferred === "right"
      ? preferred : hint.anchor.closest(".relay-sidebar") ? "right" : "bottom";
    placeHostedTooltip(tooltip, anchor, placement);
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
