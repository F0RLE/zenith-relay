import { control, record, uuidText } from "./control";
import { confirmDesktopAction } from "./ownerSession";

const terminalStates = ["cancelled", "committed", "expired"] as const;
const states = ["awaiting_approval", "approved", ...terminalStates] as const;
type State = typeof states[number];
type Proxy = { endpoint: string; authenticated: boolean; binding_id?: string };
type CopyDetails = {
  operation: string;
  label: string;
  endpoint: string;
  proxy: Proxy | null;
};
export type CopyPreview = CopyDetails & { state: State; device: string; deviceRevision: string };
export type CopyRow = CopyPreview | (CopyDetails & { state: "conflict" });
const MAX_CODES = 8;
const MAX_CODE_LENGTH = 4096;
export const MAX_COPY_REVIEW_LENGTH = MAX_CODES * (MAX_CODE_LENGTH + 2);

export function sourceCopyCodes(input: string): string[] | null {
  if (input.length > MAX_COPY_REVIEW_LENGTH) return null;
  const codes = input.trim().split(/\r?\n/);
  return codes.length <= MAX_CODES && new Set(codes).size === codes.length
    && codes.every(code => code.length <= MAX_CODE_LENGTH && /^copy1\.(?:[0-9a-f]{2})+$/.test(code))
    ? codes : null;
}

export async function readSourceCopyFile(file: File): Promise<string | null> {
  if (!file.name.toLowerCase().endsWith(".txt") || file.size > MAX_COPY_REVIEW_LENGTH) return null;
  const codes = sourceCopyCodes(await file.text());
  return codes?.join("\n") ?? null;
}

function copyRequest(path: string, body: object, csrf: string) {
  return control("admin/source-copy" + path, {
    method: "POST",
    headers: { "content-type": "application/json", "x-relay-csrf": csrf },
    body: JSON.stringify(body),
  });
}

function preview(v: unknown): CopyRow {
  if (!record(v)) throw new Error("Invalid copy result");
  const p = v.plan;
  if (!record(p) || p.origin !== location.origin || typeof p.operation_id !== "string" || !uuidText.test(p.operation_id)
    || typeof p.label !== "string" || typeof p.endpoint !== "string"
    || (p.proxy !== null && (!record(p.proxy) || typeof p.proxy.endpoint !== "string" || typeof p.proxy.authenticated !== "boolean"
      || (p.proxy.binding_id !== undefined && (typeof p.proxy.binding_id !== "string" || !uuidText.test(p.proxy.binding_id))))))
    throw new Error("Invalid copy result");
  const details: CopyDetails = { operation: p.operation_id, label: p.label, endpoint: p.endpoint, proxy: p.proxy as Proxy | null };
  if (v.state === "conflict") return { ...details, state: "conflict" };
  const state = states.find(state => state === v.state);
  if (!state || typeof v.device_label !== "string" || typeof v.device_revision !== "string" || !/^[1-3]$/.test(v.device_revision))
    throw new Error("Invalid copy result");
  return { ...details, state, device: v.device_label, deviceRevision: v.device_revision };
}

export async function reviewSourceCopy(code: string, csrf: string) {
  return preview(await copyRequest("", { code }, csrf));
}

export async function reviewSourceCopies(codes: string[], csrf: string) {
  if (codes.length === 1 && codes[0]) return [{ code: codes[0], preview: await reviewSourceCopy(codes[0], csrf) }];
  const v = await copyRequest("/batch", { codes }, csrf);
  if (!Array.isArray(v.items) || v.items.length !== codes.length) throw new Error("Invalid copy result");
  const rows = v.items.map(preview);
  if (new Set(rows.map(row => row.operation)).size !== rows.length) throw new Error("Invalid copy result");
  return codes.map((code, index) => {
    const preview = rows[index];
    if (!preview) throw new Error("Invalid copy result");
    return { code, preview };
  });
}

function command(code: string, reviewed: CopyPreview) {
  return { code, operation_id: reviewed.operation, expected_device_revision: reviewed.deviceRevision };
}

export function approveSourceCopy(code: string, reviewed: CopyPreview, csrf: string) {
  return confirmDesktopAction("admin/source-copy", csrf, command(code, reviewed));
}

export async function cancelSourceCopy(code: string, reviewed: CopyPreview, csrf: string): Promise<CopyPreview> {
  const result = await copyRequest("/cancel", command(code, reviewed), csrf);
  const state = terminalStates.find(value => value === result.state);
  if (!state || result.operation_id !== reviewed.operation) throw new Error("Invalid copy result");
  return { ...reviewed, state };
}
