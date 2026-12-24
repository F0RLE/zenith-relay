import { WorkspacePending } from "@/components/WorkspacePending";
import { useLocale } from "@/i18n/LocaleProvider";
import { FailureNotice } from "@shared/ui/FailureNotice";
import type { PoolMember } from "../livePool";
import { MemberModelList } from "./MemberModelControls";
import { PoolMemberDialog } from "./PoolMemberDialog";
import { SourceProbeSettings } from "@/features/owner/sources/SourceProbeSettings";
import { servingLabels, SourceServingStatus, type ServingAction } from "@/features/owner/sources/SourceServing";
import { useLiveMemberModels } from "./useLiveMemberModels";

export function LiveMemberEditor({ member, csrf, blocked, close, saved, change, workerEnabled }: {
  member: PoolMember; csrf: string; blocked: boolean; workerEnabled: boolean;
  close: () => void; saved: () => void; change: (action: Extract<ServingAction, "pause" | "resume">) => void;
}) {
  const { t } = useLocale();
  const [probeBusy, setProbeBusy] = useState(false);
  const { serving } = member;
  const { snapshot, models, publishers, busy, controls, dirty, error, readProblem, retry, canSave, save } = useLiveMemberModels({
    source: member.id, csrf, blocked, saved, inventoryRevision: serving.revision,
  });
  const pause = serving.state === "paused" ? "resume" : "pause";
  const settingsBlocked = blocked || busy || probeBusy || dirty || snapshot?.source_revision !== serving.revision;
  return <PoolMemberDialog name={member.label} close={close} save={() => void save()} busy={busy || probeBusy} canSave={canSave} retry={retry}
    models={snapshot ? <MemberModelList models={models} controls={controls} publishers={publishers} />
      : !readProblem && <WorkspacePending as="p" className="owner-member-empty" />}
    settings={<><div className="owner-member-setting">
        <SourceServingStatus view={serving} />
        {!serving.draining && <button type="button" className="relay-button" disabled={settingsBlocked}
          onClick={() => change(pause)}>{t(servingLabels[pause])}</button>}
    </div>
      <SourceProbeSettings source={member.id} csrf={csrf} blocked={settingsBlocked && !probeBusy}
        workerEnabled={workerEnabled} onBusy={setProbeBusy} />
    </>}
    feedback={(error || readProblem) && <FailureNotice message={<>
      {error && <div>{t(error)}</div>}
      {readProblem && readProblem !== error && <div>{t(readProblem)}</div>}
    </>} />} />;
}
import { useState } from "react";
