import { useCallback, useEffect, useRef, useState } from "react";

export type TotpPreview = { code: string; expiresAtMs: number; validFromMs?: number };
export type ReadTotpPreview = (secret: string) => Promise<TotpPreview | null>;

export function isTotpPreviewCurrent(preview: TotpPreview, nowMs: number) {
  return nowMs < preview.expiresAtMs && (preview.validFromMs === undefined || nowMs >= preview.validFromMs);
}

export function useTotpPreview(secret: string, read: ReadTotpPreview) {
  const [result, setResult] = useState<{ secret: string; value: TotpPreview } | null>(null);
  const latestSecret = useRef(secret);
  const refreshRef = useRef<() => Promise<TotpPreview | null>>(async () => null);
  latestSecret.current = secret;

  useEffect(() => {
    setResult(null);
    if (!secret.trim()) return;

    let cancelled = false;
    let timer: number | undefined;
    let pending: Promise<TotpPreview | null> | null = null;
    let retryDelay = 1_000;
    const current = () => !cancelled && latestSecret.current === secret && document.visibilityState === "visible";
    const refresh = (): Promise<TotpPreview | null> => {
      if (!current()) return Promise.resolve(null);
      if (pending) return pending;
      window.clearTimeout(timer);
      let delay: number | null = null;
      pending = Promise.resolve()
        .then(() => current() ? read(secret) : null)
        .then((preview) => {
          if (!current()) return null;
          const now = Date.now();
          if (!preview || !isTotpPreviewCurrent(preview, now)) {
            setResult(null);
            if (preview) delay = retryDelay;
            return null;
          }
          retryDelay = 1_000;
          delay = preview.expiresAtMs - now;
          setResult({ secret, value: preview });
          return preview;
        })
        .catch(() => {
          if (current()) setResult(null);
          delay = retryDelay;
          retryDelay = Math.min(30_000, retryDelay * 2);
          return null;
        })
        .finally(() => {
          pending = null;
          if (current() && delay != null) {
            timer = window.setTimeout(() => void refresh(), delay);
          }
        });
      return pending;
    };
    const resume = () => {
      window.clearTimeout(timer);
      if (document.visibilityState === "visible") void refresh();
      else setResult(null);
    };
    refreshRef.current = refresh;
    void refresh();
    document.addEventListener("visibilitychange", resume);
    window.addEventListener("focus", resume);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
      document.removeEventListener("visibilitychange", resume);
      window.removeEventListener("focus", resume);
    };
  }, [secret, read]);

  const refresh = useCallback(() => refreshRef.current(), []);
  return { preview: result?.secret === secret ? result.value : null, refresh };
}
