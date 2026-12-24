import { useEffect, useLayoutEffect, useState } from "react";
import { useTooltip } from "./ui/tooltip";
import { isTooltipFocusSuppressed } from "./ui/focus";
import { hasTooltipKeyboardFocus } from "@shared/ui/observeHintDismissal";

const hintSelector = "[data-relay-tooltip]";
const controlSelector = "button, input, select, textarea, a, summary, [tabindex]";
const normalizeHintText = (hintText: string) => hintText.replace(/\s+/g, " ").trim();

function hintTarget(target: EventTarget | null) {
  if (!(target instanceof Element)) return null;
  const anchor = target.closest<HTMLElement>(hintSelector);
  if (!anchor) return null;
  // A card/label hint must not compete with an inner button's own tooltip.
  const control = target.closest(controlSelector);
  if (control && anchor.contains(control) && control !== anchor && anchor.tagName !== "LABEL") return null;
  return anchor;
}

function hintLabel(anchor: HTMLElement) {
  const label = anchor.dataset["relayTooltip"]?.trim() ?? "";
  if (normalizeHintText(label) !== normalizeHintText(anchor.textContent ?? "")) return label;
  // An icon-only button can keep its responsive label in the DOM but out of view.
  if (anchor instanceof HTMLButtonElement && !anchor.innerText.trim()) return label;
  // Full identifiers and counters are useful only when the visible value is clipped.
  const clipped = [anchor, ...anchor.querySelectorAll<HTMLElement>("*")].some((node) =>
    node.clientWidth > 0 && (node.scrollWidth > node.clientWidth + 1 || node.scrollHeight > node.clientHeight + 1),
  );
  return clipped ? label : "";
}

/** One renderer for DOM hints: no wrappers that could alter tables, grids or drag handles. */
export function AppTooltips() {
  const [hint, setHint] = useState<{ label: string; target: HTMLElement } | null>(null);
  const { anchorRef, describedBy, show, showNow, hide, tooltip } = useTooltip<HTMLElement>(hint?.label ?? "");

  useEffect(() => {
    const activate = (event: Event, keyboard: boolean) => {
      // Check intent before hintLabel: that function may read layout to detect
      // clipping, which must not run during passive focus restoration.
      if (keyboard && (isTooltipFocusSuppressed()
        || !(event.target instanceof Element && event.target.matches(":focus-visible")))) {
        hide();
        return;
      }
      const anchor = hintTarget(event.target);
      const text = anchor ? hintLabel(anchor) : "";
      if (!anchor || !text) {
        // Focus-driven scrolling can move ordinary content under a stationary pointer.
        if (keyboard || !hasTooltipKeyboardFocus(anchorRef.current)) hide();
        return;
      }
      if (!keyboard && event instanceof MouseEvent && hintTarget(event.relatedTarget) === anchor) return;
      anchorRef.current = anchor;
      setHint({ label: text, target: keyboard && event.target instanceof HTMLElement ? event.target : anchor });
      if (keyboard) showNow(); else show();
    };
    const onOver = (event: MouseEvent) => activate(event, false);
    const onFocus = (event: FocusEvent) => activate(event, true);
    const onOut = (event: MouseEvent) => {
      const anchor = anchorRef.current;
      if (event.relatedTarget instanceof Node && anchor?.contains(event.relatedTarget)) return;
      if (hasTooltipKeyboardFocus(anchor)) return;
      hide();
    };
    // Capture runs before React's component handlers: the more specific custom
    // control gets final ownership when a hint contains another tooltip trigger.
    document.addEventListener("mouseover", onOver, true);
    document.addEventListener("mouseout", onOut, true);
    document.addEventListener("focusin", onFocus, true);
    document.addEventListener("focusout", hide, true);
    return () => {
      document.removeEventListener("mouseover", onOver, true);
      document.removeEventListener("mouseout", onOut, true);
      document.removeEventListener("focusin", onFocus, true);
      document.removeEventListener("focusout", hide, true);
    };
  }, [anchorRef, hide, show, showNow]);

  // Keep the bounded last target across hiding. Clearing it in a passive effect
  // can erase a newer keyboard activation; visibility owns ARIA cleanup below.
  useLayoutEffect(() => {
    const target = hint?.target;
    if (!target || !describedBy) return;
    const describedByIds = new Set(target.getAttribute("aria-describedby")?.split(/\s+/).filter(Boolean));
    describedByIds.add(describedBy);
    target.setAttribute("aria-describedby", [...describedByIds].join(" "));
    return () => {
      const remaining = target.getAttribute("aria-describedby")?.split(/\s+/).filter((tooltipId) => tooltipId && tooltipId !== describedBy);
      if (remaining?.length) target.setAttribute("aria-describedby", remaining.join(" "));
      else target.removeAttribute("aria-describedby");
    };
  }, [describedBy, hint]);

  useEffect(() => {
    const anchor = anchorRef.current;
    if (!anchor || !describedBy) return;
    const observer = new MutationObserver(() => {
      const nextLabel = hintLabel(anchor);
      if (!nextLabel) hide();
      else setHint((previousHint) => previousHint && previousHint.label !== nextLabel ? { ...previousHint, label: nextLabel } : previousHint);
    });
    observer.observe(anchor, { attributes: true, attributeFilter: ["data-relay-tooltip"], childList: true, characterData: true, subtree: true });
    return () => observer.disconnect();
  }, [anchorRef, describedBy, hide, hint?.target]);

  return tooltip;
}
