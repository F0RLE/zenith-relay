import { useEffect, useState } from "react";
import { catalogPollMs, ControlError, observeControl } from "@/api/control";
import { readModelStatus } from "@/api/models/modelStatus";
import { readPublicStatus } from "@/api/public/publicStatus";
import type { StatusPeriod, StatusSnapshot } from "./model";

type Audience = "customer" | "public";
type Result = { audience: Audience; period: StatusPeriod; reload: number; value?: StatusSnapshot; failed?: true };

export function useModelStatus(period: StatusPeriod, audience: Audience) {
  const [reload, setReload] = useState(0);
  const [result, setResult] = useState<Result>();
  useEffect(() => {
    const request = { audience, period, reload };
    const hours = period === "day" ? 24 : 168;
    const read = audience === "public" ? readPublicStatus : readModelStatus;
    return observeControl<StatusSnapshot>(signal => read(hours, signal), value => setResult({ ...request, value }), error => {
      setResult({ ...request, failed: true });
      if (audience === "customer" && error instanceof ControlError && error.status === 401) location.replace("/login");
    }, {
      pollMs: catalogPollMs,
      // Hide private rows when returning to the page, not on every visible timer tick.
      onResume: () => { if (audience === "customer") setResult(undefined); },
    });
  }, [audience, period, reload]);

  // Only a public snapshot can stay visible while another period loads. Keep its axis and tab with it.
  const current = result?.audience === audience && result.reload === reload
    && (result.period === period || (audience === "public" && result.value)) ? result : undefined;
  return {
    period: current?.period ?? period, result: current?.value, failed: current?.failed,
    refresh: () => setReload(n => n + 1),
  };
}
