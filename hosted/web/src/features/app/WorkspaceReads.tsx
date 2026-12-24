import { createContext, useContext } from "react";

// Only projected, display-only reads opt in. This store dies with the authenticated shell.
export const WorkspaceReads = createContext<Map<string, unknown> | null>(null);

export function useWorkspaceReads() { return useContext(WorkspaceReads); }

export function rememberRead(reads: Map<string, unknown> | null, key: string, value: unknown) {
  if (!reads) return;
  reads.delete(key);
  if (reads.size >= 24) reads.delete(reads.keys().next().value!);
  reads.set(key, value);
}

export function forgetReadsWithPrefix(reads: Map<string, unknown> | null, prefix: string) {
  if (!reads) return;
  for (const key of reads.keys()) if (key.startsWith(prefix)) reads.delete(key);
}
