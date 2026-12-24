import { useId, useRef, useState, type FormEvent, type ReactNode } from "react";
import { isUuid } from "@/api/control";
import type { OwnerUsageView } from "@/api/owner/ownerUsage";
import { executions, isExecution } from "@/api/usage/usageReport";
import { Calendar, RotateCcw, Search } from "@/components/Icons";
import { OptionMenu } from "@/components/OptionMenu";
import { useLocale } from "@/i18n/LocaleProvider";
import { WorkspaceTitle } from "@/features/app/WorkspaceTitle";
import { usagePeriodOptions } from "@/features/usage/period";
import { localInterval, ReportRefreshButton } from "@/features/usage/ReportTools";
import "@/features/usage/usage-filters.css";
import { executionLabel } from "./ownerUsageDisplay";
import type { OwnerReportReads } from "./OwnerReports";

type View = OwnerUsageView;
type Choices = Awaited<ReturnType<OwnerReportReads["usage"]>>["choices"];
const periods = { "24h": 24, week: 168, month: 720, all: 0 } as const;
const availablePeriods = ["24h", "week", "month", "all"] as const;

export function OwnerUsageHeader({ view, choose, loading, refresh, exportButton }: {
  view: View; choose: (view: View) => void; loading: boolean; refresh: () => void; exportButton: ReactNode;
}) {
  const { t, locale } = useLocale();
  const hours = "hours" in view.window ? view.window.hours : undefined;
  const period = availablePeriods.find(value => periods[value] === hours) ?? "interval";
  const interval = "from" in view.window ? localInterval(view.window.from, view.window.to, locale, true) : undefined;
  const options = [
    ...(interval ? [{ value: "interval", label: t("ownerUsage.selectedInterval"), detail: interval }] : []),
    ...usagePeriodOptions(t, availablePeriods),
  ].map(option => ({ ...option, icon: <Calendar aria-hidden="true" /> }));
  return <header className="relay-page-header relay-workspace-header">
    <WorkspaceTitle>{t("nav.usage")}</WorkspaceTitle>
    <div className="owner-usage-heading-controls">
      <OptionMenu label={t("usage.periodUtc")} value={period} options={options} listClassName="owner-usage-period-options"
        {...(interval && { tooltip: interval })}
        onChange={value => {
          if (Object.hasOwn(periods, value)) choose({ ...view, window: { hours: periods[value as keyof typeof periods] } });
        }} />
      <div className="owner-usage-actions">
        <ReportRefreshButton label={t("usage.refreshUsage")} blocked={loading} onRefresh={refresh} />
        {exportButton}
      </div>
    </div>
  </header>;
}

export function OwnerUsageControls({ view, choices, choose, reset, openRequest }: {
  view: View; choices: Choices; choose: (view: View) => void; reset: (() => void) | undefined; openRequest: (id: string) => void;
}) {
  const { t } = useLocale();
  const models = [...new Set([...(choices?.models ?? []), ...(view.model ? [view.model] : [])])];
  const sources = (choices?.sources ?? []).map(source => ({ value: source.id, label: source.name }));
  if (view.source && !sources.some(source => source.value === view.source)) sources.push({ value: view.source, label: view.source });
  return <div className="usage-filters owner-usage-toolbar">
    <OptionMenu label={t("ownerUsage.issues")} value={view.errors ? "errors" : ""}
      options={[{ value: "", label: t("ownerUsage.allRequests") }, { value: "errors", label: t("ownerUsage.onlyIssues") }]}
      onChange={value => choose({ ...view, errors: value === "errors" })} />
    <OptionMenu label={t("usage.execution")} value={view.execution ?? ""}
      options={[{ value: "", label: t("billing.allStatuses") }, ...executions.map(value => ({ value, label: t(executionLabel[value]) }))]}
      onChange={value => choose({ ...view, execution: isExecution(value) ? value : undefined })} />
    <OptionMenu label={t("common.model")} value={view.model ?? ""}
      options={[{ value: "", label: t("usage.allModels") }, ...models.map(value => ({ value, label: value }))]}
      onChange={value => choose({ ...view, model: value || undefined })} />
    <OptionMenu label={t("ownerUsage.source")} value={view.source ?? ""}
      options={[{ value: "", label: t("ownerUsage.allSources") }, ...sources]}
      onChange={value => choose({ ...view, source: value || undefined })} />
    <RequestLookup openRequest={openRequest} reset={reset} />
  </div>;
}

function RequestLookup({ openRequest, reset }: { openRequest: (id: string) => void; reset: (() => void) | undefined }) {
  const { t } = useLocale();
  const errorId = useId();
  const search = useRef<HTMLButtonElement>(null);
  const [invalid, setInvalid] = useState(false);
  function lookup(e: FormEvent<HTMLFormElement>) {
    e.preventDefault();
    const field = e.currentTarget.elements.namedItem("request") as HTMLInputElement;
    const requestId = field.value.trim().toLowerCase();
    if (!isUuid(requestId)) { setInvalid(true); field.focus(); }
    else openRequest(requestId);
  }
  return <div className="owner-request-controls">
    <form className="owner-request-lookup" onSubmit={lookup}>
      <label><span className="sr-only">{t("ownerUsage.requestId")}</span>
        <input name="request" type="search" placeholder={t("ownerUsage.requestId")} maxLength={48} autoComplete="off"
          spellCheck={false} aria-invalid={invalid || undefined} aria-describedby={invalid ? errorId : undefined}
          onChange={() => setInvalid(false)} /></label>
      <button ref={search} className="icon-button" type="submit" aria-label={t("ownerUsage.findRequest")}
        data-relay-tooltip={t("ownerUsage.findRequest")}><Search aria-hidden="true" /></button>
      {invalid && <small id={errorId} role="alert">{t("ownerUsage.invalidId")}</small>}
    </form>
    {reset && <button type="button" className="icon-button" aria-label={t("usage.resetFilters")}
      data-relay-tooltip={t("usage.resetFilters")} onClick={() => {
        reset();
        search.current?.focus({ preventScroll: true });
      }}><RotateCcw aria-hidden="true" /></button>}
  </div>;
}
