import { expect, test } from "bun:test";
import { checkApplications, shouldGuide } from "@/features/relay/shell/setupProgress";

test("first setup respects existing installations, dismissal and interrupted setup", () => {
  const empty = { accounts: [], sources: [] };
  const saved = { accounts: [{ id: "synthetic" }], sources: [] };
  expect(shouldGuide(empty, "", "")).toBe(true);
  expect(shouldGuide(empty, "", "off")).toBe(false);
  expect(shouldGuide(saved, "", "")).toBe(false);
  expect(shouldGuide({ ...empty, sources: [{}] }, "", "")).toBe(false);
  expect(shouldGuide(saved, "", "check:synthetic")).toBe(true);
  expect(shouldGuide(saved, "", "connect:removed")).toBe(false);
  expect(shouldGuide(saved, "off", "connect:synthetic")).toBe(false);
  expect(shouldGuide(saved, "active", "off")).toBe(true);
});

test("a connected app needs a compatible text route under its selected policy", async () => {
  const { signal } = new AbortController();
  expect(await checkApplications(async () => ({
    reconnectRequired: true, policy: "auto", available: ["auto", "responses"],
  }), signal)).toBe("connect");
  expect(await checkApplications(async () => ({
    reconnectRequired: false, policy: "messages", available: ["auto", "responses"],
  }), signal)).toBe("models");
  expect(await checkApplications(async app => {
    if (app === "chatgpt") throw new Error("Unreadable profile");
    return { reconnectRequired: app !== "opencode", policy: "auto", available: ["auto", "responses"] };
  }, signal)).toBe("ready");
  expect(await checkApplications(async () => { throw new Error("Unreadable profile"); }, signal)).toBe("retry");
});

test("closing the guide stops checking remaining applications", async () => {
  const controller = new AbortController();
  const checked: string[] = [];
  await checkApplications(async app => {
    checked.push(app);
    controller.abort();
    return { reconnectRequired: true, policy: "auto", available: ["auto"] };
  }, controller.signal);
  expect(checked).toEqual(["chatgpt"]);
});
