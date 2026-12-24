import type { ReactNode } from "react";
import "./overview-toolbar.css";

export function OverviewToolbar({ filter, periods, periodAction }: {
  filter?: ReactNode;
  periods: ReactNode;
  periodAction?: ReactNode;
}) {
  return <div className="overview-filters">
    {filter}
    <div className="overview-period">{periods}{periodAction}</div>
  </div>;
}
