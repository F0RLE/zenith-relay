import { useRef, useState } from "react";
import { ControlError } from "@/api/control";
import type { PriceTiming } from "@/api/models/catalog";
import { cancelPublication, retimePrice, type ModelPublication } from "@/api/models/publications";
import { redirectOnOwnerUnauthorized } from "@/api/owner/ownerNavigation";
import { formatModelPrice } from "@/features/models/model";
import { priceChange } from "@/features/models/priceChange";
import { rateComponentLabel } from "@/features/models/priceLabels";
import { useLocale } from "@/i18n/LocaleProvider";
import { localPublicationTime } from "@/features/models/publicationTime";
import type { MessageKey } from "@/i18n/types";
import type { AccountSupplyContext } from "./AccountSupply";
import { TimingFields, usePriceTiming } from "./PriceTiming";

export function PendingModelPrice({ publication, after, csrf, disabled, editPricing }: {
  publication: ModelPublication; after: number; csrf: string; disabled: boolean; editPricing: AccountSupplyContext["editPricing"];
}) {
  const { t, locale } = useLocale();
  const { pending, model, terms, protocol } = publication;
  const [editing, setEditing] = useState(false);
  const [error, setError] = useState<MessageKey>();
  const operation = useRef<{ signature: string; id: string } | undefined>(undefined);
  const state = usePriceTiming(pending?.effective_at_s, !!pending?.recipients);
  if (!pending) return null;
  const time = <time dateTime={new Date(pending.effective_at_s * 1000).toISOString()}>
    {localPublicationTime(pending.effective_at_s, locale)}
  </time>;
  if (pending.action !== "price") return <p className="owner-catalog-note">{t("catalog.withdrawalScheduled")} · {time}</p>;
  const changes = priceChange({ ...pending, model, ...(protocol && { protocol }),
    previous_terms: terms ?? publication.rates }, after).bands[0]?.rows.filter(row => row.direction !== "same");
  const plan = { id: pending.id, revision: publication.revision };
  const blocked = disabled || pending.due;
  async function submit(action: PriceTiming | "cancel") {
    if (blocked) return;
    const signature = JSON.stringify([plan, action]);
    if (operation.current?.signature !== signature) operation.current = { signature, id: crypto.randomUUID() };
    const id = operation.current.id;
    setError(undefined);
    try {
      await editPricing(() => action === "cancel"
        ? cancelPublication(csrf, id, model, plan) : retimePrice(csrf, id, publication, action));
    } catch (e) {
      if (!redirectOnOwnerUnauthorized(e)) setError(e instanceof ControlError && e.status === 409
        ? e.code === "price_time_past" ? "catalog.futureTime" : "catalog.publicationChanged" : "catalog.retry");
    }
  }
  return <section className="price-plan" aria-label={t("catalog.priceScheduled")}>
    <header><strong>{t("ownerCatalog.scheduled")}</strong>{time}</header>
    <dl>{changes?.map(({ component, from, to }) => <div key={component} data-component={component}>
      <dt>{rateComponentLabel(component, t)}</dt>
      <dd>{from !== null && <><del>{formatModelPrice(from, locale)}</del> → </>}
        <bdi>{formatModelPrice(to, locale)}</bdi></dd>
    </div>)}</dl>
    {pending.due ? <small>{t("catalog.publicationDue")}</small> : <div className="price-plan-actions">
      <TimingFields state={state} disabled={blocked} editing={editing} />
      {editing ? <>
        <button className="relay-button" type="button" disabled={blocked} onClick={() => setEditing(false)}>{t("common.cancel")}</button>
        <button className="relay-button primary" type="button" disabled={blocked || !state.timing}
          onClick={() => state.timing && void submit(state.timing)}>{t("common.save")}</button>
      </> : <>
        <button className="relay-button price-plan-cancel" type="button" disabled={blocked}
          onClick={() => void submit("cancel")}>{t("ownerNotices.cancelPlan")}</button>
        <button className="relay-button" type="button" disabled={blocked}
          onClick={() => setEditing(true)}>{t("catalog.reschedule")}</button>
        <button className="relay-button primary" type="button" disabled={blocked}
          onClick={() => void submit({ mode: "now", notify: state.notify })}>{t("catalog.applyNow")}</button>
      </>}
    </div>}
    {error && <small role="alert">{t(error)}</small>}
  </section>;
}
