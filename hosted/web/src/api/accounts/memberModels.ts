import { isHostedModelId } from "@shared/hosted/hostedModels";
import { control, isNonNilUuid, record } from "../control";
import { postOwnerOperation } from "../owner/ownerSession";
import { isNonnegativeI64 } from "../wireDecimal";

export type ModelFlag = { model: string; allowed: boolean };

export type MemberModels = {
  scope_id: string;
  source_revision: string;
  revision: string;
  items: ModelFlag[];
};

export type MemberModelsChange = {
  operation_id: string;
  scope_id: string;
  expected_source_revision: string;
  expected_revision: string;
  changes: ModelFlag[];
};

const invalid = (): never => { throw new Error("Invalid pool member models"); };

export function parseMemberModels(data: Record<string, unknown>): MemberModels {
  const { scope_id, source_revision, revision: version, items } = data;
  if (!isNonNilUuid(scope_id) || !isNonnegativeI64(source_revision) || !isNonnegativeI64(version)
    || !Array.isArray(items) || items.length > 384) return invalid();
  let previous = "";
  const flags = items.map((item: unknown) => {
    if (!record(item) || !isHostedModelId(item.model)
      || item.model <= previous || typeof item.allowed !== "boolean") return invalid();
    previous = item.model;
    return { model: item.model, allowed: item.allowed };
  });
  return { scope_id, source_revision, revision: version, items: flags };
}

function path(source: string) {
  if (!isNonNilUuid(source)) return invalid();
  return `admin/pools/members/${source}/models`;
}

export async function readMemberModels(source: string, signal: AbortSignal) {
  return parseMemberModels(await control(path(source), { signal }));
}

export function changeMemberModels(source: string, csrf: string, command: MemberModelsChange) {
  return postOwnerOperation(path(source), csrf, command);
}
