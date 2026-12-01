/** Subscribe from an effect without delivering events or leaking a listener after cleanup. */
export function subscribeToEvent<Args extends unknown[]>(
  listen: (callback: (...args: Args) => void) => Promise<() => void | Promise<void>>,
  callback: (...args: Args) => void,
): () => void {
  let active = true;
  const registration = listen((...args) => {
    if (active) callback(...args);
  });
  void registration.catch(() => undefined);
  return () => {
    if (!active) return;
    active = false;
    void registration.then((unlisten) => unlisten()).catch(() => undefined);
  };
}
