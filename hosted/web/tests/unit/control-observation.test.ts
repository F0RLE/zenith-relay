import { afterEach, beforeEach, expect, mock, test } from "bun:test";
import { ControlError, createControlReadGate, observeControl } from "../../src/api/control";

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

test.each(["save", "refresh", "unmount"] as const)("ignores both outcomes of a read invalidated by %s", async reason => {
  for (const reject of [false, true]) {
    const pending = Promise.withResolvers<string>();
    const reload = mock();
    const gate = createControlReadGate(reload);
    const updated = mock(), failed = mock();
    const stop = observeControl(() => pending.promise, updated, failed, { gate });
    try {
      if (reason === "save") {
        expect(gate.startWrite()).toBe(true);
        expect(gate.startWrite()).toBe(false);
        gate.finishWrite();
      } else if (reason === "refresh") {
        gate.refresh();
        expect(reload).toHaveBeenCalledTimes(1);
      } else stop();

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
