import { useCopyFeedback } from "@shared/hooks/useCopyFeedback";
import { copyText } from "./clipboard";

export function useClipboardCopy() {
  const { status, copy, reset } = useCopyFeedback(copyText, 1_500);
  return { copy, copied: status === "copied", failed: status === "failed", reset };
}
