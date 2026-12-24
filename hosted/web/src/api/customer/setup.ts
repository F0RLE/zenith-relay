import { control, isUuid, InvalidControlResponse } from "../control";

export async function readCustomerSetup(workspace: string, signal: AbortSignal) {
  const { workspace_id, step, funding } = await control("account/setup", { signal });
  if (!isUuid(workspace_id) || workspace_id !== workspace ||
    (step !== "key" && step !== "connect" && step !== "request" && step !== "done" && step !== "unavailable") ||
    (funding !== "none" && funding !== "balance" && funding !== "top_up")) {
    throw new InvalidControlResponse("Invalid customer setup");
  }
  return { step, funding } as const;
}

export type CustomerSetup = Awaited<ReturnType<typeof readCustomerSetup>>;
