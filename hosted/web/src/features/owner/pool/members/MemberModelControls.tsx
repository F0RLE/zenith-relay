import { useState, type ReactNode } from "react";
import { MemberModelList as SharedMemberModelList } from "@shared/models/MemberModelList";
import { groupModels } from "@shared/models/modelCatalog";
import { Tabs } from "@shared/ui/Tabs";
import { useLocale } from "@/i18n/LocaleProvider";
import type { MessageKey } from "@/i18n/types";
import "./owner-pool-member-editor.css";

export type ModelControls = {
  flags: ReadonlyMap<string, boolean>;
  disabled: boolean;
  change: (models: readonly string[], allowed: boolean) => void;
};

export function MemberEditorTabs<T extends string>({ id, label, tabs, active, select, disabled, orientation = "horizontal" }: {
  id: string; label: string; tabs: readonly { id: T; label: string; icon?: ReactNode; hint?: string }[]; active: T;
  select: (tab: T) => void; disabled?: boolean;
  orientation?: "vertical" | "horizontal";
}) {
  return <Tabs className="owner-member-tabs" idPrefix={id} panelId={`${id}-panel`} label={label} items={tabs}
    value={active} onChange={select} orientation={orientation} disabled={disabled} initialFocus />;
}

export function MemberModelList({ models, controls, publishers, nativeChatGpt = false, empty = "pool.noMemberModels", notice }: {
  models: readonly string[]; controls?: ModelControls | undefined;
  publishers?: ReadonlyMap<string, string | null> | undefined;
  nativeChatGpt?: boolean;
  empty?: MessageKey; notice?: MessageKey | undefined;
}) {
  const { t, locale } = useLocale();
  const [search, setSearch] = useState("");
  const label = t(controls ? "pool.allowedModels" : "pool.memberModels");
  const groups = groupModels(models, {
    metadata: model => ({ catalogProvider: publishers?.get(model) ?? null }),
    isNativeChatGpt: () => nativeChatGpt,
  });
  return <section className="owner-member-models owner-provider-models" aria-label={label}>
    <SharedMemberModelList groups={groups} search={search} onSearch={setSearch} locale={locale}
      controls={controls && { enabled: model => controls.flags.get(model), disabled: controls.disabled, change: controls.change }}
      labels={{
        title: label, search: t("pool.searchMemberModels"), other: t("modelCatalog.otherCompany"),
        empty: t(empty), noResults: t("pool.noMatchingModels"),
        allowGroup: group => t("pool.allowMemberModelGroup", { group }), allowModel: model => t("pool.allowMemberModel", { model }),
      }}
      classes={{ headingClass: "owner-member-model-heading", searchClass: "owner-member-search", groupClass: "owner-member-model-group",
        toggleClass: "owner-member-switch", emptyClass: "owner-member-empty", readonlyClass: "owner-member-readonly-model" }}
      notice={notice && <p className="owner-member-error" role="status">{t(notice)}</p>} />
  </section>;
}

export function MemberModelActions({ close, save, busy = false, canSave, retry = false, form }: {
  close: () => void; save?: () => void; busy?: boolean; canSave: boolean; retry?: boolean; form?: string | undefined;
}) {
  const { t } = useLocale();
  return <>
    {busy && <p className="sr-only" role="status">{t("unavailable.connecting")}</p>}
    <footer className="owner-member-footer">
      <button type="button" className="relay-button" disabled={busy} onClick={close}>{t("common.cancel")}</button>
      <button type={form ? "submit" : "button"} form={form} className="relay-button primary" disabled={!canSave} aria-disabled={busy || undefined}
        onClick={event => { if (busy) event.preventDefault(); else if (!form) save?.(); }}>{t(retry ? "common.retry" : "common.save")}</button>
    </footer>
  </>;
}
