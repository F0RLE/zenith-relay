import { useSyncExternalStore, type ComponentProps, type ReactNode } from "react";
import { OptionMenu } from "@/components/OptionMenu";
import { useLocale } from "@/i18n/LocaleProvider";
import type { MessageKey } from "@/i18n/types";
import { UsageFilterPopover } from "./UsageFilterPopover";

const compactFilterQuery = "(max-width: 639px)";
const compactFilters = () => matchMedia(compactFilterQuery).matches;

function subscribeToFilterLayout(notify: () => void) {
  const media = matchMedia(compactFilterQuery);
  media.addEventListener("change", notify);
  return () => media.removeEventListener("change", notify);
}

type Menu = ComponentProps<typeof OptionMenu>;
type Fields = "status" | "model" | "key" | "protocol" | "transport" | "accounting";
export type UsageControls = Record<Fields | "query", string>;

function FilterField({ caption, ...props }: Menu & { caption: boolean }) {
  const menu = <OptionMenu {...props} />;
  return caption ? <div className="usage-extra-field"><span aria-hidden="true">{props.label}</span>{menu}</div> : menu;
}

const fields = {
  status: ["usage.execution", "billing.allStatuses"], model: ["common.model", "usage.allModels"],
  key: ["common.apiKey", "usage.allKeys"], protocol: ["common.protocol", "usage.allProtocols"],
  transport: ["usage.transport", "usage.any"], accounting: ["usage.accounting", "connections.allStates"],
} as const satisfies Record<Fields, readonly [MessageKey, MessageKey]>;

export function UsageToolbar({ period, options, value, onChange, keyHint, searchLabel, searchMax, actions, reset }: {
  period: Menu; options: Record<Fields, Menu["options"]>; value: UsageControls;
  onChange: (field: keyof UsageControls, value: string) => void;
  keyHint?: string | undefined; searchLabel: MessageKey; searchMax?: number;
  actions?: ReactNode; reset: (() => void) | undefined;
}) {
  const { t } = useLocale();
  const compact = useSyncExternalStore(subscribeToFilterLayout, compactFilters, () => false);
  function filter(field: Fields, caption = compact) {
    const [label, all] = fields[field];
    return <FilterField caption={caption} label={t(label)} value={value[field]}
      {...(field === "key" && keyHint && { tooltip: keyHint })}
      options={[{ value: "", label: t(all), ...(caption && compact && { shortLabel: t("usage.all") }) }, ...options[field]]}
      onChange={next => onChange(field, next)} />;
  }
  const primary = <>{filter("status")}{filter("model")}{filter("key")}</>;
  const extraFields: Fields[] = ["protocol", "transport", "accounting"];
  const count = (compact ? [...extraFields, "status", "model", "key"] as const : extraFields)
    .filter(field => value[field] !== "").length;
  const extra = <UsageFilterPopover count={count} onReset={reset}>
    {compact && primary}
    {filter("protocol", true)}{filter("transport", true)}{filter("accounting", true)}
  </UsageFilterPopover>;
  const search = <input className="usage-filter-search" type="search" aria-label={t(searchLabel)} value={value.query}
    maxLength={searchMax} onChange={event => onChange("query", event.target.value)} placeholder={t("common.search")} />;
  return <div className="usage-filters usage-customer-filters">
    <OptionMenu {...period} />
    {compact ? <>
      <div className="usage-toolbar-actions">{actions}</div>
      <div className="usage-toolbar-search">{search}{extra}</div>
    </> : <>
      {primary}{search}
      <div className="usage-toolbar-actions">{extra}{actions}</div>
    </>}
  </div>;
}
