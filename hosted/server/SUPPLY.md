# Hosted connections and pool membership

[Installation](README.md#choose-an-installation) · [Operator shortcuts](README.md#operator-shortcuts) · [Architecture](../../docs/architecture/README.md#hosted-text-request)

Choose [the installation mode](README.md#install-locally) first. Keep saved inventory separate from pool membership and [publishing a funded offer](EXECUTION.md#first-funded-text-request).

[Sources, devices and pool](#sources-devices-and-pool) ·
[Private connection storage](#private-connection-storage) ·
[Desktop sign-in and paired devices](#desktop-sign-in-and-paired-devices) ·
[Change pool membership from Desktop](#change-pool-membership-from-desktop) ·
[Copy Desktop API sources](#copy-desktop-api-sources) ·
[Add an API source in the admin panel](#add-an-api-source-in-the-admin-panel) ·
[Refresh the API source catalog](#refresh-the-api-source-catalog) ·
[Choose a generation protocol](#choose-a-generation-protocol) ·
[API source lifecycle](#api-source-lifecycle) ·
[Pool members and activity](#pool-members-and-activity) ·
[Model display order](#model-display-order) ·
[Server account supply](#server-account-supply) ·
[Subscription keys](#subscription-keys) ·
[Partner OAuth switches](#partner-oauth-switches) ·
[Account bridge setup](#account-bridge-setup) ·
[Local account workspace](#local-account-workspace)

## Sources, devices and pool

### Private connection storage

In addition to the [local setup roles](README.md#install-locally), use a separate
unprivileged `relay_vault` login with `CONNECT`.
Apply [vault-grants.sql](vault-grants.sql) with `psql -v ON_ERROR_STOP=1 -v vault_role=relay_vault -f hosted/server/vault-grants.sql`
as the migrator. Never grant these rights or mount the key/data directory in
the public web process.

1. Create an empty, private directory **outside the site, Desktop and key
   directories** on a local persistent filesystem. Provide a cryptographically
   random **32-byte binary** key in a separate private file, not hex or a
   passphrase. Unix: directory `0700`, file `0600`; Windows: restrict both ACLs
   to the operator/service identity. Do not use links or reparse points.
2. Select the vault role's DB credential, set `ZENITH_RELAY_HOSTED_VAULT_KEY_FILE`
   to the absolute key path and run `zenith-relay-hosted vault-check --vault-dir ABSOLUTE_PRIVATE_DIR`.
   The first run binds an encrypted installation marker to PostgreSQL. A repeat
   checks the marker and key; a missing bound marker or wrong key fails instead
   of initializing a replacement. No connection is imported by this command.
3. To provision a static qualification source, generate an operation UUID and
   a separate source UUID. Use the vault login with **one** explicit route:

   ```sh
   zenith-relay-hosted vault-provision --operation OP_UUID --source SOURCE_UUID --provider-file PRIVATE_KEY_FILE --proxy-file PRIVATE_PROXY_FILE --vault-dir PRIVATE_DIR
   ```

   For a direct route replace `--proxy-file PRIVATE_PROXY_FILE` with `--direct`.
   Use absolute private paths. Supply the exact synthetic bearer and the selected
   HTTP(S) proxy, including its authentication, without trailing newlines.
   Both slots and the receipt commit together or neither is visible. After a lost
   acknowledgement repeat the same command with the original IDs and inputs.
   A matching receipt confirms the original import; it does not undo later changes
   or revive revoked credentials. Different input or an existing source conflicts.
   A revoked proxy makes a proxied source ineligible rather than turning it direct.
   No provider request, pool membership or retail offer is created here.
4. The private worker API stores provider and proxy secret slots separately.
   Each write protects up to 64 KiB with ChaCha20-Poly1305, authenticating
   installation, slot, purpose, revision and generation. A synchronized,
   no-overwrite file publication precedes the PostgreSQL reference commit.
   A stale revision cannot overwrite a later write or a revocation. Failed
   commits leave the prior binding intact; collection uses a database lock and
   removes only unreferenced generation files. The authenticated frame enters
   [database recovery](OPERATIONS.md#back-up-the-installation) with its reference; the key
   stays outside PostgreSQL. No automatic collection or live key rotation is enabled.

In **Admin → Connections → API sources** (`/admin/connections?tab=api`), the owner
can see saved sources before admitting them to a pool. **Proxies** shows existing
source bindings, set when adding or copying a source. **Trash** lists recoverable
sources separately from revoked keys, which remain in **API sources**. Search and
state filters apply to the current page. Source cards show the observed catalog
or the verified model count for the current scope. Reads make no provider requests and return
neither provider secrets nor proxy URLs. In **Connections → Accounts**, use
**Check file** or drop a Desktop Zenith export onto the page. Linked sign-in methods appear in one
row with the Desktop selection marked. This does not upload or activate OAuth
sessions. Open password-protected `.age` exports in Desktop. Provider account
sign-in and quota automations require [server account supply](#server-account-supply)
or the [local account workspace](#local-account-workspace).

These storage operations are not routes for reading credentials. Backup-aware
retention and a cross-host restore drill remain gates before admitting real
credentials.

### Desktop sign-in and paired devices

**To manage the server as its owner**, select **Relay Hosted** in Desktop.
If a saved session opens the panel, no further sign-in is needed. Otherwise:

1. Enter the server origin, for example `https://relay.example` with the
   port if needed. Do not include `/admin`, a query, an invitation or a
   fragment. The certificate must be trusted by this computer. HTTP is
   accepted only on loopback.
2. Select **Sign in** and complete the required owner proofs. The panel
   opens inside Relay. If the embedded sign-in is unavailable, visit
   `/admin` in your browser. Browser and embedded sessions are separate.
3. Check the server and the owner sections in the sidebar before making
   changes. Signing in does not pair a device or upload local connections.

**For an existing device pairing**, use **Paired device** on the connection
screen. This is separate from owner sign-in. The current Desktop form does
not accept a new invitation. A server invitation alone cannot set up access
on a fresh Desktop.

1. Check the origin and installation ID. For a pending pairing, match the
   displayed approval code to the invitation under **Paired devices** at
   `/admin/connections?tab=api#desktop-access`. Review the permissions before
   [owner confirmation](OPERATIONS.md#owner-confirmation). Neither code is a bearer credential.
2. Choose **Check access**. Desktop opens Overview if granted, otherwise
   Connections. The grant lasts 24 hours. Overview, request history and pool
   review are independent permissions; checking cannot expand them.
3. **Revoke access** on the server to reject subsequent reads. **Forget on
   this computer** removes only the saved pairing. Owner sign-in cannot
   restore an expired or revoked grant.

Paired Overview shows rolling 24-hour, 7-day or 30-day totals and measured
stream speeds. Older servers may supply summary values only. Pool readiness
and in-flight activity are current snapshots. Usage filters by period, exact
model and execution status, up to 32 rows per page within a 15-minute window.
Refresh to start a new window. These device reads omit customer IDs, API
keys, provider prices, raw errors and billing. See the [control API](openapi.yaml).

### Change pool membership from Desktop

This procedure requires a [saved pairing](#desktop-sign-in-and-paired-devices)
with pool review permission. In the embedded owner panel use [Pool → Members](#pool-members-and-activity) instead.

1. In **Relay Hosted → Pool**, select **Add to pool** or **Remove from pool**.
   Adding requires an enabled source outside the pool with at least one current
   model check. Saving or copying a source does not admit it.
2. On `/admin/connections?tab=api#desktop-access`, paste the five-minute code into **Pool review**.
   Review the device, source and exact models, then confirm the change.
   Changing those inputs or revoking the device invalidates an unconfirmed code.
3. Refresh Pool in Desktop to see the acknowledged membership. Adding
   admits the latest eligible check per model; it leaves prices, model blocks
   and publication unchanged. Removing stops new work and lets dispatched work
   finish. The key and proxy stay saved. To add the source again, resume it in
   the owner panel and run fresh checks.

### Copy Desktop API sources

This path requires [compatibility mode](OPERATIONS.md#trusted-desktop-for-provider-credentials),
a [paired device](#desktop-sign-in-and-paired-devices) and the configured HTTPS
origin. New installations start in strict mode. Pairing cannot authorize a
native copy there. Use [source intake](#add-an-api-source-in-the-admin-panel)
with a trusted installation instead. Resolve pending copies before enabling
strict mode: it blocks both native status and commit, even for an existing
approval or receipt. Do not send the key again to check a result.

Apply the current
[runtime grants](runtime-grants.sql) and [vault grants](vault-grants.sql) after
migrating. On the same host, start a separate worker with the vault role's
`ZENITH_RELAY_HOSTED_DATABASE_URL_FILE` and `ZENITH_RELAY_HOSTED_VAULT_KEY_FILE`:

```sh
zenith-relay-hosted serve-transfers --bind 127.0.0.1:1445 --vault-dir ABSOLUTE_PRIVATE_DIR
```

The native edge routes `GET /api/hosted/v1/transfer/status` and
`POST /api/hosted/v1/transfer/commit` to the selected slot's transfer worker.
With another edge, pass `Authorization` through unchanged, limit the POST body
to 3,073 bytes, and don't rewrite paths, retry the POST, or log bodies or
authorization. Keep the listener and vault private. Leave the browser preview
and confirmation routes on `serve`.

1. In Desktop Connections, choose **Copy API sources to the server**, select up
   to eight sources, and review their server, API endpoints and routes. In
   **API sources** on `/admin/connections?tab=api#desktop-access`, paste
   the review code or drop the `.txt` from **Save review file**. Select **Review source**.
   It contains no key or proxy credentials. A conflicting row does not block
   review of the others.
2. For each eligible row, select **Approve one copy** and confirm it.
   Preview does not approve any copy. Each grant
   expires within ten minutes or when the pairing ends, whichever is earlier.
   Retry the same review after a lost reply; it does not extend the grant.
   **Cancel approval** withdraws that copy without revoking the pairing. If
   Desktop already saved it, the panel reports the committed result instead.
   Start a new Desktop review after cancellation or expiry.
3. In Desktop, check and confirm each approved row with **Copy to server**. Desktop
   verifies its current source matches the review before sending it. If the
   result is unknown, use **Check server result** for the same operation;
   a committed receipt can be read for seven days without sending the key again.
   Use **Check result** in the admin panel to update the Connections list.

Each copy saves a native Responses source with a canonical `/v1` endpoint and
its assigned proxy (including credentials), or an explicit direct route. Local
sources are unchanged. The destination appears in Connections outside the pool;
the copy does not discover models, publish prices or prove reachability.
Qualification uses the exact reviewed route and never drops an imported proxy.
For a copied source use the [operator's check profile](EXECUTION.md#first-funded-text-request).
OAuth account bundles are not API-source copies.
Sources using the same Desktop proxy in one pairing share one protected server
proxy. The first copy uploads it; subsequent copies verify and reuse the exact
saved configuration. Different proxy credentials cannot share a binding.
Removing one source does not revoke the other bindings. Older review codes keep
their individual proxies.

### Add an API source in the admin panel

With the same HTTPS transfer worker and grants, route
`POST /api/hosted/v1/transfer/intake/{operation_uuid}` to that worker. Pass
`Origin` and `Authorization` unchanged, limit bodies to 3,073 bytes, and disable
body/credential logs and POST retries. Keep `/api/hosted/v1/admin/*` on `serve`.
Then set `web_api_intake = true` under `[server]` and restart `serve`.
After applying current migrations, reapply [runtime grants](runtime-grants.sql).

1. Open **Connections → API sources → Add source** or **Pool → Members →
   Add → New provider**. Enter the
   label, [provider endpoint](#choose-a-generation-protocol), provider key,
   and direct or proxy route.
   Choose a saved proxy or enter a write-only proxy URL with its authentication.
2. Select **Save**. Approval covers this operation and its
   exact upload for two minutes in the current session. The transfer worker
   stores the key, any proxy and the receipt together. A lost reply can be
   checked in the same browser tab without resending credentials. **Cancel
   save** closes a pending upload without accepting a late upload. If the
   worker already saved it, the dialog reports the saved connection instead.
   Expired pending permits are removed by the web server's maintenance loop.
3. Use the source editor to see the [discovered catalog](#refresh-the-api-source-catalog).
   **General** lets you rename a web-saved source without re-entering its key.
   Changing its address, key or proxy requires a new key and a source outside
   the pool with no active requests or checks. The new route needs fresh model
   qualification. **Purchase** and **Sale** set terms for admitted models.
   Choose the customer tariff in **Pool → Model rules**.

### Refresh the API source catalog

Apply current migrations and the runtime and qualifier grants. Set
`source_catalog_refresh = true` under `[server]` on the HTTPS installation.
Run `zenith-relay-hosted qualify-text --watch --vault-dir PRIVATE_DIR` under the
separate qualifier login. The worker has no
HTTP listener. Keep the installation's [outbound approval](EXECUTION.md#direct-https-outbound-approval).
For HTTPS proxies the saved revision and both approved addresses must match.

The worker reads each enabled web-saved API connection's catalog after saving
and every 15 minutes. The refresh button on a source card queues an earlier
catalog read, at most once a minute per source. To restrict discovery to specific
connections, set `catalog_refresh_sources` to their UUIDs. The schedule persists
across restarts. **Generation** groups the source models using the
[reference publisher catalog](#model-display-order).
A failed read keeps the previous snapshot until expiry. The snapshot holds up
to 128 IDs (4,096 for OpenRouter and Hugging Face) for up to an hour. It is
hidden when the scope, source, credential or proxy revision stops matching.
The owner connection page returns `catalog_summary` instead of a truncated
catalog when the model list or either change list exceeds 128 entries.
Read `GET /admin/connections/{id}/catalog` for the full stored list, revision,
changes and expiry. A successful empty catalog is distinct from a missing
or expired observation (404).

With `source_balance_refresh = true` under `[server]`, a successful catalog
read can make one additional request on the same approved route.
[OpenRouter key limits](https://openrouter.ai/docs/api/api-reference/api-keys/get-current-api-key)
and the [Moonshot API wallet](https://platform.kimi.ai/docs/api/balance) use `provider_balance`, which
keeps millionths of USD or CNY as decimal strings. An uncapped key is not
an unlimited wallet. This option is off by default. A failed balance read
omits the field without failing discovery. Neither a wallet nor its absence
changes authorization, cost, public availability or customer credit.

For Kimi Code keys and Kimi device grants the same switch reads `/coding/v1/usages`
in the selected region. The [shared reader](../../docs/architecture/CONNECTION_LIFECYCLE.md#subscription-keys)
uses credit counters first, otherwise dated ratios in basis points. `month-total`
has a reset time, not a fixed number of seconds. No booster wallet is included.
MiniMax M Plan uses `/backend/account/token_plan/remains_percent`
on the pinned API host. Only the owner catalog exposes `subscription_quota`,
for 15 minutes. Credits or basis points are not a dollar balance. A shared
weekly limit applies to the whole plan; a scoped five-hour limit does not
block weekly-only models such as MiniMax-M4.
An exhausted window blocks its scope through the reported reset, even if
the next read fails or omits that window. Without a reset a zero expires
15 minutes after the original observation, not the last partial refresh
or worker restart. The next catalog read can move forward to recheck a
near reset, even after an intervening failed refresh. A missing counter
does not authorize a paid fallback.

To compare a supplier with the general reference, use the owner endpoint
`GET /admin/pools/model-reference?scope=api&model=MODEL&source_id=UUID`.
URL-encode the exact model ID. `sourceCatalog`, when present, includes the
observation and expiry times, per-protocol declarations, limits and available
text schedules in microUSD per million tokens. A base row has `aboveInputTokens`
zero. Other rows apply **above** that input size. Missing rates are unknown,
not zero. A successful read replaces the whole observation, even if a price
disappears. This call does not read the key or contact the provider. These
observations never override operator purchase terms or the public reference.

For optional text health checks, use **API sources → Settings**. Checks are off
by default. The same worker checks the configured generation route every
minute to seven days, skipping a redundant check after recent successful use.
Failures suspend that route, not the whole connection. Retries back off with
jitter from one minute to a day and respect provider cooldowns. A successful
check restores normal scheduling. Check costs are operator expenses.

Discovery reads the catalog without generating text, admitting models, or
publishing prices. [Operator qualification](EXECUTION.md#first-funded-text-request) is separate.

### Choose a generation protocol

In **Connections → API sources**, edit a saved source and open **Generation**.
Choose a protocol for a model group or leave **Automatic**. A `/v1` source can
configure Responses or select a sibling on the same origin:
`/v1/chat/completions`, `/v1/messages`, `/v1beta` (Generate Content), or
`/v1/interactions`. An explicit `/v1beta/interactions` is also accepted.
Both Gemini protocols require bare model IDs. Messages accepts namespaced IDs
only on the registered OpenRouter and Hugging Face routes. Approve each HTTPS
path separately with the same IP. Choosing a protocol does not verify the
route or publish an offer.

Saving a choice excludes nonmatching routes from future sends on that source,
including requests that are reserved but not dispatched. It does not change a
published offer's protocol or an accepted request's price. Clear the choice to
use automatic selection again. Pool membership and model access are separate.

### API source lifecycle

In **Admin → Connections**, changes use the owner session. Only permanent
removal requires [owner confirmation](OPERATIONS.md#owner-confirmation):

| Action | Result |
| --- | --- |
| **Pause** / **Resume** | Stop new permits and checks, or resume after draining. Membership and current evidence are retained. |
| **Actions → Remove from pool** | Pause and remove all admitted bindings for this source. Keep the key and proxy; previous checks no longer authorize the source. |
| **Actions → Move to trash** | Keep the key and proxy for recovery. Exclude the source from routing and checks. |
| **Restore outside pool** | Return to Connections paused, without previous membership or check authority. To serve again, resume, qualify a new binding, admit it in **Pool → Members**, and set its purchase rates. |
| **Delete permanently** | Confirm in trash with an active owner session. After work drains, the provider key and proxy slots are revoked and the source disappears from Connections and Trash. Receipts and historical accounting remain. |

Use **Refresh status** to reread draining work. Accepted requests still settle
at their original rates. A compatible admitted supplier can serve the same
published offer; if none remains, the offer is unavailable until qualified,
priced supply returns. Lifecycle changes do not create or reprice an offer.
After a lost response, **Check result** reads the exact revisioned receipt
without repeating the action. It stays available across Connections and Pool,
including after reloading the same tab in the same owner session. Only a missing
receipt offers a manual retry with the original operation.

Removal revokes live vault references, not the credential at its issuer.
Unreferenced ciphertext remains subject to private vault cleanup and backup
retention. Reapply later removals on an isolated restore before any cutover.

### Pool members and activity

In **Pool → Members**, choose **Add member** to browse saved connections. Select
an account or API source and confirm. Selecting an API source adds all its
eligible, verified models together, not the unverified IDs from its listing.
**Add to pool** on an **API sources** card opens the same picker for that
source, once a generation route is verified. If a reply is lost, **Retry** repeats the unconfirmed command before
continuing the selection. Open the card's pencil to enable or disable
individual models and save, or open **Settings** to pause or resume the connection. Use
**Remove from pool** on the card to take the connection out without deleting it.
In **Connections**, use the pencil to set an account's prices or a verified
API model's purchase and sale rates before adding it to the pool. A provider
listing alone needs [generation verification](EXECUTION.md#first-funded-text-request) first.
Saving a quote does not admit the connection or publish a customer tariff.

Admission keeps the saved rates and adds the models to **Pool → Model rules**.
It does not publish new models or change an existing customer tariff.
Open a model to review supplier prices and publication status. Active and
scheduled publications remain manageable if their last supplier leaves.

A disabled model cannot get a new dispatch permit on this source. Already
dispatched requests keep their original accounting. If another eligible supplier
remains, the existing offer stays available at the same price; otherwise it is
unavailable until qualified supply returns. Settings apply to the exact model ID
and survive a new check or readmission of the same source. Re-enabling a model
does not admit, qualify or publish it. If the settings changed elsewhere, review
the refreshed list; if a reply was lost, **Retry** checks the same command.

In **Pool → Members**, open **Pool rotation settings**. **Automatic** uses API
providers only if no enabled, admitted account matches the model and transport.
An occupied slot, a sign-in problem, an exhausted quota or a missed account
heartbeat does not open paid fallback. The account adapter handles ordinary
Responses JSON and SSE, not external WebSockets or explicit cache-write policies.
For ordinary account requests the hold covers the published write windows.
Relay prices automatic writes only from complete final counters on the actual
account send. Reads, ordinary input and each write window are disjoint; the
subscription purchase remains included. Observing a write does not qualify
explicit TTL control, another account, or prewarm.
With included accounts, Automatic follows their saved rotation policy, including
order or weights in ordered modes and fresh quota windows, subscription deadlines,
load and conversation affinity in adaptive modes. Missing quota readings do not
exclude a ready account from Automatic or authorize paid fallback. A credit-only
account still requires fresh credits. Each capped window is checked independently
of the combined ranking sample, using one verified reader at a time.

All model bindings for one account share a physical slot count across workers.
An explicit limit sets the ceiling. **Auto** starts at four slots, reduces
on repeated concurrent failures and grows after sustained success at capacity,
up to 64 slots. The last percentage point before an owner spend cap allows
only one concurrent request and requires a new reading after use.
A fresh quote includes occupied slots and recent work on warm conversations.
Automatic shifts some new text requests to less occupied peers without moving
those conversations. Local measurements and shared work are not added twice.
PostgreSQL still checks the
actual limit before each send. A pending request can lose a route, never gain
permission to buy API capacity after being restricted to accounts.

When only API routes apply, Automatic uses the lowest estimated whole-request
cost, then compares stability, workload and affinity at equal cost. A measured
cache saving belongs to the same key and rate revision; it never reduces the
reserve or changes billing. A busy API route can receive one 25 ms recheck
if cheaper than every ready route. For included capacity, a prior hit of
at least 4,096 tokens and 75% of input can earn one 8–25 ms recheck on a
non-shrinking request. Neither wait holds a workspace turn or physical permit,
and another waiter takes priority. A temporary substitute for a busy account
does not replace the preferred account or extend its cache hint.
The [dispatch queue](EXECUTION.md#automatic-admission-and-manual-ceilings) adapts to
load and retained input. The worker
learns from explicit upstream server failures and verified streaming text
timings after a database claim, not queue time or client disconnects. It compares
first-token latency only after 20 measured completions in ten minutes for the
same route and reasoning level. Missing timings remain eligible. This local
preference cannot change the customer's tariff, repeat a send or move a
continuation to another owner. **Round robin** cycles through ready connections
in the saved order, while **Primary & reserve** takes the first ready connection.
These ordered modes do not compare purchase costs. Reorder by dragging or using
the arrows, then select **Save**. New holds pin the committed rotation
revision. A policy change does not reprice or restart work.

Round robin tracks selections per model in each text worker. A rejected
reservation returns its turn; cancellation after a confirmed claim does not.
A restart resets the cursor; processes do not share a global turn order.

After three confirmed upstream 500, 502, 503, 504 or 529 responses (including
explicit overload events), all workers pause that API binding for 30 seconds.
Further failures extend the pause to 1, 5, 15 and then 60 minutes. After the
pause, one request can try the source under its existing physical permit limit.
Only a new, on-time completion clears the incident. Late usage still reaches
accounting. After ten minutes without another failure beyond the pause, counting
starts over. Automatic does not buy a more expensive route solely because of
this pause. No failed send is replayed.

The board shows outstanding dispatches on the actual serving connection. It can
briefly show work draining on a removed member, and never predicts the next one.
Rotation and model flags save with the owner session and CSRF.

### Model display order

In **Pool → Model rules**, select the **Model** heading to show search and
group controls. Use the group and model handles to move a whole
publisher group or move a model within its group. Handles appear when there is
another item to move past. A focused handle accepts arrow keys, Home and End.
**Reset** restores the default order. New account models follow the
Desktop catalog order within the group without rearranging saved rows.
Publishing an account model preserves its position and reference publisher.
The control service refreshes this metadata on startup and catalog changes;
only registered bindings can supply a missing publisher to public readers.
Member editors and source prices follow the same order. The chevron collapses
or expands the group without changing access. The order also applies to the customer's
**Models**, **Status** and `GET /v1/models` after access filtering. Hidden models
retain their positions. Order does not change tariffs, grants or execution.

The switch at the right of a model opens or closes customer API access directly.
The group switch includes rows hidden by search and skips models already
in the requested state. It skips unpriced account images when enabling a
group. Open the individual image model to set its USD price per result
for generation and edits. Disable it before changing the price. New models
start off. Saving prices or granting private access does not publish them.
Enabling requires qualified supply and an unambiguous tariff. Hover or focus
a red model name to see why it could not be enabled; on touch, press and hold.
The table shows one customer tariff per model, not separate account and API
prices. An effective or paused publication takes precedence over a draft.
Rotating suppliers never changes the customer tariff; purchase costs stay
with each supplier. Text rows show input, output, cache reads and available writes
in USD per million tokens. Writes are labelled by retention time when specified:
5 minutes or 1 hour for Messages, 30 minutes or 12 hours for Responses.
Active and paused tariffs show only published write windows, never a fallback price.
References and estimates are not extra charges. A dash denotes an unknown rate. Group controls let
you view prices per thousand tokens without changing saved rates.
Price cuts apply immediately. For increases, choose immediate application or
a future local date and time, and whether to notify customers in their inbox.
The model shows pending rates separately until activation. Apply now, reschedule
or cancel from that panel. Accepted requests retain their original prices.
Clients omitting timing retain the 24-hour notice default. Planned removals
still require at least 24 hours' notice.

Paid group changes commit together. The account pool stores its access
separately. On a partial change, the model switch shows customer API access,
the model name flags the error and the group switch shows mixed access.
In the customer cabinet, hover, focus or tap a listed model ID to see its
known input and output formats. A standalone non-local
`serve` can enable background catalog refreshes with
`ZENITH_RELAY_HOSTED_REFERENCE_CACHE_DIR` set to a private writable directory.
Installed web slots use separate systemd caches.

With the migration credential, run `zenith-relay-hosted import-catalog-publishers
--cache models-dev.json` to use Relay's validated reference cache without
refreshing it. For raw reference metadata, use `--file REFERENCE.json`; for
example, `{"openai/example-model":{"name":"Example model"}}`. The input is
limited to 64 MiB. Only model and publisher IDs are saved. Unmatched models
appear in **Other**; the import does not discover or publish models.

## Server account supply

The standard build supports account execution without the local development
feature. Once the private link below is configured, Hosted applies no extra
generation switch based on the sign-in method. Codex, SIWC and Excel/BPS
can serve `POST /v1/responses` (JSON and SSE) for supported models. Native
image generation and edits use the [Images API](EXECUTION.md#funded-image-generation)
when the executor and plan support them. Linked sign-ins do not pool their
permissions. Only the selected sign-in supplies requests.

Open **Connections → Accounts** in the embedded Desktop owner panel for
provider sign-in. It offers the methods implemented by both the server and
the client. The standalone browser shows authorization failures but cannot
start sign-in from the account list or pool. Read `account_connectors` from `GET /admin/local-accounts`
and pass the selected `id` as `connector_id` to `POST /admin/local-accounts/sign-in`.
Hosted rejects unknown IDs, explicit nulls and a conflicting legacy `method`.
For Codex the default is browser PKCE. To use the device flow, send
`{"connector_id":"openai.codex","sign_in_flow":"device_authorization"}`.
Show `url` and `user_code`; the control process polls the issuer. Use the
same owner session for status and cancellation. No browser callback is needed.
Hosted applies the [shared account policy](../../crates/relay-core/src/providers/connectors.rs)
to saved grants using its own `[network.auth]` settings. It checks the
connection and issuer before registration, renewal, monitoring and pool
admission. A disabled method remains visible and can be removed or restored
without a network login. Restore leaves it paused and outside the pool.
An enabled reader cannot be used to refresh a disabled connection. A queued
observation must still match the current grant before it can be sent or saved.
Network probes do not hold the inventory edit lock. Saving a result waits
for the owner's pending edit, then discards it if the grant has changed.
Adding an API source does not add a subscription sign-in method.

Saving a connection, joining the pool and publishing a customer model are
separate actions. `POST /admin/local-accounts/membership` takes up to 32
selected connections with their `id`, `revision` and `rules_revision`, one
`in_pool` flag and a fresh `operation_id`. Adding members can bind priced
routes to existing pool publications, never set a new customer tariff.
The batch is all-or-nothing. A successful edit returns 204. If the reply
is lost, read `GET /admin/local-accounts/operations/{id}` with the same
owner account. Wait for `applied` or `rejected` and refresh the inventory;
`pending` and a missing receipt do not prove failure. Never generate a new
operation ID just to recover a receipt.

Use the same receipt protocol for `POST /admin/local-accounts/{id}/route`,
`/disposition` and `/settings` (`enabled` and `member_rules` only). Use the
current account and rule revisions for route, enable and rules changes.
Trash uses the card's trash revision; restore and purge use its `trash_id`.
Restoring a connection does not restore admission.

`POST /admin/local-accounts/model-access` and
`PUT /admin/local-accounts/sale-pricing` accept the current
`expected_revision` and an `operation_id`. They still return 200 with the
new catalog revision. A recovered `applied` receipt includes `model_revision`
only while that revision is current. If absent, reload the catalog rather
than undoing another edit. Re-read discounts at the confirmed revision.
Private access and discounts do not list text models, choose a public price
or enroll new text suppliers. Those remain explicit publication actions.

The encrypted inventory holds the proposed policy separately from the
active one. A single PostgreSQL transaction decides the edit and its routes.
While a live edit is pending, only the affected accounts are fenced.
Unrelated turns keep running. Publishing the saved inventory does not
replenish physical slots or copy continuation ownership to a new login.
Revocation also blocks reservations that have not started sending.
On restart the exclusive account controller resolves that decision before
serving. Keep the private inventory and database together during recovery:
if a prepared edit has no matching decision record the workspace stays
closed. Heartbeats can restore readiness, not create new text bindings.

With web API intake enabled, the first `GET /admin/connections` page
(`all` or `api`) lists metered `key_connectors` even without an account
controller. Source approval and edit accept an optional `connector` together
with its exact `endpoint`.
This includes the OpenRouter `/api/v1` and Hugging Face `/v1` roots, their
Chat Completions and Messages paths, and MiniMax and Moonshot
`/anthropic/v1/messages`. Moonshot retains the selected `.ai` or `.cn`
region for both discovery and generation. Each public destination
still requires its own transport pin. Metered intake never accepts a subscription
key or a Desktop device grant. See [subscription keys](#subscription-keys).

Only OpenRouter and Hugging Face accept namespaced model IDs on the Messages
route. The ID stays in the request body. Background refresh can observe up to
4,096 IDs on those two routers and 128 elsewhere. An incomplete or oversized
read never replaces the previous catalog. This does not raise the 128-model
operator declaration limit, qualify a route or publish a model.

For additional direct methods enable `web_api_intake` and configure the
corresponding `[network]` issuer pins in [config.example.toml](config.example.toml).
Read `source_authorizations` on the same first page. The web process sees
approval metadata only. Send the following bytes to the transfer worker as
`application/octet-stream` under the normal owner approval:

| Method | Bytes covered by the approval HMAC | Next step |
| --- | --- | --- |
| `openrouter` / `headless_pkce` | `Zenith Relay OpenRouter PKCE v1` and LF | Send the approved bytes, then append `attemptId`, LF and the one-use code to those same bytes. |
| `huggingface` / `device_code` | `Zenith Relay Hugging Face Device v1` and LF | Send the approved bytes, open `verificationUri` and show `userCode`. Append only `attemptId` to the approved bytes on each poll. Respect `pollAfterSeconds` then `poll_after_seconds`. |
| `vertex` / `service_account` | `Zenith Relay Vertex Service v1`, LF and the complete service account JSON (up to 32 KiB) | Send once with `X-Relay-Authorization: vertex`. The endpoint must match the project and location, ending in `/publishers/google`. |

Use the same operation and verifier for a challenge and its replies. For
reauthorization approve a `keep` edit on the original direct endpoint with
the current revision. A different HF subject/application or Vertex service
identity requires a new source. An interrupted pending challenge must be
started again with a new approval. Check the receipt before repeating an
uncertain save. Rotate expiring HF access by signing in again. Vertex signs
short-lived assertions in the vault process; the signing key must never
reach a worker. The token issuer pin does not authorize an inference route.
Hugging Face and Vertex return the same `grant_info` at save time as
[partner grants](#partner-oauth-switches); static keys have no renewal receipt.

To cancel a Hugging Face challenge, append `attemptId`, LF and `cancel`
instead of polling. A `cancelled` receipt also fences a poll in flight:
its reply cannot save a credential. Cancel the owner approval separately.

Hugging Face uses `openid inference-api` by default. Set
`network.huggingface_device.include_profile` only for an application configured
to request the additional `profile` scope. A successful device receipt can
then include `profile.username`, `profile.isPro` and `profile.observedAtMs`.
These optional observations stay with the sealed grant, not the public catalog
or request logs. A Pro flag neither grants routes nor represents a balance.

Vault readers share one renewal lease per Vertex slot. An unlogged PostgreSQL
row caches only the encrypted short-lived bearer, bound to the installation,
source, grant revision, endpoint and expiry. A failed or interrupted exchange
backs off for up to 30 seconds. Revocation or replacement invalidates the row;
loss of this cache never removes the authoritative service account.

For new or reauthorized grants, the vault transaction also reserves one
installation-keyed resource tag per Hugging Face client/subject or Vertex
project/region/service identity. Concurrent enrollment through a different
protocol cannot create an extra pool member. No bearer, provider subject or
email is stored in the tag table. A create approval cannot replace an existing
verified source; approve an edit of that source at its current revision.
Revoking the slot releases the tag.
Existing slots are not inferred from labels; reauthorize in place to bind them.

### Subscription keys

Kimi Code and MiniMax M Plan are consumer plan keys, not metered API keys; see
[subscription use](../../docs/architecture/SUBSCRIPTION_USE.md). They are
**enabled by default**, independent of Kimi Device and metered MiniMax; exclude
a plan with `[network.auth]` if needed. Use the backend file selected by
`ZENITH_RELAY_HOSTED_CONFIG`. Apply all migrations for the build following
the [upgrade procedure](OPERATIONS.md#check-an-upgrade), then reapply
[runtime-grants.sql](runtime-grants.sql), [vault-grants.sql](vault-grants.sql)
and [inference-grants.sql](inference-grants.sql).

1. No separate activation list is needed. `subscription_extra_usage_disabled`
   is accepted as a legacy declaration but no longer gates plan keys.
   Use the same configuration in control, transfers, text and
   the catalog worker (`qualify-text --watch`), then restart those processes.
   A legacy `[network.auth]` value of `false` stops use without deleting the saved key.
2. With `[server] web_api_intake = true`, read `subscription_authorizations`
   on the first `all` or `api` page of `GET /admin/connections`. Approve
   `authorization: "subscription_key"`, the listed `connector` and exact
   `endpoint`, and `proxied: false`. Use the existing sealed upload. The
   approval HMAC covers `Zenith Relay Subscription Key v1`, LF, the connector
   name, LF and the key, with no trailing LF. Send those bytes once to the
   transfer worker. Never put a provider key in the approval or config.
3. There is no verified subject for these keys. Each separate approval can
   save a key. Only one can join the pool for an issuer (regional for Kimi),
   regardless of protocol. A Kimi key also excludes regional device grants.
   Rotate in place with the same authorization, connector and endpoint,
   `route: "keep"` and the current revision. Remove the source from the
   pool and drain requests and checks before replacing the key.
4. Saving does not enroll or publish. Pin the exact HTTPS text endpoint,
   qualify models and set zero purchase rates for every tier before serving.
   MiniMax-M4-Highspeed is not plan supply. For optional counters enable
   `source_catalog_refresh` and `source_balance_refresh` under `[server]`.

### Partner OAuth switches

Partner grants are separate from static API keys, personal logins and the
account bridge. These are consumer subscriptions used through an unofficial
client; see [subscription use](../../docs/architecture/SUBSCRIPTION_USE.md) for
client emulation and provider-permission risks. Without issuer pins no partner
is available. Edit the backend file selected
by `ZENITH_RELAY_HOSTED_CONFIG`, not the example. Apply the same
[migration and role updates](#subscription-keys) before enabling intake.
Use the same `[[network.partner_oauth]]`
entries in control, transfers, text and the catalog worker, then
restart those processes. Set `[server] web_api_intake = true` to accept new
sign-ins. A [configured issuer](config.example.toml) needs no activation switch:

```toml
[[network.partner_oauth]]
application = { provider = "kimi_ai" } # client_id optional; a public default is pinned
pins = { "auth.kimi.ai" = "<reviewed public IPv4>" }
```

- With no `access`, the entry above resolves to Hosted inference. Use
  `access = "sign_in"` for verification only. `extra_usage_disabled` is a
  legacy declaration accepted for compatibility and no longer gates inference.
  Explicit `access = "off"` and `access = "sign_in"` remain restrictive.
  A legacy `[network.auth]` value of `false` disables new logins, refresh and use of that method's grants without
  revoking credentials or deleting accounts. `openrouter` controls key issuance
  only. Existing API keys are separate. `huggingface` and `vertex` also need
  their issuer settings. A legacy `true` does not supply them or enable other permissions.
- Confirm that the provider's terms allow shared inference and disable
  incremental provider charges. `extra_usage_disabled = true` is still accepted
  as a legacy declaration, not a billing control at the provider. Sign in
  again. The connection starts **outside**
  the pool; pin its inference endpoint separately, qualify the exact models
  and configure zero purchase rates for all tiers before serving. No proxy,
  WebSocket or custom cache policy is supported on these routes.
- In automatic mode, compatible included grants compete alongside account
  bridge routes. A busy bridge does not hide an available subscription.
  Neither a metered grant nor a zero-priced API key counts as a subscription.
  Requests requiring bridge-only features stay on the bridge.

| `provider` | Login | Required `pins` host names | Native text route |
| --- | --- | --- | --- |
| `claude` | Browser | `platform.claude.com`, `api.anthropic.com` | Messages |
| `antigravity` | Browser | `oauth2.googleapis.com`, `www.googleapis.com`, `cloudcode-pa.googleapis.com` (last for inference only) | Gemini via Cloud Code |
| `google_ultra` | Browser | `oauth2.googleapis.com`, `www.googleapis.com` | Interactions, per-user quota |
| `copilot` | Device | `github.com`, `api.github.com` | Chat Completions, Responses or Messages on the issued individual, business, enterprise or general origin |
| `kimi_com` | Device | `auth.kimi.com`, also `api.kimi.com` for verified accounts | Chat Completions, Responses or Messages |
| `kimi_ai` | Device | `auth.kimi.ai`, also `api.kimi.ai` for verified accounts | Chat Completions, Responses or Messages |
| `grok_build` | Device | `auth.x.ai` | Responses |
| `muse_code` | Device | `auth.meta.com`, `api.meta.ai` | Chat Completions or Responses |
| `devin` | Browser or headless PKCE | `api.devin.ai` | Chat Completions via Connect |

`client_id` is optional for every provider and must be omitted for `devin`.
When omitted, Relay uses the pinned public ID of the official client unless
`RELAY_<PROVIDER>_OAUTH_CLIENT_ID` overrides it; an explicit `client_id` takes
precedence over both. The [public ID defaults and optional login modes](../../docs/architecture/CONNECTION_LIFECYCLE.md#desktop-auth-switches-and-partner-oauth)
apply to every process; issuer entries and pins are still required.
Use the per-client callback in the linked registration table. Override
`application.redirect_uri` only for a different registered loopback client.
The built-in Google Ultra client (OpenCode's allowlisted Desktop client) pins
its public installed-app secret and `opencode/2.6.6` version; the built-in
Antigravity client pins its public secret. `RELAY_GOOGLE_ULTRA_CLIENT_SECRET`,
`RELAY_GOOGLE_ULTRA_CLIENT_VERSION` and `RELAY_ANTIGRAVITY_CLIENT_SECRET`
override them for a custom client. Supply overrides only to the backend
processes, never in TOML or an approval. Do not reuse another product's
credentials.

Kimi and Grok Build inference registrations verify accounts by default with
the pins above. An older Kimi registration without the regional profile pin
keeps issuer-only access. Set `verify_account = true` inside `application`
to require all verification pins, or `false` to request issuer-only grants.
The profile pin does not authorize inference. Follow the shared
[identity and migration rules](../../docs/architecture/CONNECTION_LIFECYCLE.md#desktop-auth-switches-and-partner-oauth).
The vault enforces verified ownership at save time. Pool admission checks
overlap across all endpoints and models, including static Kimi keys.
Pausing does not free capacity. Park the conflicting source and let its
requests drain before admitting a replacement.

Run `zenith-relay-hosted authorization-methods` with the service's private
configuration to check setup before starting a worker. It validates the same
registrations and pins as the server and prints `intake_enabled` and
`authorization_methods` without connecting to PostgreSQL, a vault or an
issuer. Invalid configuration fails closed. `backend_settings` lists variable
names, never values or override presence. A custom Ultra client needs its own
secret; set the version override to match the client. Only use an Antigravity
secret when its application requires one. The CLI cannot approve a transfer.

1. `authorization_methods` on the first `all` or `api` owner page lists
   source methods and local prerequisites, including unconfigured methods.
   Strict mode requires a trusted Desktop approval bound to this operation,
   including for external login. Each step rechecks the live binding.
   Its `potential_routes` contain no endpoints or approval. Read `partner_authorizations` to approve
   the listed `connector` and one exact endpoint from `routes`, with `proxied: false`.
   The top-level `endpoint` remains the default. For Copilot select the exact
   origin issued to this account and the wire declared by its model catalog.
   Responses approval uses the bare origin, not the physical `/responses` path.
   A grant cannot be reused on a sibling endpoint. In `sign_in`
   the endpoint is a verification URN; send an empty `declared_models` array.
   Only inference methods include the [adapter policy](openapi.yaml) and
   native routes. `grant_policy` describes the connector, not a saved login.
   For the [route matrix](../../docs/architecture/CONNECTION_LIFECYCLE.md#desktop-auth-switches-and-partner-oauth),
   read `client_reference`, `upstream_state`, `history_delivery` and `cache_evidence`
   separately. These describe Hosted's baseline HTTP path, not a model check
   or an offer. `unknown` is unqualified;
   `not_exposed` is a Relay restriction, not a provider verdict. A scoped
   cache key is not a hit. Message Threads require separate qualification.
   For Grok Build OAuth keep the `https://api.x.ai/v1` approval target.
   In its `[[network.outbound_policy.text_sources]]` entry set `ipv4` to the
   approved inference address for `cli-chat-proxy.grok.com` and
   `grok_catalog_ipv4` to the approved catalog address for `api.x.ai`.
   Both are required; requalify the inference pin before publishing. A metered
   xAI key uses only `ipv4` for `api.x.ai` and cannot use the OAuth approval.
2. Approve the ASCII bytes `Zenith Relay Partner <method.id> v1` followed
   by LF and send just those bytes to `/transfer/intake/{id}` as described
   under [adding an API source](#add-an-api-source-in-the-admin-panel).
3. Append `attemptId` for device polls, or `attemptId`, LF and the full
   returned redirect URL for browser sign-in, to the same approved bytes.
   For `devin_headless` use `code=…&state=…` instead of the redirect URL.
   The backend does not start a loopback listener. Never log a callback URL.
   Use `attemptId`, LF and `cancel` to drop the pending challenge, including
   a reply in flight. Each operation has its own challenge. An approved
   save that conflicts with an existing owner or binding returns HTTP 409
   `source_intake_conflict`, not the other source's identity. Missing or
   expired approval still returns HTTP 401. Once saving starts, cancellation cannot win: check
   the receipt. Cancel the owner approval to close the operation.
4. `verified` consumes the approval without retaining a credential. Only
   `saved` returns a source ID and `grant_info`: credential expiry, renewal
   state and threshold, sign-in requirement, in-place reauthorization support, and optional
   observation time and explicit subscription status. Profile identifiers,
   names and organization fields remain sealed; an organization type or rate
   tier is not a subscription status. An interrupted rotating refresh requires
   a new login. In-place reauthorization requires an approved edit and
   the same verified identity. Issuer-only logins create separate sources
   outside the pool, except for an explicit `muse_replace` keep edit with
   a newly verified active subscription, no payment requirement and the same client.
5. To inspect an existing grant, approve a direct keep edit on its current
   revision with exactly `Zenith Relay Grant Status v1` followed by LF. Send
   those bytes to the same intake endpoint. `inspected` returns the source ID
   and `grant_info` without consuming the approval or contacting an issuer.
   Cancel the approval when done. It cannot authorize a secret change.
   `muse_deferred` saves `pending_key` with null `expiresAtMs`; the first
   authorized credential read mints the key under a durable renewal claim.

When available, refresh tokens renew Claude, Antigravity, Google AI Ultra, Kimi and Grok
Build grants. Concurrent readers share the same exchange. If the request
provably never left the server, the vault preserves the latest sealed grant
and waits 30 seconds before retrying. The vault distinguishes a rejected grant
from an unconfirmed renewal (lost response or failed checkpoint). Both require
a new sign-in and never permit replay, even after restart.
New Copilot and Muse Code slots seal the GitHub or DCA authorization separately
from the execution token and use it to reissue that token. Older slots without
the parent require a new login to enable reissue. Parent credentials are never
returned in receipts or sent to a model.

#### Copilot origin change

Ordinary renewal or reauthorization cannot change a saved origin. Park the
direct connection, then approve an edit at its current revision with route
`keep`, a different allowed Copilot origin and the **same protocol suffix**.
Use `Zenith Relay Partner github.copilot_device rebind v1` followed by LF
as the approved upload and on each device poll. A fresh login must prove
the original GitHub principal and application and issue exactly that origin.
The vault checks the target again on commit. Rediscover and qualify the
new revision before publication; the old catalog cannot follow the grant.

#### Partner renewal and dispatch limits

On a Muse 401/403 the worker compares the rejected child with the current
sealed revision before returning it to `pending_key`. The sealed slot retains
the child's digest, not its bearer. Reissuing that same key, even with a later
expiry, requires a new sign-in. A subsequent authorized read can install a
different child; the failed request is not replayed. A late rejection
cannot retire a replacement child. Direct text requests reuse only a bounded
per-ingress pool of approved transports, never a provider credential, account
proof or conversation. Recheck the route and credential on every attempt.
Proxied requests build their transport from the current slot.

The rotation engine selects a source. PostgreSQL checks the physical permit
and spends a slot **in the same transaction** as the purchase and dispatch
claim. All aliases, models and workers on that installation share the last
60 seconds of claims for the connection: 15 for Antigravity or Devin and 30
for other partner grants. A refused reservation costs nothing; a duplicate
acknowledgement cannot spend twice. Finishing a request frees the permit, not
the minute slot. Restarting a worker does not reset the window. This is a
Relay load ceiling, not an estimate of the provider's subscription balance.

The [quota policy](../../docs/architecture/CONNECTION_METHODS.md#quota-and-execution)
applies independently. Only validated included readings for the current
revision can block a model or record a positive counter. An optional failed
read cannot clear a live block. Neither Google nor Devin counters authorize
paid backup.

For Cloud Code, `X-Session-Id` and `Thread-Id` correlate requests. Admission
binds their scoped fingerprint to the exact request; no raw session header
is forwarded. Without an explicit dialog every call starts a fresh cascade.
Gemini continuation requires the original input and the owner-bound token,
even when reusing a session. It does not shorten history.

These are experimental adapters, not evidence of provider approval or live
interoperability. Antigravity checks eligibility and requires a Cloud Code
project. Only `login_mode = "antigravity_onboard"` permits a single creation
request, bounded operation polling and project confirmation. Renewal checks
the existing project without creating one. Its pin
target is `https://cloudcode-pa.googleapis.com/v1internal:generateContent`.
Devin uses `https://server.codeium.com/exa.api_server_pb.ApiServerService/GetChatMessage`
and needs a new sign-in on expiry (local cap of 24 hours for an undated
session). Both use provider catalogs, not a generic `/models` request.
Devin accepts text, not media, custom stop sequences or forced tool selection.
With balance observations enabled, the same pinned `server.codeium.com`
client reads `GetUserStatus`. Only the verified seat's reported daily and
weekly percentages enter included quota. The owner-only catalog can also
show `subscription_plan` (tier `pro` or `other`, optional start and end).
A plan without counters is not quota. A later successful catalog read
without plan data clears the display fields, not an active reset deadline.

### Account bridge setup

Use only capacity approved for this service, with no incremental provider
charge. A working sign-in or a subscription is not evidence of permission to
share capacity. Relay uses consumer subscription quota through an unofficial
client; the provider's terms must allow it. See [subscription use](../../docs/architecture/SUBSCRIPTION_USE.md).
Other protocols and external WebSockets do not use this adapter.

Use **one primary host** for the owner control process and `serve-text`.
Only control owns the encrypted inventory, renewal and upstream account
requests. The encrypted workspace accepts at most 1,024 saved accounts
and 32 MiB of serialized plaintext, including pending edits and transfers.
An over-limit write leaves the last readable inventory in place. These are
storage limits, not permission to serve every model. Text processes handle customer keys, reservation, rotation,
dispatch and settlement. Remote egress workers need no account credentials
or link files. The website service still must not read the API vault.

1. Configure the public HTTPS domain and matching owner passkey RP ID.
   Choose a dedicated stable `[server] account_supply_port` (e.g. `14749`).
   Never expose it at the edge. The private listener at
   `https://127.0.0.1:<port>/v1` accepts only signed `responses` and
   `account-image` dispatches. Do not add it to outbound pins.
2. Prepare separate private absolute directories outside the website without
   symlinks. Use mode `0700` on directories and `0600` on files (equivalent
   private ACLs on Windows). Generate a random 32-byte dispatch key and a
   dedicated self-signed TLS certificate with IP SAN `127.0.0.1`. Example
   in a new private staging directory on the primary host:

   ```sh
   umask 077
   openssl rand -out dispatch.key 32
   openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-256 |
     openssl pkcs8 -topk8 -nocrypt -outform DER -out server.pk8
   openssl req -new -x509 -keyform DER -key server.pk8 -days 365 -subj /CN=relay-account \
     -addext 'subjectAltName=IP:127.0.0.1' -addext 'basicConstraints=critical,CA:FALSE' \
     -addext 'extendedKeyUsage=serverAuth' -outform DER -out server.der
   ```

3. Give control and `serve-text` separate private copies of **only**
   `dispatch.key` and `server.der` in their own
   `ZENITH_RELAY_HOSTED_ACCOUNT_LINK_DIR`. Put `server.pk8` only in the
   separate writable `ZENITH_RELAY_HOSTED_ACCOUNTS_DIR` owned by control.
   On systemd use per-service drop-ins for these environment variables,
   e.g. link directories under `credentials/web/` and `credentials/api/`
   respectively. For `relay-hosted-web@.service` add `ReadWritePaths=` for
   the account directory. Do not relax any `InaccessiblePaths=` rules.
   Keep private keys out of environment values, bundles and logs.
4. Drain and stop existing processes before changing the configuration.
   Run `migrate --workspace` as the migration role and apply the matching
   runtime and inference grants. Start `serve` (or a single `serve-slot`)
   with `--web-dist`, then `serve-text` with the same configuration.
   The first control start binds the encrypted inventory to this installation.
   [Pair each encrypted inventory backup with WAL](OPERATIONS.md#pair-a-server-account-inventory-with-wal)
   and keep the keys in separate custody. An incomplete key/inventory pair
   fails startup; an empty directory cannot replace a bound inventory.
5. In Desktop's embedded **Connections → Accounts**, sign in on the destination.
   If the launcher opens an external browser, paste the final redirect URL into the return field of that same
   attempt; the browser's localhost is not the server. Never share the link.
   Add the account to the pool, check model availability and prices, then
   enable the model in **Pool → Model rules**. New models start off. A member
   exclusion remains in force when the model is enabled globally. For Images,
   enter a price in USD per completed image (one rate for generation, edits
   and all listed sizes). Disable the model before changing its rate.
   No token price or paid API purchase is used for an account image.
   Import, export, Desktop account moves, custom account proxies, local customer shortcuts
   and `/local-pool` are not exposed by this mode.

The normal customer tariff and one-time dispatch checks still apply. In
automatic mode a compatible admitted account waiting for capacity never
authorizes a paid API substitute. Disabling the link does not withdraw the
accounts. Withdraw them explicitly before changing the private port or
switching to API-only service. To disable the link, remove the setting,
rerun `migrate --workspace` and restart with the matching configuration.
Rotate link keys and renew the pinned certificate on both services together
before expiry. **Overlapping control slots are not supported** in this mode:
drain text first and stop the old control process before starting its
replacement. Use a maintenance window, not a rolling slot change.

## Local account workspace

For local development, build the server with `--features local-account-workspace`.
Use an HTTPS `localhost` origin and a loopback listener. Set
`RELAY_HOSTED_LOCAL_ACCOUNTS_DIR` to an existing owner-only directory outside
`--web-dist` (a private ACL on Windows). This development mode is separate
from [server account supply](#server-account-supply).

To keep sessions through a local server restart, set
`ZENITH_RELAY_HOSTED_BROWSER_KEY_FILE` to a persistent, owner-only 32-byte key
outside the website. The HTTPS localhost account workspace must be enabled.
The same session expiry and sign-out checks apply.

Without an external customer sign-in method, **Local dashboard** in the owner
menu opens a separate PostgreSQL workspace using the active owner session.
Guests see that customer sign-in is not configured. To let customers register
on localhost, configure [customer sign-in](OPERATIONS.md#restricted-customer-sign-in) with a
separate OAuth client and its exact localhost callback URL. Keep
`ZENITH_RELAY_HOSTED_DIGEST_KEY_FILE` persistent. External sign-in takes
precedence and leaves the local workspace's data intact but inactive.

Sign in as the owner and open **Connections → Accounts**. In a trusted
Windows launcher, Codex, SIWC and Excel open in a temporary private pane.
The pane handles the return without an external browser or pasted link.
If it cannot use the required proxy, sign-in stops before opening the form.
Only existing installations in compatibility mode allow an external browser
to complete sign-in started in the launcher.
Hosted exchanges and stores the credentials. On a supported local workspace,
choose or drop a
Desktop Zenith v1 or v2 export (`.json` or password-protected `.age`), then select
the accounts to import. SIWC keeps its registration identity; Codex and Excel need
both the account and user identifiers. Imported cards require a fresh sign-in
with the same method and principal. Relay retains included sign-in notes, but
not OAuth tokens or proxy credentials from the file. An imported proxy address
is a reference, not the browser's network route. Signed-in SIWC accounts with plan access can be
exported as a password-protected Zenith file. Enable **Include notes** to carry
the saved email, phone, password and 2FA secret. The mailbox link stays in
protected notes and is never included in account exports. Open the card menu
to edit notes, export an eligible account or move it to **Trash**. To sign
in again, use the embedded panel.
The eye in **Connections → Accounts** and **Pool → Members** shows the saved
email or provider ID for the selected sign-in. Identities are concealed by
default, and the shared visibility choice resets when the owner page reloads.
Select cards for bulk pool changes, export, or **Trash**. Moving a card to
**Trash** does not require an active provider sign-in.

For a [local account move](../../docs/architecture/CONNECTION_TRANSFERS.md#local-account-move),
use the Windows launcher and a trusted HTTPS localhost workspace in compatibility
mode. Wait for requests and credential updates to finish. Select up to 32
connections, counting linked methods, then choose **Move to server** in Desktop
**Connections → Accounts** or **Move to Desktop** in the embedded owner panel.
If interrupted, reconnect to the same workspace and choose **Resume account move**.
On success, review the cards in **Connections** before adding them to the pool.

Use the badge under the account name to switch saved authorizations.
The embedded panel can also connect a new method. Relay reuses a matching
saved sign-in before opening a new one. Imported
references and matching labels alone do not confirm that two sign-ins belong
to the same account. After its first successful sign-in, a method joins the
one compatible saved account if the match is unambiguous, without changing
its active pool route. Once linked, methods share one card and only the
selected method can serve the local pool. A switch preserves membership
and pause state, but keeps each method's proxy, quota and credentials separate.
Moving a card to **Trash** moves its linked methods together; they remain
encrypted until permanent deletion. Relay rejects a move from an older card
after a sign-in or route changes, or after restoration. In **Trash**, use the
checkbox by the search field or on individual cards to restore or permanently
delete multiple entries. Restored connections stay out of the pool.

Relay schedules renewal of an enabled, selected sign-in from its token expiry
when a refresh grant is available, respecting the provider's earliest renewal time.
The account list reports `token_renewing` only during renewal of the selected
grant. Checking a card or reaching the access-token deadline is not enough.
On startup and when an account re-enters rotation, Relay rechecks its model
catalog in the background. Newly discovered models still require explicit access.
Relay checks enabled Excel and Codex sign-ins in the background, even outside
the pool. Hosted and Desktop share the refresh schedule, including verification
around reported reset times and provider retry delays. The card's manual
refresh joins an ongoing check rather than sending a duplicate. SIWC displays
quota and missing subscription details from verified linked sign-ins. If a
linked reader reports quota without a subscription date, a manual refresh can
check the other saved reader. The date must match the displayed plan; token
expiry is separate. Fresh Excel exhaustion can defer new
SIWC requests; Codex quota only influences their order. Neither becomes an
SIWC quota counter. Hover or focus a meter to see its source and observation time.
When no usable reader remains, the embedded card offers **Sign in to see quota**
for the methods in `quota_sign_in_methods`. Unlike the method selector,
`link_to.quota_only` keeps SIWC selected. It renews an expired reader in
place or links a new, verified one. Relay rechecks the card and reader at
completion. A temporary quota error calls for a refresh, not another login.
Use the 5-hour or weekly meter to cap spending on that window. The local
scheduler enforces the cap against fresh quota, including the linked reader for
SIWC. The cap stays with the selected sign-in; set it to 100% to remove it.
Select the card's status icon for the error code or the exhausted window's reset time.

In **Connections → Automations**, add a rule for eligible pool accounts.
**Start quota countdown** uses a selected model or the lightest available
model after a confirmed primary quota recovery. **Reset weekly quota** can
consume an available reset credit in reserve mode or at a specified remaining
quota. Switch rules off, edit them, or delete them from the row menu.
Rules and execution markers are kept in the encrypted local account inventory.

Use the card’s bottom action or **Pool → Add → Accounts** to admit a signed-in
account. The pencil on its pool card edits model permissions, stops new
assignments without interrupting accepted requests, and records the optional
purchase cost. Model permissions stay with the selected authorization.
**Pool → Model rules** includes models from paused members. Select the
**Model** heading to show provider groups and adjust group discounts or order.
The local client catalog and member editor use the same saved order.
The account indicator in a model's price editor shows whether the server
has a ready offer, not whether the account is signed in. Hover or focus it
to see the reason. A temporary wait, missing price or sign-in error on a
configured account does not select an unchosen API tariff instead.
Before the first account publication, a configured model or group discount
on a fresh, complete catalog quote gives one customer price across accounts.
Without a shared tariff, differing quotes require a price decision; the
switch never chooses the cheapest account. The table shows the standard tier
and base context. The first local publication includes the catalog's priced
Responses write windows and context bands. Prices alone do not qualify explicit
cache controls on a route. Open an account card to see its separate quote.
In account **Prices**, manual rates take precedence over discounts. The first discount
set wins: model on this account, account, model, then provider group. Blank
inherits; zero explicitly cancels a discount. Legacy pool-wide discounts no
longer apply. Select a model and an account card to edit just that pair,
even while it is paused. The discount applies to each published tier and
long-context rate. Selectors appear only for multiple choices. Previously saved
custom ranges remain editable; new ranges come from the catalog.
Editing a group or model discount previews unpublished prices and account
quotes without replacing a published tariff. Dismiss the editor to restore saved prices.
When available, a separate comparison uses up to 1,000 fully priced text
requests from the last seven days since startup. The sample stays in memory.
These private estimates do not change API-equivalent usage, customer billing
or revenue.
Disabling or removing an account also stops new assignments.
The pool summary shows accounts in rotation, waiting, in error, or paused.
**Pool rotation settings** includes every admitted account, even when it cannot
serve. The account scheduler uses the same strategies, request shares,
concurrency and RPM controls as Desktop. Changes save automatically, follow the card
when its sign-in changes, and survive a restart. In a mixed pool, API sources
have separate rotation settings.
The `$` control adds API-equivalent usage, remaining value, and payback to the
summary and account cards. Local pool usage starts accumulating after the
collector is enabled and survives restart. Linked sign-ins share usage and
count the selected purchase price once. The owner inventory includes
`economics.methods` for linked accounts: per-method estimates for the usage
tooltip, not additional charges or totals. Remaining value uses reported dollar
balances or a fresh measurement from the same weekly quota window; a shared
quota counts once. Weekly calibration needs new evidence after restart.
Unavailable values display `—`; partial totals display `≈`.
**Account proxy** saves a direct or custom route for
the selected sign-in. To also choose from saved proxies or assign one
automatically, set `RELAY_HOSTED_LOCAL_PROXY_VAULT_DIR` to the local transfer
worker's private vault directory. Use that vault's existing
`ZENITH_RELAY_HOSTED_VAULT_DATABASE_URL_FILE` and
`ZENITH_RELAY_HOSTED_VAULT_KEY_FILE`; the control database role is unchanged.
Automatic assignment keeps an existing route or picks a saved proxy with the
fewest local assignments. Saved routes are copied into the encrypted local
inventory, so deleting a vault entry does not silently reroute the account.
Local clients use `https://localhost:<port>/api/hosted/v1/local-pool/v1` and the
bearer key in `pool.key` inside the private account directory. Keep that key
out of browser storage and logs. The private pool key never authorizes the
customer `/v1` API.

For an isolated **localhost** customer API test, configure the local vault as
above and set `RELAY_HOSTED_LOCAL_SUPPLY_PORT` to a
dedicated stable port on `127.0.0.1`. Do not publish or proxy this port.
In **Pool → Model rules**, switch on an account text model with complete standard
prices. Only use permitted sources with included subscription capacity and no
separate per-token charges. The first account-based activation binds all
ready, priced accounts for that exact model in one transaction. Set a
shared model or group price first if the initial quotes disagree. A stale
quote or insufficient inventory space prevents partial publication. The
operating limit is 128 distinct current links per scope: account card or
API source × model × protocol. A checked API proposal occupies a place but
does not displace an admitted route. Rechecks, replacement grants and older
revisions do not each consume a place. Pausing or losing a readiness lease
does not release one. Withdrawal blocks new sends; already dispatched work
continues to occupy its physical permit until settlement. Old purchase and
customer receipts retain their original revisions. A single publication
batch and legacy request arrays each have a separate 128-entry limit.
The storage ceiling of 10,000 entries per immutable set does not increase
the operating limit or the number of simultaneous sends.
Publication uses the pool catalog and availability, not a test generation.
The model's status stays unknown until there is real evidence of service.
Adding a priced account to the pool also attaches it to matching active
models published this way, without changing the customer tariff. During a
temporary quota, capacity or cooldown wait, the binding stays unavailable
until readiness is confirmed. Missing prices still need an owner edit. Manually
attached sources do not opt a model into automatic enrollment. A heartbeat
never enrolls a new account. **Use this price** changes
the shared tariff according to the selected timing. A fixed plan cost is
separate from the zero incremental token charge.

The worker signs each request for a single attempt, grant, model and body.
The account listener consumes the existing worker dispatch permit
once. Neither the signing key nor `pool.key` crosses that socket. Removing,
pausing, switching or blocking the grant stops dispatch. The catalog lease
refreshes every five seconds and expires after fifteen seconds. New local
bindings last at most as long as the workspace scope. External API routes
still need their own verification. Adding a supplier while access is paused
does not reopen the model.
The SIWC adapter omits `max_output_tokens` upstream. For this test route,
as for other suppliers, usage above the admitted bounds fences the route;
the customer cannot be charged above the hold.
Neither loading the catalog nor restarting the server triggers generation.

In the embedded panel, choose **Codex**, **SIWC**, or **Excel** under **Sign in**. Reconnecting a saved
account opens its provider directly. SIWC uses the
[documented loopback flow](https://developers.openai.com/siwc/token-sharing-open-source/sign-in).
Codex keeps its native loopback redirect. Excel keeps its add-in redirect;
paste the address from that attempt into **Return link** to submit it. For
remote sign-in see [server account supply](#server-account-supply). Paid or remotely hosted use
of a ChatGPT plan requires [separate access](https://developers.openai.com/siwc/token-sharing-open-source).
Starting again from the same owner session cancels the pending attempt. **Notes** stay
editable while the sign-in tab is open; after successful sign-in, Relay saves
edited fields to the encrypted local inventory. Notes stay out of previews and
account lists and can be opened before signing in to the provider.
