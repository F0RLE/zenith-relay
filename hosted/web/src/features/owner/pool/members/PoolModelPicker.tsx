import type { SavedSource } from "@/api/connections/connections";
import { HostedPoolAddDialog } from "./HostedPoolAddDialog";
import { inventoryForPool } from "../livePool";
import { useOwnerRules } from "@/features/owner/models/useOwnerRules";

export function SourcePoolAdmission({ source, csrf, stale, close, admitted }: {
  source: SavedSource; csrf: string; stale: boolean; close: () => void; admitted: () => void;
}) {
  const { rows, blocked, busy, admit, feedback } = useOwnerRules(csrf, admitted);
  return <HostedPoolAddDialog onlySource={source} candidates={rows && inventoryForPool(rows).candidates}
    blocked={stale || blocked} busy={busy} close={close} admit={rules => { void admit(rules); }} feedback={feedback} />;
}
