import type { KeyboardEvent } from "react";

export function moveActionMenuFocus(event: KeyboardEvent<HTMLElement>) {
  const { key, currentTarget } = event;
  if (key !== "ArrowUp" && key !== "ArrowDown" && key !== "Home" && key !== "End") return;
  event.preventDefault();
  const buttons = [...currentTarget.querySelectorAll<HTMLButtonElement>("button:not(:disabled)")];
  if (!buttons.length) return;
  const index = buttons.findIndex(button => button === document.activeElement);
  const next = key === "Home" ? 0 : key === "End" ? buttons.length - 1
    : (index + (key === "ArrowDown" ? 1 : -1) + buttons.length) % buttons.length;
  buttons[next]?.focus();
}
