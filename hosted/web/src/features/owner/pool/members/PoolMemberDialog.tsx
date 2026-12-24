import { useState, type ReactNode } from "react";
import { Models, Settings, Wallet } from "@/components/Icons";
import { useLocale } from "@/i18n/LocaleProvider";
import { MemberModelActions } from "./MemberModelControls";
import { SourceEditorSheet } from "@/features/owner/sources/SourceEditorSheet";

export function PoolMemberDialog({ name, models, prices, settings, feedback, close, save, busy = false, canSave, retry, initialTab = "models" }: {
  name: string; models: ReactNode; prices?: ReactNode; settings: ReactNode; feedback?: ReactNode;
  close: () => void; save: () => void; busy?: boolean; canSave: boolean; retry?: boolean;
  initialTab?: "models" | "settings";
}) {
  const { t } = useLocale();
  const [tab, setTab] = useState<"models" | "prices" | "settings">(initialTab);
  return <SourceEditorSheet name={name} title={t("pool.editMember")} onClose={close} busy={busy}
    tabs={[
      { id: "models", label: t("pool.memberModels"), icon: <Models /> },
      ...(prices === undefined ? [] : [{ id: "prices" as const, label: t("ownerCatalog.tariff"), icon: <Wallet aria-hidden="true" /> }]),
      { id: "settings", label: t("pool.memberSettings"), icon: <Settings aria-hidden="true" /> },
    ]} active={tab} select={setTab}
    footer={<>{feedback}<MemberModelActions close={close} save={save} busy={busy} canSave={canSave} retry={retry ?? false} /></>}>
    <div hidden={tab !== "models"}>{models}</div>
    {tab === "prices" && prices}
    {tab === "settings" && settings}
  </SourceEditorSheet>;
}
