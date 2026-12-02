import { useEffect, useState } from "react";
import { readListings, textProtocolLabels, type Listing } from "../../api/catalog";
import { ControlError, observeControl } from "../../api/control";
import { CustomerModelsPage } from "./CustomerModelsPage";
import type { CustomerModel } from "./model";

export function PublishedModels() {
  const [rows, setRows] = useState<Listing[]>();
  const [failed, setFailed] = useState(false);
  const [reload, setReload] = useState(0);
  useEffect(() => observeControl(readListings,
    v => { setRows(v); setFailed(false); }, err => {
      if (err instanceof ControlError && err.status === 401) location.replace("/login");
      else { setRows(undefined); setFailed(true); }
    }), [reload]);
  const models = rows?.map((row): CustomerModel => ({
    id: row.model, name: row.model, protocols: [textProtocolLabels[row.protocol]], description: "", revision: row.revision,
    ...(row.publisher !== null && { publisher: row.publisher }),
    rates: { input: row.rates.input, output: row.rates.output, cacheRead: row.rates.cached },
    scheduledChange: row.scheduled_change,
    pricePublication: row.price_publication,
  }));
  if (failed) return <CustomerModelsPage state={{ kind: "unavailable", retry: () => {
    setFailed(false);
    setReload(n => n + 1);
  } }} />;
  return models ? <CustomerModelsPage models={models} /> : <CustomerModelsPage state={{ kind: "loading" }} />;
}
