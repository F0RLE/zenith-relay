import { memo, type ComponentProps } from "react";
import { useRowAction } from "@shared/hooks/useRowAction";
import { Activity, ChevronRight, Search } from "@/components/Icons";
import { Pagination } from "@/components/Pagination";
import { WorkspaceEmpty } from "@/components/WorkspaceEmpty";
import { useLocale } from "@/i18n/LocaleProvider";
import { RequestTable, type RequestRow, type RequestTableLayout } from "./RequestTable";

export type UsageRow = RequestRow;
type Pager = Omit<Parameters<typeof Pagination>[0], "label">;

const RequestAction = memo(function RequestAction({ id, href, open }: {
  id: string; href: string | undefined; open: (id: string) => void;
}) {
  const { t } = useLocale();
  const action = { className: "icon-button request-details-trigger", "aria-haspopup": "dialog" as const };
  return href
    ? <a {...action} href={href} aria-label={t("usage.requestDetailsId", { id })} onClick={event => {
      if (event.button !== 0 || event.ctrlKey || event.metaKey || event.shiftKey || event.altKey) return;
      event.preventDefault();
      open(id);
    }}><ChevronRight aria-hidden="true" /></a>
    : <button {...action} type="button" aria-label={`${t("usage.moreDetails")}: ${id}`} onClick={() => open(id)}>
      <ChevronRight aria-hidden="true" />
    </button>;
});

export function UsageResults({ rows, filtered, empty, pager, onOpen, requestHref, layout }: {
  rows: readonly UsageRow[]; filtered: boolean; pager?: Pager | undefined; onOpen: (id: string) => void;
  empty?: ComponentProps<typeof WorkspaceEmpty> | undefined; requestHref?: (id: string) => string;
  layout?: RequestTableLayout;
}) {
  const { t } = useLocale();
  const open = useRowAction(onOpen);
  return <>
    <h2 className="sr-only">{t("common.requests")}</h2>
    {rows.length === 0 ? <WorkspaceEmpty {...(empty ?? { icon: filtered ? Search : Activity,
      title: t("usage.noRequestsFound"), description: filtered ? t("usage.changeTheCriteriaOrResetFilters") : undefined })} />
      : <div className="table-shell"><div className="table-scroll" role="region" aria-label={t("usage.usageTable")}>
        <RequestTable {...(layout && { layout })} rows={rows}
          action={id => <RequestAction id={id} href={requestHref?.(id)} open={open} />} />
      </div></div>}
    {pager && (pager.count > 0 || pager.cursor) && <Pagination label={t("usage.usagePages")} {...pager} />}
  </>;
}
