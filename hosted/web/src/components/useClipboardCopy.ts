import { useCopyFeedback } from "@shared/hooks/useCopyFeedback";

export const writeClipboardText = (text: string) => navigator.clipboard.writeText(text);

export function useClipboardCopy(successDurationMs?: number) {
  return useCopyFeedback(writeClipboardText, successDurationMs);
}
