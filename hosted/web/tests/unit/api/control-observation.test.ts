import { afterEach, beforeEach, expect, mock, test } from "bun:test";
import { ControlError, createControlReadGate, observeControl, readControlOnce } from "@/api/control";

const browser = Object.assign(new EventTarget(), { clearInterval, setInterval });
const page = Object.assign(new EventTarget(), { hidden: false });

beforeEach(() => {
  page.hidden = false;
  Object.assign(globalThis, { window: browser, document: page });
});
afterEach(() => {
  Reflect.deleteProperty(globalThis, "window");
  Reflect.deleteProperty(globalThis, "document");
});

test.each(["resolved", "rejected"] as const)("one-time cleanup aborts the read and ignores late %s results", async outcome => {
  const pending = Promise.withResolvers<string>();
  const read = mock((_signal: AbortSignal) => pending.promise);
  const updated = mock(), failed = mock();
  const stop = readControlOnce(read, updated, failed);
  const signal = read.mock.calls[0]![0];
  expect(signal.aborted).toBe(false);
  stop();
  expect(signal.aborted).toBe(true);
  if (outcome === "resolved") pending.resolve("retired snapshot");
  else pending.reject(new ControlError(401));
  await Promise.resolve();
  expect(updated).not.toHaveBeenCalled();
  expect(failed).not.toHaveBeenCalled();
});

test("one-time reads deliver live results and do not repeat on focus", async () => {
  const pending = Promise.withResolvers<string>();
  const read = mock(() => pending.promise);
  const updated = mock(), failed = mock();
  const stop = readControlOnce(read, updated, failed);
  try {
    pending.resolve("active snapshot");
    await Promise.resolve();
    expect(updated).toHaveBeenCalledWith("active snapshot");
    expect(failed).not.toHaveBeenCalled();
    browser.dispatchEvent(new Event("focus"));
    page.dispatchEvent(new Event("visibilitychange"));
    expect(read).toHaveBeenCalledTimes(1);
  } finally { stop(); }
});

test("one-time reads report a deadline as a failure, not cleanup", async () => {
  const completed = Promise.withResolvers<unknown>();
  const updated = mock();
  const stop = readControlOnce(
    signal => new Promise<string>((_, reject) => signal.addEventListener("abort", () => reject(signal.reason), { once: true })),
    updated, completed.resolve, { timeoutMs: 1 },
  );
  try {
    expect(await completed.promise).toMatchObject({ name: "TimeoutError" });
    expect(updated).not.toHaveBeenCalled();
  } finally { stop(); }
});

test.each(["save", "refresh", "unmount"] as const)("ignores both outcomes of a read invalidated by %s", async reason => {
  for (const reject of [false, true]) {
    const pending = Promise.withResolvers<string>();
    const reload = mock();
    const gate = createControlReadGate(reload);
    const updated = mock(), failed = mock();
    const read = mock((_signal: AbortSignal) => pending.promise);
    const stop = observeControl(read, updated, failed, { gate });
    const signal = read.mock.calls[0]![0];
    try {
      expect(signal.aborted).toBe(false);
      if (reason === "save") {
        expect(gate.startWrite()).toBe(true);
        expect(gate.startWrite()).toBe(false);
        gate.finishWrite();
      } else if (reason === "refresh") {
        gate.refresh();
        expect(reload).toHaveBeenCalledTimes(1);
      } else {
        stop();
        expect(signal.aborted).toBe(true);
        browser.dispatchEvent(new Event("focus"));
        page.dispatchEvent(new Event("visibilitychange"));
        expect(read).toHaveBeenCalledTimes(1);
      }

      if (reject) pending.reject(new ControlError(401));
      else pending.resolve("old snapshot");
      await Promise.resolve();
      expect(updated).not.toHaveBeenCalled();
      expect(failed).not.toHaveBeenCalled();
    } finally { stop(); }
  }
});

test("a requested refresh waits for the write and then reports the current response", async () => {
  const loaded = Promise.withResolvers<string>();
  const expired = Promise.withResolvers<string>();
  const read = mock(() => loaded.promise).mockImplementationOnce(() => loaded.promise)
    .mockImplementationOnce(() => expired.promise);
  const reload = mock();
  const gate = createControlReadGate(reload);
  const updated = mock(), failed = mock();
  gate.startWrite();
  let stop = observeControl(read, updated, failed, { gate });
  try {
    browser.dispatchEvent(new Event("focus"));
    gate.refresh();
    gate.refresh();
    expect(read).not.toHaveBeenCalled();
    expect(reload).not.toHaveBeenCalled();

    gate.finishWrite();
    expect(reload).toHaveBeenCalledTimes(1);
    stop();
    stop = observeControl(read, updated, failed, { gate });
    browser.dispatchEvent(new Event("focus"));
    expect(read).toHaveBeenCalledTimes(1);
    loaded.resolve("new snapshot");
    await Promise.resolve();
    expect(updated).toHaveBeenCalledWith("new snapshot");

    page.hidden = true;
    browser.dispatchEvent(new Event("focus"));
    expect(read).toHaveBeenCalledTimes(1);
    page.hidden = false;
    page.dispatchEvent(new Event("visibilitychange"));
    expect(read).toHaveBeenCalledTimes(2);
    const unauthorized = new ControlError(401);
    expired.reject(unauthorized);
    await Promise.resolve();
    expect(failed).toHaveBeenCalledTimes(1);
    expect(failed).toHaveBeenCalledWith(unauthorized);
  } finally { stop(); }
});

