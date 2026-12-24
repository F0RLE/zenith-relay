import { lazy, type ComponentType } from "react";

/** Prepare a destination while the current page is still usable. */
export function lazyNamed<P extends object>(load: () => Promise<ComponentType<P>>) {
  let pending: Promise<{ default: ComponentType<P> }> | undefined;
  let ready: ComponentType<P> | undefined;
  const run = () => (pending ??= load().then(component => {
    ready = component;
    return { default: component };
  }).catch((error: unknown) => { pending = undefined; throw error; }));
  const Lazy = lazy(run);
  return {
    // React.lazy suspends even on its first read of an already-resolved promise.
    Component: (props: P) => { const Component = ready ?? Lazy; return <Component {...props} />; },
    prepare: run,
    preload: () => { void run().catch(() => undefined); },
  };
}
