/** The dialog supplies canonical IDs; always save them in the backend's order. */
export function toggleReasoningLevel(supported: string[], selected: string[], level: string) {
  return supported.filter(candidate => selected.includes(candidate) !== (candidate === level));
}
