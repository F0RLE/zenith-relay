import { fullQuotaBasisPoints, quotaLimitStep } from "./quota";

const rangeKeys = new Set(["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown", "Home", "End", "PageUp", "PageDown"]);

type RangeTarget = { currentTarget: HTMLInputElement };
type RangePointer = RangeTarget & Pick<PointerEvent, "pointerId" | "isPrimary" | "button" | "preventDefault">;
type RangeKey = RangeTarget & Pick<KeyboardEvent, "key" | "preventDefault" | "stopPropagation">;

/** Draft pointer and keyboard edits; commit only on release or standalone input. */
export function createQuotaLimitEditor(showDraft: (value: number | null) => void) {
  let active: { input: HTMLInputElement; source: number | "keyboard"; initialLimit: number } | undefined;
  let ignoreNativeChange = false;

  function release() {
    const edit = active;
    if (!edit) return;
    active = undefined;
    window.removeEventListener("blur", cancel);
    if (typeof edit.source === "number" && edit.input.hasPointerCapture(edit.source)) {
      edit.input.releasePointerCapture(edit.source);
    }
    return edit;
  }

  function cancel() {
    if (!active) return;
    // A native drag can still emit input after focus or pointer capture is lost.
    ignoreNativeChange = true;
    release();
    showDraft(null);
  }

  return {
    dispose() { release(); },
    rangeProps(limit: number, save: (value: number) => void, isSaving?: () => boolean) {
      function start(input: HTMLInputElement, source: number | "keyboard") {
        ignoreNativeChange = false;
        active = { input, source, initialLimit: limit };
        window.addEventListener("blur", cancel);
        showDraft(limit);
      }

      function commit(next: number) {
        if (next !== limit && !isSaving?.()) save(next);
      }

      function finish(input: HTMLInputElement) {
        const edit = release();
        showDraft(null);
        // A refresh or another view may have updated the saved limit.
        if (edit?.initialLimit === limit) commit(input.valueAsNumber);
      }

      return {
        min: 0, max: fullQuotaBasisPoints, step: quotaLimitStep,
        onPointerDown(event: RangePointer) {
          if (isSaving?.() || active || !event.isPrimary || event.button !== 0) {
            event.preventDefault();
            return;
          }
          event.currentTarget.setPointerCapture(event.pointerId);
          start(event.currentTarget, event.pointerId);
        },
        onPointerUp(event: RangePointer) {
          if (active?.source === event.pointerId) finish(event.currentTarget);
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
          if (isSaving?.() || typeof active?.source === "number") event.preventDefault();
          else if (!active) start(event.currentTarget, "keyboard");
        },
        onKeyUp(event: RangeKey) {
          if (active?.source === "keyboard" && rangeKeys.has(event.key)) finish(event.currentTarget);
        },
        onFocus() { ignoreNativeChange = false; },
        onBlur: cancel,
        onChange(event: RangeTarget) {
          const next = event.currentTarget.valueAsNumber;
          if (active) showDraft(next);
          else if (!ignoreNativeChange) commit(next);
        },
      };
    },
  };
}
