# Which process serves a Hosted request?

The [control](../../hosted/server/openapi.yaml) and
[inference](../../hosted/server/inference.openapi.yaml) contracts describe
the union of current registrations. A route can be missing on a healthy
installation. Check the listener, build and configured **public origin**
before investigating credentials. A worker bound to `127.0.0.1` behind a
public domain is not a local installation.

## Listener and build matrix

`x-relay-mount` identifies exceptions to the normal listener in OpenAPI.
These are registration conditions, not a second set of permission switches.

| Request | Owner and condition | What it does not grant |
| --- | --- | --- |
| Site, customer and owner APIs | [Control](../../hosted/server/src/http.rs) with separate owner and customer sessions. The optional activity endpoint requires `landing_activity`. | A session is not an inference key. A linked identity does not merge the two roles. |
| Public configuration and logo | Control and setup share the anonymous branding reads. Setup provides the installation name, optional logo and disabled customer defaults. | A setup page cannot publish customer sign-in methods or enable registration. |
| `/setup/*` API | [First-owner listener](../../hosted/server/src/setup.rs) during a controlled ceremony. | The normal owner session cannot reopen setup. |
| `/admin/local-accounts/*` API | [Account router](../../hosted/server/src/auth/local_accounts.rs), mounted only with an open workspace. The historical name also covers the [server account link](../../hosted/server/SUPPLY.md#server-account-supply). | Registering a card does not add it to the pool, approve a model or publish a price. |
| Import, export, local cabinet, native move and local pool | The local build feature **and** HTTPS `localhost` workspace. The cabinet has a separate configuration check. See [transfer and recovery](CONNECTION_TRANSFERS.md) for device, trust and confirmation requirements. | A domain, numeric loopback address or owner login alone cannot enable this branch. Native move and local pool are not public API methods. |
| `/transfer/*` API | [Transfer listener](../../hosted/server/src/transfers.rs) with separate vault access. A source or proxy upload uses one approved operation, exact origin and verifier without cookies. Native copy uses its own proof. | Neither a copy proof nor a browser session substitutes for an upload verifier. The edge can reject an invalid path or oversized body before the worker reads it. |
| Text, catalog, token counts, Gemini cache, request status | [Text worker](../../hosted/server/src/inference.rs). Use the credential named by the operation. Status is on this worker even though its URL starts with `/api/hosted/v1`. | A catalog read or an HTTP qualification is not a send permit or WebSocket qualification. |
| `/v1/images/*` | Loopback **or** a configured private account link. On a domain with no link the methods are absent. With a link only qualified account offers can serve images on a domain. [Paid API images](../../hosted/server/EXECUTION.md#funded-image-generation) remain local. | Generation does not qualify edits. An edge path match does not create inventory. |
| Worker download and tunnel | [Control](../../hosted/server/src/auth/workers.rs) serves the installer and binary only with a staged worker package. `GET /api/hosted/v1/worker/link` goes to the [text worker](../../hosted/server/src/inference/workers.rs). Enrolment requires the authenticated worker protocol. | The tunnel is not a customer Responses socket. The worker does not own customer credentials or account storage. |
| `GET /v1/responses` | Loopback only, with `text_websocket_qualification` enabled. The [local HTTPS edge](../../hosted/server/README.md#local-https-qualification) needs its own switch. | On a domain the worker rejects that setting at startup. Ordinary `POST /v1/responses` is independent. |

Compare [local Caddy](../../hosted/deploy/Caddyfile) with the
[installer edge](../../hosted/deploy/installer/Caddyfile). An unlisted upgrade
can fail at the edge even when the underlying HTTP method is available.
Do not forward a rejected request to another listener. Inspect the status and
error code, never log the credential, callback query, request body or proxy.

## Responses WebSocket

For a local qualification, connect to `wss://localhost:1440/v1/responses`
with `Authorization: Bearer …` from a native client. Do not send cookies,
`Origin`, a query string, a subprotocol or a handshake idempotency key.
Send a JSON `response.create` without `stream`. Wait for a terminal before
the next turn. The [handler](../../hosted/server/src/inference/websocket.rs)
checks each generation separately and reserves it before dispatch. Control
frames are not generations.

| Mode | Continuation and limits |
| --- | --- |
| No transport header | Client sends new input; Relay sizes and sends the full text history to the same supplier over SSE. Up to eight lanes share 4 MiB per socket within an [adaptive worker budget](../../hosted/server/src/inference/admission/adaptive.rs). Old lanes on that socket are evicted first. A full worker budget can prevent retaining a new parent. |
| `X-Relay-Responses-Transport: upstream` | [Native transport](../../hosted/server/src/inference/websocket/upstream.rs) sends deltas on the same qualified socket. Only the latest completed parent is usable, with the same `stream_id` when supplied. [Retained context](../../hosted/server/migrations/0197_retained_context_and_holds.sql) uses verified parent units, keeping conservative bounds for unconfirmed components. No SSE fallback. |

Keep the key, model, cache mode and TTL unchanged. Send `previous_response_id`
and new input. For native tools, encrypted reasoning, cache writes and warmup,
choose **one** `websocket` profile from `GET /v1/models` covering all required
features and TTLs. Return `function_call_output` with the original `call_id`
and a string or ordered `input_text` array in `output`.

For a client sending full arrays, `X-Relay-Responses-History: append-only`
requires `upstream` and a continuation profile. Omit `previous_response_id`.
Relay compares an in-memory fingerprint of the latest input and completed
output on that lane. With matching settings and exact replay it sends only
the suffix. A mismatch sends the full input as a new turn; explicit `null`
starts a new chain.

`generate: false` prepares connection state.
`prompt_cache_options.prewarm: true` writes the prompt cache.
Omit the output budget for either. For cache
prewarm omit `generate` or set it to `false`. Require a matching
`cache_write_ttls` combination and a writable breakpoint in explicit mode.

The [codec](../../hosted/server/src/inference/websocket/transport.rs)
negotiates [compression](https://www.rfc-editor.org/rfc/rfc7692) independently
on each hop, with no retained dictionary. Outgoing messages can be compressed
from 4 KiB. Exceeding 4 MiB after decompression closes the socket. If only the
prepared request exceeds 4 MiB, Relay returns `413 relay_request_too_large`
before a hold. Compression does not change reported usage.

The idle limit is 30 minutes with a live native parent, otherwise 30 seconds.
Control pings do not extend idle or one-hour connection limits. The provider
can close earlier. See [operator budgets and evidence](../../hosted/server/EXECUTION.md#responses-websocket).

### Lost replies

Repeat the **same event and `relay_idempotency_key`** to recover the original
`relay_request_id` for status. A reconnect does not restore history or replay
output. A missing parent yields `previous_response_not_found` with
`error.param: previous_response_id`. If a request ID is present, dispatch
already occurred: check status before starting another turn. Only for a
**new** operation without a parent send the full supported input with
`previous_response_id: null`.

Compare the [Responses WebSocket mode](https://developers.openai.com/api/docs/guides/websocket-mode)
and [events reference](https://developers.openai.com/api/reference/resources/responses/websocket-events)
with the local limits above. Relay's qualification settings, headers and
recovery key are not provider options.

## Extending a route

1. Change the owning Rust router and the corresponding OpenAPI operation,
   including the credential, origin, CSRF, limits, errors and availability.
   Keep the handler's admission and recovery checks separate from routing.
2. Update only the intended edge and client. A private listener must not
   become public to satisfy a contract check. The [registration scan](../../hosted/web/tests/unit/contracts/hostedRoutes.ts)
   classifies internal exceptions by file, path and method. The
   [contract tests](../../hosted/web/tests/unit/contracts/hosted-api.test.ts)
   reject stale operations, scope changes and missing proofs.
3. Exercise both builds using [disposable fixtures](../../hosted/server/VERIFICATION.md#verify).
   Test [account separation](../../hosted/server/src/auth/local_accounts/pool/operations/recovery_tests.rs),
   the [server domain](../../hosted/server/tests/request_selection/server_dispatch_cases.rs),
   [edge routing](../../hosted/server/tests/request_selection/edge_proxy_cases.rs)
   and [turn recovery](../../hosted/server/tests/request_selection/text_websocket_cases.rs).
   Include disabled routes, wrong role, expired proof, malformed input,
   lost responses and no duplicate dispatch.
4. A fixture is not an installed-client or provider qualification. Follow
   the [release steps](../roadmaps/HOSTED.md#qualify-one-additional-route)
   before offering a new combination. The public Responses WebSocket is
   not part of the current release surface.
