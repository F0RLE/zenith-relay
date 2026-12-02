import { expect, mock, test } from "bun:test";
import { subscribeToEvent } from "../src/features/relay/api/eventSubscription";

test("cleanup releases a registered listener once and suppresses queued events", async () => {
  const unlisten = mock(() => {});
  const receive = mock((_sequence: number) => {});
  let emit: (sequence: number) => void = () => {};
  const stop = subscribeToEvent(async (callback: typeof emit) => {
    emit = callback;
    return unlisten;
  }, receive);
  await Promise.resolve();

  emit(1);
  stop();
  stop();
  emit(2);
  await Promise.resolve();

  expect(receive.mock.calls).toEqual([[1]]);
  expect(unlisten).toHaveBeenCalledTimes(1);
});

test("a registration which finishes after cleanup cannot deliver events and is released", async () => {
  const pending = Promise.withResolvers<() => void>();
  const unlisten = mock(() => {});
  const receive = mock(() => {});
  let emit = () => {};
  const stop = subscribeToEvent((callback: () => void) => {
    emit = callback;
    return pending.promise;
  }, receive);

  stop();
  emit();
  pending.resolve(unlisten);
  await Promise.resolve();
  emit();

  expect(receive).not.toHaveBeenCalled();
  expect(unlisten).toHaveBeenCalledTimes(1);
});

test("a rejected registration remains safe to dispose", async () => {
  const stop = subscribeToEvent(() => Promise.reject(new Error("events unavailable")), () => {});
  await Promise.resolve();
  expect(stop).not.toThrow();
  await Promise.resolve();
});
