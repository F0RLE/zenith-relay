import { describe, expect, test } from "bun:test";
import {
  CLIENT_VERSION_CHECKS,
  checkClientVersions,
  readPinnedVersion,
} from "./check-client-versions.mjs";

describe("pinned partner client versions", () => {
  test("every check reads a version from its owning source file", async () => {
    for (const check of CLIENT_VERSION_CHECKS) {
      expect(await readPinnedVersion(check), check.name).toMatch(/^\d+\.\d+/);
    }
  });

  test("Muse build suffixes do not look like a new CLI release", async () => {
    const muse = CLIENT_VERSION_CHECKS.find((check) => check.id === "muse");
    const pinned = await readPinnedVersion(muse);
    const results = await checkClientVersions({
      clients: [muse],
      fetchUpstream: async () => `${pinned}-R99999.1`,
    });
    expect(results[0]).toMatchObject({ pinned, status: "up-to-date" });
  });

  test("outdated releases and upstream failures stay independent", async () => {
    const claude = CLIENT_VERSION_CHECKS.find((check) => check.id === "claude");
    const pinned = await readPinnedVersion(claude);
    const results = await checkClientVersions({
      clients: [claude, CLIENT_VERSION_CHECKS.find((check) => check.id === "devin")],
      fetchUpstream: async (check) => {
        if (check.id === "devin") throw new Error("synthetic outage");
        return `${pinned}.999`;
      },
    });
    expect(results[0]).toMatchObject({ pinned, status: "outdated" });
    expect(results[1]).toMatchObject({ status: "error", error: "synthetic outage" });
  });
});
