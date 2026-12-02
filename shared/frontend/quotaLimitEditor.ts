import { fullQuotaBasisPoints } from "./quota";

const rangeKeys = new Set(["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown", "Home", "End", "PageUp", "PageDown"]);
const editStep = 100;
const wheelSettleMs = 280;

type RangeTarget = { currentTarget: HTMLInputElement };
type RangePointer = RangeTarget & Pick<PointerEvent, "pointerId" | "isPrimary" | "button" | "preventDefault">;
type RangeKey = RangeTarget & Pick<KeyboardEvent, "key" | "preventDefault" | "stopPropagation">;
type EditSource = number | "keyboard" | "wheel";
type Binding = { limit: number; save: (value: number) => void; isSaving?: () => boolean; holdOrder?: (() => () => void) | undefined };

export function quotaLimitThumb(limit: number) {
  // A stored 99.x% cap must still be distinct from the uncapped 100% position.
  return limit === fullQuotaBasisPoints ? limit
    : Math.min(fullQuotaBasisPoints - editStep, Math.round(limit / editStep) * editStep);
}

/** Keep the exact saved limit for conflict checks; only new edits snap to whole percentages. */
export function createQuotaLimitEditor(showDraft: (value: number | null) => void) {
  let bound: (Binding & RangeTarget) | undefined;
  let active: { input: HTMLInputElement; source: EditSource; initialLimit: number; next?: number; releaseOrder?: (() => void) | undefined } | undefined;
  let wheelTimer: number | undefined;
  let ignoreNativeChange = false;

  function start(input: HTMLInputElement, source: EditSource) {
    if (!bound || bound.currentTarget !== input) return;
    ignoreNativeChange = false;
    active = { input, source, initialLimit: bound.limit, releaseOrder: bound.holdOrder?.() };
    window.addEventListener("blur", cancel);
    showDraft(quotaLimitThumb(bound.limit));
  }

  function release() {
    const edit = active;
    if (!edit) return;
    active = undefined;
    window.clearTimeout(wheelTimer);
    window.removeEventListener("blur", cancel);
    if (typeof edit.source === "number" && edit.input.hasPointerCapture(edit.source)) {
      edit.input.releasePointerCapture(edit.source);
    }
    edit.releaseOrder?.();
    return edit;
  }

  function cancel() {
    if (!active) return;
    // A native drag can still emit input after focus or pointer capture is lost.
    ignoreNativeChange = true;
    release();
    showDraft(null);
  }

  function updateDraft(value: number) {
    if (!active) return;
    active.next = value;
    showDraft(value);
  }

  function commit(next: number) {
    if (bound && next !== bound.limit && !bound.isSaving?.()) bound.save(next);
  }

  function finish() {
    const edit = release();
    showDraft(null);
    // A concurrent refresh may have changed the limit while the gesture was held.
    if (edit?.next !== undefined && bound?.currentTarget === edit.input && bound.limit === edit.initialLimit) commit(edit.next);
  }

  function wheel(event: WheelEvent) {
    const input = event.currentTarget;
    if (!(input instanceof HTMLInputElement) || !bound || bound.currentTarget !== input
      || bound.isSaving?.() || (active && active.source !== "wheel")
      || !event.cancelable || event.ctrlKey || Math.abs(event.deltaY) <= Math.abs(event.deltaX)) return;
    const current = active?.next ?? quotaLimitThumb(bound.limit);
    const next = Math.min(fullQuotaBasisPoints, Math.max(0, current - Math.sign(event.deltaY) * editStep));
    if (next === current) return;
    event.preventDefault();
    if (!active) start(input, "wheel");
    updateDraft(next);
    window.clearTimeout(wheelTimer);
    wheelTimer = window.setTimeout(finish, wheelSettleMs);
  }

  return {
    dispose() { release(); },
    rangeProps(binding: Binding) {
      return {
        min: 0, max: fullQuotaBasisPoints, step: editStep,
        ref(input: HTMLInputElement | null) {
          if (!input) return;
          bound = { ...binding, currentTarget: input };
          // A delegated wheel handler is passive; only the slider may consume this gesture.
          input.addEventListener("wheel", wheel, { passive: false });
          return () => {
            input.removeEventListener("wheel", wheel);
            bound = undefined;
          };
        },
        onPointerDown(event: RangePointer) {
          if (binding.isSaving?.() || active || !event.isPrimary || event.button !== 0) {
            event.preventDefault();
            return;
          }
          event.currentTarget.setPointerCapture(event.pointerId);
          start(event.currentTarget, event.pointerId);
        },
        onPointerUp(event: RangePointer) {
          if (active?.source === event.pointerId) finish();
        },
        onPointerCancel(event: RangePointer) {
          if (active?.source === event.pointerId) cancel();
        },
        onLostPointerCapture(event: RangePointer) {
          if (active?.source === event.pointerId) cancel();
        },
        onPointerMove(event: Pick<PointerEvent, "buttons">) {
          if (!event.buttons) ignoreNativeChange = false;
        },
        onKeyDown(event: RangeKey) {
          if (event.key === "Escape" && active) {
            event.preventDefault();
            event.stopPropagation();
            cancel();
          }
          if (!rangeKeys.has(event.key)) return;
          if (binding.isSaving?.() || (active && active.source !== "keyboard")) {
            event.preventDefault();
            return;
          }
          if (!active) start(event.currentTarget, "keyboard");
          // Endpoints are explicit even if the browser's rounded thumb is already there.
          if (event.key === "Home" || event.key === "End") updateDraft(event.key === "Home" ? 0 : fullQuotaBasisPoints);
        },
        onKeyUp(event: RangeKey) {
          if (active?.source === "keyboard" && rangeKeys.has(event.key)) finish();
        },
        onFocus() { ignoreNativeChange = false; },
        onBlur: cancel,
        onChange(event: RangeTarget) {
          const next = event.currentTarget.valueAsNumber;
          if (active) updateDraft(next);
          else if (!ignoreNativeChange) commit(next);
        },
      };
    },
  };
}
