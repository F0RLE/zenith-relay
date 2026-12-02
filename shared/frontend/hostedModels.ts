export const maxHostedModelIdLength = 128;
export const maxHostedSourceModels = 128;

const hostedModelId = /^[A-Za-z0-9][A-Za-z0-9._:/-]*$/;

export function isHostedModelId(value: unknown): value is string {
  return typeof value === "string" && value.length <= maxHostedModelIdLength && hostedModelId.test(value);
}

/** Validate an exact, ascending wire list without sorting or folding case. */
export function isSortedHostedModelIds(value: unknown, limit: number): value is string[] {
  if (!Array.isArray(value) || value.length > limit) return false;
  let previous = "";
  for (const id of value) {
    if (!isHostedModelId(id) || id <= previous) return false;
    previous = id;
  }
  return true;
}
