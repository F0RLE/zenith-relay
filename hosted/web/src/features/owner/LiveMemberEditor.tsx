import { useId, useState } from "react";
import { Dialog } from "../../components/Dialog";
import { useLocale } from "../../i18n/LocaleProvider";
import type { PoolMember } from "./livePool";
import { MemberEditorTabs, MemberModelActions, MemberModelList } from "./MemberModelControls";
import { servingLabels, SourceServingStatus, type ServingAction } from "./SourceServing";
import { useLiveMemberModels } from "./useLiveMemberModels";

const sections = ["models", "settings"] as const;
const labels = { models: "pool.memberModels", settings: "pool.memberSettings" } as const;

export function LiveMemberEditor({ member, csrf, blocked, close, saved, change }: {
  member: PoolMember; csrf: string; blocked: boolean;
  close: () => void; saved: () => void; change: (action: ServingAction) => void;
}) {
  const { t } = useLocale();
  const id = useId();
  const [section, setSection] = useState<typeof sections[number]>("models");
  const { serving } = member;
  const { snapshot, publishers, busy, controls, dirty, error, readFailed, retry, canSave, save } = useLiveMemberModels({
    source: member.id, csrf, blocked, saved, inventoryRevision: serving.revision,
  });
  const pause = serving.state === "paused" ? "resume" : "pause";
  const settingsBlocked = blocked || busy || dirty || snapshot?.source_revision !== serving.revision;
  return <Dialog className="owner-member-dialog live-member-dialog" title={t("pool.editMember")} onClose={close} dismissible={!busy}>
    <div className="owner-member-identity"><span data-relay-tooltip={member.label}>{member.label}</span></div>
    <MemberEditorTabs id={id} label={t("pool.editMember")} tabs={sections.map(value => ({ id: value, label: t(labels[value]) }))}
      active={section} select={setSection} disabled={busy} />
    <div key={section} className="owner-member-panel" role="tabpanel" aria-labelledby={`${id}-${section}`} id={`${id}-panel`}>
      {section === "models" ? snapshot ? <MemberModelList models={snapshot.items.map(row => row.model)} controls={controls} publishers={publishers} />
        : !readFailed && <p className="owner-member-empty" role="status">{t("unavailable.connecting")}</p>
      : <div className="button-row live-member-settings">
        <SourceServingStatus view={serving} />
        {!serving.draining && <button type="button" className="relay-button" disabled={settingsBlocked}
          onClick={() => change(pause)}>{t(servingLabels[pause])}</button>}
        <button type="button" className="relay-button" aria-haspopup="dialog" disabled={settingsBlocked}
          onClick={() => change("park")}>{t(servingLabels.park)}</button>
      </div>}
    </div>
    {error && <p className="owner-member-error" role="alert">{t(error)}</p>}
    <MemberModelActions close={close} save={() => void save()} busy={busy} canSave={canSave} retry={retry} />
  </Dialog>;
}
