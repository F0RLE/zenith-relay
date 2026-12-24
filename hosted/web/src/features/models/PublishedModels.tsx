import { useEffect, useEffectEvent, useRef, useState } from "react";
import { readListings, textProtocolLabels, type Listing } from "@/api/models/catalog";
import { catalogPollMs, ControlError, observeControl } from "@/api/control";
import { CustomerModelsPage } from "./CustomerModelsPage";
import { publishedPricing, type CustomerModel } from "./model";
import { refreshAtPublication } from "./publicationTime";
import { rememberRead, useWorkspaceReads } from "../app/WorkspaceReads";

export function PublishedModels({ target = null, active = true }: { target?: string | null; active?: boolean }) {
  const reads = useWorkspaceReads();
  const [rows, setRows] = useState(() => reads?.get("model-list") as Listing[] | undefined);
  const [failed, setFailed] = useState(false);
  const [reload, setReload] = useState(0);
  const priceDeadlines = useRef(new Map<string, number>());
  const scheduled = useRef(false);
  const pollWhen = useEffectEvent(() => active && !scheduled.current);
  useEffect(() => observeControl(readListings,
    v => { rememberRead(reads, "model-list", v); setRows(v); setFailed(false); }, err => {
      reads?.delete("model-list");
      if (err instanceof ControlError && err.status === 401) location.replace("/login");
      else { setRows(undefined); setFailed(true); }
    }, { pollMs: catalogPollMs, pollWhen }), [reads, reload]);
  useEffect(() => {
    if (!active || !rows) return;
    // Due listings disappear while the worker switches revisions. Retry briefly
    // without displaying a stale price or treating a withdrawal as a delay.
    const times: number[] = [];
    const deadlines = priceDeadlines.current;
    const now = Date.now() / 1000;
    for (const [model, at] of deadlines) {
      if (at > now || now - at > 60) deadlines.delete(model);
    }
    for (const { model, scheduled_change: plan } of rows) {
      if (plan?.action === "price") deadlines.set(model, plan.effective_at_s);
      else deadlines.delete(model);
      if (plan?.action === "withdraw") times.push(plan.effective_at_s);
    }
    const stop = refreshAtPublication([...times, ...deadlines.values()], () => setReload(n => n + 1));
    scheduled.current = !!stop;
    return () => { scheduled.current = false; stop?.(); };
  }, [active, rows]);
  const models = rows?.map((row): CustomerModel => ({
    id: row.model, name: row.model, protocols: [textProtocolLabels[row.protocol]],
    ...(row.publisher !== null && { publisher: row.publisher }),
    ...(row.formats && { formats: row.formats }),
    ...publishedPricing(row),
    publishedTariff: { terms: row.terms ?? row.rates, protocol: row.protocol },
    bandReferences: row.band_references,
    scheduledChange: row.scheduled_change,
    pricePublication: row.price_publication,
  }));
  if (failed) return <CustomerModelsPage state={{ kind: "unavailable", retry: () => {
    setFailed(false);
    setReload(n => n + 1);
  } }} />;
  return models ? <CustomerModelsPage models={models} target={target} active={active} /> : <CustomerModelsPage state={{ kind: "loading" }} />;
}