test("reconnect does not repeat non-polling reads that can extend a session", async () => {
  const read = mock(async () => "active");
  const stop = observeControl(read, mock(), mock());
  try {
    await Promise.resolve();
    browser.dispatchEvent(new Event("online"));
    expect(read).toHaveBeenCalledTimes(1);
  } finally { stop(); }
});

test("polling pauses while hidden and coalesces paired resume events, not a new visit or reconnect", async () => {
  const read = mock(async () => "active");
  const stop = observeControl(read, mock(), mock(), { pollMs: 60_000 });
  try {
    await Promise.resolve();
    page.hidden = true;
    page.dispatchEvent(new Event("visibilitychange"));
    browser.dispatchEvent(new Event("focus"));
    expect(read).toHaveBeenCalledTimes(1);
    page.hidden = false;
    for (const event of ["focus", "visibilitychange", "focus"]) {
      (event === "focus" ? browser : page).dispatchEvent(new Event(event));
      await Promise.resolve(); // Even a very fast response must not trigger a second read.
    }
    expect(read).toHaveBeenCalledTimes(2);
    browser.dispatchEvent(new Event("blur"));
    browser.dispatchEvent(new Event("focus"));
    await Promise.resolve();
    expect(read).toHaveBeenCalledTimes(3);
    browser.dispatchEvent(new Event("online"));
    expect(read).toHaveBeenCalledTimes(4);
  } finally { stop(); }
});

test("a private view can revalidate on every resume even after a paired event", async () => {
  const onResume = mock();
  const stop = observeControl(async () => "private", mock(), mock(), { pollMs: 60_000, onResume });
  try {
    await Promise.resolve();
    page.dispatchEvent(new Event("visibilitychange"));
    await Promise.resolve();
    browser.dispatchEvent(new Event("focus"));
    expect(onResume).toHaveBeenCalledTimes(2);
  } finally { stop(); }
});

test("reconnect supersedes the pre-outage read and never applies its late rejection", async () => {
  const before = Promise.withResolvers<string>(), after = Promise.withResolvers<string>();
  const read = mock((_signal: AbortSignal) => after.promise).mockImplementationOnce(() => before.promise);
  const updated = mock(), failed = mock();
  const stop = observeControl(read, updated, failed, { pollMs: 60_000 });
  try {
    browser.dispatchEvent(new Event("online"));
    expect(read.mock.calls[0]![0].aborted).toBe(true);
    expect(read).toHaveBeenCalledTimes(2);
    before.reject(new ControlError(401));
    await Promise.resolve();
    browser.dispatchEvent(new Event("focus"));
    expect(read).toHaveBeenCalledTimes(2);
    after.resolve("new");
    await Promise.resolve();
    expect(updated.mock.calls).toEqual([["new"]]);
    expect(failed).not.toHaveBeenCalled();
  } finally { stop(); }
  browser.dispatchEvent(new Event("online"));
  expect(read).toHaveBeenCalledTimes(2);
});

test("reconnect does not bypass hidden pages, writes or the server retry floor", async () => {
  const gate = createControlReadGate(mock());
  const read = mock(async () => { throw new ControlError(429, "busy", undefined, undefined, 60); });
  const failed = mock();
  gate.startWrite();
  const stop = observeControl(read, mock(), failed, { gate, pollMs: 60_000 });
  try {
    browser.dispatchEvent(new Event("online"));
    gate.finishWrite();
    page.hidden = true;
    browser.dispatchEvent(new Event("online"));
    expect(read).not.toHaveBeenCalled();
    page.hidden = false;
    page.dispatchEvent(new Event("visibilitychange"));
    await Promise.resolve();
    expect(failed).toHaveBeenCalledTimes(1);
    browser.dispatchEvent(new Event("online"));
    browser.dispatchEvent(new Event("focus"));
    expect(read).toHaveBeenCalledTimes(1);
  } finally { stop(); }
});
