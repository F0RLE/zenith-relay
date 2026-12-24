# Relay event lifecycle example

Use the [official Tauri v2 communication guide](https://v2.tauri.app/develop/calling-frontend/)
for event/channel APIs. Relay's current event names and lifecycle live in its
own source:

- [Typed subscriptions](../../../../desktop/frontend/src/features/relay/api/commands.ts):
  `onStateChanged`, `onRuntimeActivity`, and `onUsageRecorded`.
- [Effect subscription](../../../../desktop/frontend/src/features/relay/api/eventSubscription.ts):
  guarded delivery and cleanup even if registration is still pending.
- [Runtime event hook](../../../../desktop/frontend/src/features/relay/state/useRuntimeEvents.ts):
  active-state guards, delayed refresh, subscription completion and cleanup.
- [Native state notifications](../../../../desktop/src-tauri/src/local_pool/state/adapters.rs)
  and [background loops](../../../../desktop/src-tauri/src/local_pool/background/loops.rs).

`zenith-state-changed` invalidates state; `zenith-usage-recorded` invalidates
usage and schedules the report refresh. `zenith-runtime-activity` carries a
typed activity overlay. Keep those roles distinct.

For operation progress, follow the
[import progress emitter](../../../../desktop/src-tauri/src/local_pool/accounts/import_orchestrator/confirmation.rs)
and [import dialog](../../../../desktop/frontend/src/features/relay/pages/connections/ImportDialog.tsx):
`onImportProgress` updates only the active `sessionId`. The command result, not
the progress event, is authoritative for committed items.

## Cleanup when registration finishes after unmount

Call `subscribeToEvent` inside the existing effect and return or invoke its
cleanup function. Keep refresh and feedback in their current owners.
The relative import below assumes a hook under the feature's `state/` directory.

```ts
import { relayCommands } from "../api/commands";
import { subscribeToEvent } from "../api/eventSubscription";

function watchStateChanges(refresh: () => void): () => void {
  return subscribeToEvent(relayCommands.onStateChanged, refresh);
}
```

The cleanup rejects further delivery immediately and still releases a late
listener. Use this helper for best-effort notifications with a refresh fallback.
Operations that depend on registration must await the typed listener directly.

Start with [subscription tests](../../../../desktop/frontend/tests/unit/runtime/eventSubscription.test.ts)
for cleanup, late registration and failure. When changing an effect, check
remounts; for progress, check that closing or replacing a session ignores late
events.
