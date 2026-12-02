import { useEffect, useState } from "react";
import { ControlError, observeControl } from "../../api/control";
import { readModelStatus, type ModelStatusSnapshot } from "../../api/modelStatus";
import type { StatusPeriod } from "./history";

type Result = { key: string; value?: ModelStatusSnapshot; failed?: true };

export function useModelStatus(live: boolean, period: StatusPeriod) {
  const [reload, setReload] = useState(0);
  const [result, setResult] = useState<Result>();
  const key = `${period}:${reload}`;
  useEffect(() => {
    if (!live) return;
    const controller = new AbortController();
    const stop = observeControl(() => {
      setResult({ key }); // Never show previously granted rows during reauthorization.
      return readModelStatus(period === "day" ? 24 : 168, controller.signal);
    }, value => setResult({ key, value }), error => {
      setResult({ key, failed: true });
      if (error instanceof ControlError && error.status === 401) location.replace("/login");
    });
    return () => { stop(); controller.abort(); };
  }, [live, period, key]);
  const current = result?.key === key ? result : undefined;
  return { result: current?.value, failed: current?.failed, refresh: () => setReload(n => n + 1) };
}
