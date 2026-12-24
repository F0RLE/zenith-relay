import { useId, useLayoutEffect, useRef, useState, type ComponentType, type ReactNode } from "react";
import { LayoutGrid } from "@shared/ui/Icons";
import { useTranslation } from "react-i18next";
import type { LaunchApplication } from "@/features/relay/api/types";
import { Tabs } from "@/features/relay/components/Ui";
import { ApplicationLaunchSettings } from "./ApplicationLaunchPath";
import { ApplicationDirectory } from "./ApplicationDirectory";
import { applicationNavigation, type ApplicationItem } from "./applicationShortcuts";

export type IntegrationOption = ApplicationItem & { id: LaunchApplication; Component: ComponentType };

const storageKey = "relay.applicationShortcuts";

function readShortcuts(): unknown {
  try { return JSON.parse(localStorage.getItem(storageKey) ?? "null"); }
  catch { return null; }
}

export function IntegrationWorkspace({ items, apiMenu }: { items: readonly IntegrationOption[]; apiMenu: ReactNode }) {
  const { t } = useTranslation();
  const panelId = useId();
  const [selectedId, setSelectedId] = useState<string>();
  const [open, setOpen] = useState(false);
  const [saved, setSaved] = useState(readShortcuts);
  const trigger = useRef<HTMLButtonElement>(null);
  const workspace = useRef<HTMLElement>(null);
  const [compact, setCompact] = useState(false);
  // Match both the layout and the tab arrow keys to the space left by the app sidebar.
  useLayoutEffect(() => {
    const element = workspace.current;
    if (!element) return;
    const measure = () => setCompact(element.clientWidth < 680);
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(element);
    return () => observer.disconnect();
  }, []);
  const selected = items.find(item => item.id === selectedId) ?? items[0];
  if (!selected) return null;

  const Settings = selected.Component;
  const { overflow, pinned } = applicationNavigation(items, saved);
  const showDirectory = overflow && open;
  const save = (ids: string[]) => {
    setSaved(ids);
    try { localStorage.setItem(storageKey, JSON.stringify(ids)); }
    catch { /* Keep shortcuts usable for this session without storage. */ }
  };
  const close = (id: string) => {
    setSelectedId(id);
    setOpen(false);
    requestAnimationFrame(() => trigger.current?.focus());
  };

  return <section ref={workspace} className="application-workspace" aria-label={t("integrations.applications")}>
    {showDirectory ? <ApplicationDirectory items={items} pinned={pinned} current={selected.id} onSelect={close} onPin={save} /> : null}
    <div hidden={showDirectory} className={`integrations-category${compact ? " compact" : ""}`}>
      <div className="integrations-navigation">
        <div className="integration-picker">
          <h2>{t("integrations.applications")}</h2>
          {pinned.length ? <Tabs
            value={selected.id}
            panelId={panelId}
            orientation={compact ? "horizontal" : "vertical"}
            onChange={setSelectedId}
            label={t(overflow ? "integrations.quickAccess" : "integrations.applications")}
            {...(overflow ? { buttonGroup: () => ({}) } : {})}
            items={pinned.map(({ id, label, icon }) => ({ id, label, hint: label, icon: <img src={icon} alt="" /> }))}
          /> : null}
          {overflow ? <button ref={trigger} type="button" className="relay-button"
            aria-label={t("integrations.allApplications")} onClick={() => setOpen(true)}>
            <LayoutGrid aria-hidden />{t("integrations.showAll", { count: items.length })}
          </button> : null}
        </div>
        {apiMenu}
      </div>
      <section id={panelId} key={selected.id} className="integrations-settings"
        role={overflow ? "region" : "tabpanel"} aria-label={selected.label}>
        <ApplicationLaunchSettings application={selected.id} label={selected.label} />
        <Settings />
      </section>
    </div>
  </section>;
}
