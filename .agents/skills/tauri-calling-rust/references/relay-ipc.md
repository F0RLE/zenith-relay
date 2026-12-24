# Relay command contract example

Use the [official Tauri v2 command guide](https://v2.tauri.app/develop/calling-rust/)
for framework behavior and the current source for Relay's command contract.

Check the installed `@tauri-apps/api` and resolved Rust `tauri` version in
[Cargo.lock](../../../../desktop/src-tauri/Cargo.lock) before changing the IPC contract.
Use resolved versions when consulting framework documentation.

## Trace an existing read and mutation

The network settings path shows the complete ownership chain:

1. [Native command owner](../../../../desktop/src-tauri/src/local_pool/commands/gateway/network.rs):
   `get_local_network_access` and `update_local_network_access`.
2. [Desktop command registration](../../../../desktop/src-tauri/src/desktop.rs):
   `desktop_commands()` and its `tauri::generate_handler!` list.
3. [Typed frontend surface](../../../../desktop/frontend/src/features/relay/api/commands.ts):
   `LocalNetworkAccess`, `relayCommands.localNetworkAccess`, and
   `relayCommands.setLocalNetworkAccess`.

The existing wrapper has this shape:

```ts
localNetworkAccess: () => invoke<LocalNetworkAccess>("get_local_network_access"),
setLocalNetworkAccess: (enabled: boolean, expectedEnabled: boolean) =>
  invoke<LocalNetworkAccess>("update_local_network_access", {
    enabled,
    expectedEnabled,
  }),
```

The `expectedEnabled` key crosses IPC in camelCase; Rust owns the matching
command parameter and conflict check. Keep that expected-state argument when
changing the UI; dropping it is not a harmless wrapper simplification.

For a structured payload, compare `setAccountQuotaLimit(input)` in the same
wrapper with the [quota mutation](../../../../desktop/src-tauri/src/local_pool/accounts/mutations/quota_limits.rs).
It sends `{ input }`, including `expectedBasisPoints`. Rust checks both the
selected connection and the expected value before applying the mutation.

Use the local `invoke` wrapper for timing and sanitized diagnostics; it
rethrows the original rejection. Keep Hosted HTTP calls out of these wrappers.

## Bound the verification

For a changed command, check registration, serialized arguments/results,
Rust-side validation, and the affected error/conflict branch. Start with
[IPC wrapper tests](../../../../desktop/frontend/tests/unit/runtime/ipcCommands.test.ts) for
registration and browser mocks; check the specific command's argument shape
separately. A mock cannot prove native credential-store or profile behavior.

These source pointers are examples, not commands to run against the user's
settings. Do not toggle network access, restart the API, or change permissions
just to validate this documentation.
