import type { ReactNode } from "react";
import { useLocale } from "@/i18n/LocaleProvider";
import type { MessageKey } from "@/i18n/types";
import { WorkspaceTitle } from "@/features/app/WorkspaceTitle";

export function OwnerSectionHeader<T extends string>({ title, group, tabs, tab, select, action, wrapControls = false }: {
  title: MessageKey; group: MessageKey;
  tabs: readonly (readonly [T, MessageKey])[]; tab: T; select: (tab: T) => void; action?: ReactNode;
  wrapControls?: boolean;
}) {
  const { t } = useLocale();
  const controls = <>
    <div className="relay-page-navigation"><div className="relay-tabs" role="group" aria-label={t(group)}>
      {tabs.map(([id, label]) => <button key={id} className={tab === id ? "active" : ""} type="button"
        aria-pressed={tab === id} onClick={() => select(id)}>{t(label)}</button>)}
    </div></div>
    {action && <div className="relay-page-actions" key={tab}>{action}</div>}
  </>;
  return <header className={`relay-page-header relay-workspace-header owner-section-header${wrapControls ? " owner-section-wrap" : ""}`}>
    <WorkspaceTitle>{t(title)}</WorkspaceTitle>
    {wrapControls ? <div className="owner-section-controls">{controls}</div> : controls}
  </header>;
}
