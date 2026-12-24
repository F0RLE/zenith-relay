import { ControlError, ControlTransportError, InvalidControlResponse } from "@/api/control";
import type { MessageKey } from "@/i18n/types";

/** For reads only. In particular, a connection error says nothing about a write. */
export function readFailure(error: unknown): MessageKey {
  if (error instanceof DOMException && error.name === "TimeoutError") return "report.timeout";
  if (error instanceof InvalidControlResponse || error instanceof SyntaxError) return "read.invalid";
  if (error instanceof ControlTransportError) return "report.network";
  if (error instanceof ControlError) {
    if (error.status === 401 || error.status === 403) return "read.denied";
    if (error.status === 404 || error.status === 410) return "read.missing";
    if (error.status === 409) return "read.changed";
    if (error.status === 429) return "read.limited";
    if (error.status >= 500) return "read.server";
  }
  return "unavailable.server";
}

/** Use after operation-specific refusals. A lost reply does not imply rollback. */
export function changeFailure(error: unknown, fallback: MessageKey): MessageKey {
  if (error instanceof DOMException && error.name === "TimeoutError") return "change.timeout";
  if (error instanceof InvalidControlResponse) return "change.invalidReply";
  if (error instanceof ControlError) {
    if (error.status === 400 || error.status === 422) return "change.invalid";
    if (error.status === 403) return "change.denied";
    if (error.status === 404 || error.status === 410) return "read.missing";
    if (error.status === 409) return "change.conflict";
    if (error.status === 429) return "change.limited";
  }
  return fallback;
}
