import { useEffect, useRef, useState } from "react";
import type { ReadEmailCode } from "./emailCode";

// Changing the link replaces the row even when the mailbox is unchanged.
export function useEmailCode(email: string, link: string, read: ReadEmailCode) {
  // undefined until the first response; null when a manual retry is needed.
  const [code, setCode] = useState<string | null>();
  const [loading, setLoading] = useState(true);
  const refresh = useRef<() => void>(() => {});

  useEffect(() => {
    let cancelled = false;
    let pending = false;
    let timer: number;

    function schedule(delay: number) {
      timer = window.setTimeout(() => {
        if (document.hidden) schedule(10_000);
        else void load(false);
      }, delay);
    }

    async function load(manual: boolean) {
      if (cancelled || pending) return;
      window.clearTimeout(timer);
      pending = true;
      if (manual) setLoading(true);
      let result: string | null = null;
      try {
        result = (await read(email, link))?.trim() || null;
      } catch {
        // Never display a provider response. A failed lookup waits for a manual retry.
      }
      if (cancelled) return;
      pending = false;
      setCode(result);
      setLoading(false);
      if (result) schedule(10_000);
    }

    refresh.current = () => void load(true);
    schedule(350);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [email, link, read]);

  return { code, loading, refresh: () => refresh.current() };
}
