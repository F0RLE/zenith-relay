import { expect, test } from "bun:test";
import type { SavedSource } from "@/api/connections/connections";
import { poolSourceHealth, savedSourceHealth } from "@/features/owner/connections/connectionHealth";

const catalog = { revision: "1", models: ["demo-model"] };
const serving = { revision: "1", state: "enabled", in_pool: false, draining: false } as const;
const saved: SavedSource = { id: "fixture", label: "API", credential_state: "stored", proxy_bound: false, verified_models: [], serving };
const savedCloud = { tone: "saved", label: "connections.sourceSaved" };
const inPoolCloud = { tone: "ready", label: "connections.inPool" };

test("an API appears in the pool only with both membership and catalog evidence", () => {
  const member = { ...saved, serving: { ...serving, in_pool: true } };
  expect(savedSourceHealth(member)).toEqual(savedCloud);
  expect(savedSourceHealth({ ...saved, observed_catalog: catalog })).toEqual(savedCloud);
  expect(savedSourceHealth({ ...member, observed_catalog: catalog })).toEqual(inPoolCloud);
});

test("saved and pool sources use verified evidence and keep pause, drain and errors distinct", () => {
  const verified = { ...saved, verified_models: catalog.models };
  const member = { ...serving, in_pool: true };
  expect(savedSourceHealth(saved)).toEqual(savedCloud);
  expect(poolSourceHealth(member, false)).toEqual(savedCloud);
  expect(savedSourceHealth(verified)).toEqual(savedCloud);
  expect(savedSourceHealth({ ...verified, serving: member })).toEqual(inPoolCloud);
  expect(poolSourceHealth(member, true)).toEqual(inPoolCloud);
  expect(savedSourceHealth({ ...verified, catalog_refresh_failed: true })).toEqual({ tone: "warning", label: "sourceCatalog.refreshFailed" });
  expect(savedSourceHealth({ ...saved, credential_state: "revoked", serving: null })).toEqual({ tone: "error", label: "connections.credentialRevoked" });
  const paused = { ...serving, state: "paused" } as const;
  expect(poolSourceHealth(paused, true)).toEqual({ tone: "disabled", label: "connections.paused" });
  expect(poolSourceHealth({ ...paused, draining: true }, true)).toEqual({ tone: "warning", label: "sourceServing.draining" });
});
