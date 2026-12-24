import { useCallback, useEffect, useRef, useState } from "react";

type CopyStatus = "idle" | "copied" | "failed";

export function useCopyFeedback(write: (text: string) => Promise<void>, successDurationMs?: number) {
  const [status, setStatus] = useState<CopyStatus>("idle");
  const attempt = useRef(0);
  const timeout = useRef<number | undefined>(undefined);

  const clearTimer = useCallback(() => {
    window.clearTimeout(timeout.current);
    timeout.current = undefined;
  }, []);
  const invalidate = useCallback(() => {
    attempt.current += 1;
    clearTimer();
  }, [clearTimer]);
  const reset = useCallback(() => {
    invalidate();
    setStatus("idle");
  }, [invalidate]);
  useEffect(() => invalidate, [invalidate]);

  async function copy(text: string) {
    const id = ++attempt.current;
    let result: Exclude<CopyStatus, "idle"> = "copied";
    try {
      await write(text);
    } catch {
      result = "failed";
    }
    if (id !== attempt.current) return;

    clearTimer();
    setStatus(result);
    if (result === "copied" && successDurationMs !== undefined) {
      timeout.current = window.setTimeout(() => {
        timeout.current = undefined;
        setStatus("idle");
      }, successDurationMs);
    }
    return result;
  }

  return { status, copy, reset };
}
