# Hosted target: accounting and reporting

[Target service](HOSTED_TARGET.md#step-by-step-scenario-map) · [Current server](../../hosted/server/README.md) · [Hosted acceptance](../roadmaps/HOSTED.md)

These are target guarantees, not evidence of paid availability. Follow the [request lifecycle](HOSTED_TARGET.md#request-lifecycle) into the [transaction and restart matrix](HOSTED_CONTRACTS_TARGET.md#transaction-external-effect-and-restart-matrix).

[Customer balance and provider expense](#customer-balance-and-provider-expense) ·
[Initial tariff and wallet policy](#initial-tariff-and-wallet-policy) ·
[Adaptive request sizing](#adaptive-request-sizing) ·
[API source rates and the public tariff](#api-source-rates-and-the-public-tariff) ·
[API purchase limits](#api-purchase-limits) ·
[Payment method builder](#payment-method-builder) ·
[Estimation risk and provider expense](#estimation-risk-and-provider-expense) ·
[Wallet transactions and contention](#wallet-transactions-and-contention) ·
[Money scenarios and worked checks](#money-scenarios-and-worked-checks) ·
[Usage and operator views](#usage-and-operator-views) ·
[Errors and production diagnostics](#errors-and-production-diagnostics) ·
[Initial data policy](#initial-data-policy)

## Customer balance and provider expense

An append-only double-entry journal owns money; balances are reconstructible
projections. Use one explicit wallet currency and checked integer subunits.
The initial precision/rounding policy is below; validate every tariff before paid traffic. Corrections are
compensating entries, not edits/deletions. Keep customer charge, physical provider
expense, provider quota, and operator pricing/margin distinct.

### Initial tariff and wallet policy

The initial wallet currency is USD, represented as signed integer microUSD
(1 USD = 1,000,000 units), with checked wider intermediates for multiplication.
Payment-provider currency conversion, if needed, is quoted and accepted before
payment; never mix settlement currencies in one wallet or infer an exchange rate.

The owner publishes a revisioned retail tariff per public model, displayed per
million tokens. Preserve the existing token components and evidenced context/service-tier
bands: ordinary input, cached input, output, and separately supported cache-write
or reasoning components only where they are not already included. Reuse core
usage parsing and price data structures; do not treat its API-equivalent estimate
as a posted customer debit or provider invoice. A model needs an explicit complete
retail tariff before paid enablement, even if a reference price exists.

For the current OpenAI cache contract, ordinary input, cached reads and cache
writes are disjoint components of total input. Price mixed write lifetimes
separately; a write rate replaces the ordinary input rate for those tokens,
not an additional charge on top. Do not count both aggregate writes and their
TTL breakdown. Retain missing usage/prices as unknown and qualify core parsing
for the exact route before enabling its paid tariff. Do not impose provider
reference rates as the owner's retail prices or infer subscription quota spend.

Sum supported component costs with exact decimal/integer arithmetic and round
up once to microUSD at logical-request settlement, never per streamed chunk or
token. Reservation bounds round conservatively. Display at least six decimals for
small charges; presentation rounding does not change the journal. A confirmed
zero tariff is explicit; missing pricing or usage is not zero. Persist tariff and
rounding version with every reservation/settlement. Top-ups are prepaid; no
automatic overdraft or recurring subscription is implied.

Paid opening requires at least one [enabled top-up method](#payment-method-builder)
qualified for the merchant, region and channel, including refunds and reversals.
Provider quota exhaustion rejects/queues within published limits, never sells
more concurrency just because customer money is available.

Reservation has two stages:

1. Size the actual prepared request after bridge/continuation expansion using
   a supported counter or versioned conservative route-specific text/media bound.
   Account for the most expensive possible context band. Bytes are not exact
   tokens; the model's whole context window is not this request's input size.
2. Resolve a client output limit or the key/workspace/service default and a
   finite enforceable route bound. This applies to every paid protocol. Include
   supported reasoning/cache/media/tool costs without double-counting components.

Snapshot tariff, sizing method/result, context band, output cap, and calculation
inputs. Unsupported/unbounded requests or missing tariffs cannot enter paid
dispatch. Provider billing may continue after visible output stops.
Settle one logical customer charge from supported evidence; each physical
attempt retains separate expense/usage even when it fails.

### Adaptive request sizing

For current behavior see [HTTP output limits and retries](../../hosted/server/EXECUTION.md#http-output-limits)
and [text reservations](../../hosted/server/EXECUTION.md#text-reservations-and-balance-errors).
The [release checks](../roadmaps/HOSTED.md#adaptive-reservation-and-live-usage)
compare forecast coverage and settlement on the intended workload.

Use one sizing policy for qualified routes, not a fixed dollar amount or a
special case for `previous_response_id`. Core adapters describe the prepared
input, continuation evidence, billable units and enforceable limits. Hosted
prices those units under the tariff pinned for this request. The login method
does not determine how context is counted.

| Input sent to the provider | How to size it |
| --- | --- |
| New request or replayed history | Count or bound the complete prepared input once, including tools and media. Do not add the parent again after expanding a conversation. |
| Native continuation with only the new turn | Verify ownership, session, model and route compatibility. Use the last confirmed retained context plus the new input and framing. Prior input/output counters qualify only when the route proves what is retained. Do not carry forward unused output allowance as consumed tokens. |
| Missing or incompatible sizing evidence | Never guess the parent or cross an authorization boundary. For an authorized request use a proven conservative bound; if none exists, reject before dispatch. |

**Forecast, not a debit.** Prefer recent confirmed turns in the same conversation.
Without a reliable conversation link, use comparable completed requests in the
same workspace, model, operation and service mode. Keep a bounded, expiring
in-memory summary of units in Rust, not prompts or past dollar amounts. Weight
recent samples more heavily and track large deviations from the mean. A cold
start uses the route default. No history scan or remote counting call per turn.
Never train on reservations, missing usage or estimates. Do not assume a cache hit.

**What can reduce a hold.** Better evidence can tighten the input bound. Where
an adaptive default is explicitly enabled and the client omitted its output
limit, the forecast can also select a published, enforceable output cap. Never
silently trim an explicit limit. An average alone cannot lower the required
coverage. Apply the two stages above across qualified Responses, Chat, Messages
and Gemini routes; size other operations in their own supported units, not text
tokens. This policy does not enable a new route.

Keep the bound and its basis separate from the forecast. [Reserve atomically](#wallet-transactions-and-contention)
against available funds before dispatch, with independent key and supplier
checks. Distinguish money tied up in other holds from a balance that cannot
cover this request even after release. Suggest a smaller limit only when it is
known to fit. Never settle from the forecast or convert missing usage to zero.

### API source rates and the public tariff

**Current owner workflow.** In [Connections → API sources](../../hosted/server/EXECUTION.md#first-funded-text-request),
save the connection's purchase rates, then prepare its sale price. The
[editor](../../hosted/web/src/features/owner/pricing/SupplierPrices.tsx)
shows a **multiplier**: `100%` is cost, `125%` is a `+25%` markup.
Manual component overrides take precedence over the model multiplier, then
the source default, then cost. The [server](../../hosted/server/migrations/0038_supplier_prices.sql)
checks the price across the combined context-band boundaries. A supplier
override below cost is rejected. Saving terms does not admit the model or
publish a customer tariff.

In **Pool → Model rules**, review eligible supplier prices and publish one
tariff per offer. Text rates are USD per million tokens. Check the exact
wire, context bands and applicable cache-read/write components. An unknown
required cost or a cost above the selling rate [excludes that API route](../../hosted/server/migrations/0045_transport_tariff_fence.sql),
not all suppliers. Without eligible supply there is no new paid dispatch.
Repricing cannot alter [an existing hold or a committed purchase](../../hosted/server/tests/request_selection/supplier_tariff_cases.rs).

**Offer-level calculation.** The [pricing preview](../../hosted/server/tests/tariffs.rs)
uses **additive markup**, not the connection editor's multiplier. These
are calculation rules, not three required buttons or a dispatch permit:

| Model setting | How the server prepares selling rates for review |
| --- | --- |
| Use API default | Apply each approved source's own default to its purchase rates. An unset default supplies no proposal; an explicit `0%` proposes selling at cost. |
| Model markup | Use the seller's percentage for this offer **instead of** each API default. It is not a second markup and does not affect other offers. |
| Fixed sale prices | Use the exact component prices entered by the seller for this offer, across every source. A blank required selling rate blocks publication; it never falls back to markup. |

**Tariff templates** prepare fixed drafts. Each component uses the most specific
configured value: variant → model → catalog publisher → installation default.
Blank inherits; explicit zero does not. Applying a complete template copies
its rates to the draft. Saving a template never changes a draft or tariff.

**Group review.** [Model rates](../../hosted/web/src/features/owner/pricing/OwnerPriceDrafts.tsx)
applies a discount to eligible reference rates, not to a supplier's purchase
cost. Check which rows use a catalog base, preserve cache-read rates, replace
drafts or cannot publish. Preview does not change prices. Saving the reviewed
batch can change active offers; for increases choose
[immediate or scheduled activation](HOSTED_DEPLOYMENT_TARGET.md#price-and-model-change-walkthrough).
It does not turn on inactive models.

Markup is a percentage **of purchase cost**: `sale = purchase × (1 + percent / 100)`
for each component. Use exact decimal arithmetic and the [rate precision rules](HOSTED_CONTRACTS_TARGET.md#naming-value-types-and-schema-boundaries).
With one complete proposal, preview its marked-up prices. With several, preview
the highest **selling** rate for each comparable component across complete
proposals for that offer, not the highest raw purchase price. With none, there
is no markup-based tariff to publish. Compare only approved supply on matching
terms; temporary routing health does not enter the calculation. Fixed prices
bypass the markup calculation, **not** the cost check. A preview can flag
several suppliers as too expensive. Do not count them as available supply.

Saving a cost or default does not publish prices. On review the server shows
which offers would change and snapshots the rule and its inputs. Supplier edits,
discovery and outages never rewrite a saved, scheduled or effective tariff.
If a markup input changed since review, require a fresh preview before
[publication](HOSTED_DEPLOYMENT_TARGET.md#price-and-model-change-walkthrough). Customers see only the
published selling rates. A reservation and its settlement use that one tariff
even after a permitted fallback. The selected API and its purchase revision
belong to the physical attempt: they inform [routing](HOSTED_TARGET.md#shared-rotation-and-hosted-admission)
and expense estimates, not a customer surcharge or an official discount claim.
For finalized API usage, owner Usage shows the charge net of credits minus
valued purchase expense as an estimated margin, not an invoice or an allocation
of fixed subscription costs.

### API purchase limits

The seller funds the API directly with its provider. **No Relay limit** is the
default: Relay imposes no additional purchase ceiling, but the provider's credit
and quota still apply. A connector-confirmed lack of credit blocks the affected
supply until the connector confirms it can serve again. A stale or unavailable
balance is neither zero nor unlimited; use the connector's normal admission
policy. Relay neither moves supplier funds nor automatically replenishes them.

The seller can also set a **Monthly purchase limit** in USD per API connection.
It applies across that connection's models, aliases, keys and customers. Both
controls apply independently: a provider top-up does not reset the Relay limit,
and raising the Relay limit cannot fund the provider. The limit covers purchases
made through this connection, not the provider's whole invoice or the customer's
wallet. For example, with $100 prepaid upstream and a $60 Relay limit, Relay
can authorize at most $60 of bounded purchases while that limit applies.

Count purchases in the UTC calendar month of the pre-send permit, even in
no-limit mode. Before acknowledging each physical attempt, atomically record
its conservative upper cost at the saved **purchase** rates. Under a cap, the
month's accounted cost plus outstanding bounds plus this attempt's bound must
fit; unknown exposure is not zero. Settle the attempt once against supported
expense evidence, releasing any unused bound. Release in full on proven non-send;
after an uncertain send keep the bound counted until reconciled, independently
of customer settlement. An actual cost above the bound stays visible in full;
block that source variant until its bound is requalified, without charging the
customer the difference. Late evidence stays in the original month. Changing or
toggling the limit does not erase earlier purchases or cancel in-flight work.

If either control disallows a new attempt, skip only the affected supply. Another
qualified source in the request's approved supply scope may serve the same offer
under the existing ownership and retry rules, at the saved customer price. With
no eligible source, follow bounded wait/unavailable handling; a request proven
never sent releases its customer hold.

### Payment method builder

A new installation has **no merchant connections and no enabled payment methods**,
including Stars. The installation owner configures checkout under **Setup → Money →
Payment methods**. Customers choose how to pay; they do not connect merchants.

The local qualification build exposes this as **Admin → Payment methods**.
The private worker registers immutable capabilities for a provisioned sandbox
binding; no credentials, URLs or merchant identity are accepted by the owner
form. The local check covers supported choices and amounts, not provider
connectivity or payment qualification. A successful check applies to the exact
saved revision for ten minutes. Live merchant setup below is gated by HD-02.

One configured connection may publish multiple qualified methods, such as bank
card or crypto. Display groups are not payment methods. A method that requires
a bot or another channel needs a verified handoff tied to the same intent and
wallet. A browser redirect is not payment evidence. Do not fabricate channel
identities to enable unsupported methods.

1. **Add a connection.** Choose a server-installed adapter; enter the operator's
   merchant details and environment once. Show only its required fields and the
   installation's callback address where applicable. Save a draft with a vault
   reference. New integrations in a fork supply a server adapter, not arbitrary
   scripts, outbound URLs or rules for marking a payment successful in the UI.
2. **Choose what customers see.** Select supported methods and their display
   order. For each method, the owner chooses who pays the processing fee. With
   `merchant`, the seller absorbs it; with `customer`, the server adds it to the
   payable total and itemizes it before confirmation. Neither reduces the
   requested wallet credit. Allow only choices supported for that method and
   channel. The server quote
   binds the choice, fee, conversion, payable total and wallet credit; customers
   cannot override them. Previewing the list never initiates checkout. If the
   adapter cannot honor the reviewed total, do not open checkout at another price.
3. **Check, then enable.** An explicit check reports a specific missing field,
   unsupported channel or verification result; saving is not activation. HD-02
   qualifies the merchant, environment, method and channel. Use restricted
   qualification for an authorized funding/refund test before public activation.
   Editing a draft leaves the published revision in place.
4. **Change or disable.** Check the expected revision and require
   [confirmation of the exact action](HOSTED_CONTRACTS_TARGET.md#owner-confirmation-by-action).
   A disabled method disappears from new checkouts;
   an old unconfirmed quote cannot start one. An already-created intent, late
   callback or refund still uses its original merchant binding, method and
   accepted amounts. Replaying an event cannot credit the wallet twice.

**Top-up amounts.** The owner sets the minimum wallet credit, the ordered quick
amounts and whether to allow a custom amount (on by default). Store these in a
checkout-scoped configuration revision, separate from customer access.
Amounts are USD wallet credit before fees or currency conversion. The local
sandbox accepts whole USD cents; the customer API uses exact microUSD. Quick
amounts must be positive, distinct and at or above the minimum. Fixed-only
checkout requires at least one.

For each method, the server returns only amounts within its qualified limits.
With custom entry on, any supported credit within the effective range is valid;
with it off, only a listed quick amount is valid. Omit methods with no eligible
amounts. Enforce the same rules when quoting and before first confirmation: if
a selection is no longer eligible, require a new choice rather than substituting
an amount. Existing payment intents keep their accepted terms.

**Open invoices.** The default is three per customer wallet across all payment
methods. The owner can set the limit from 1 to 10 in checkout settings. Lowering
it never cancels existing invoices. Quotes use no slots. At confirmation, resolve
any replay or operation-ID conflict first. For a new operation, serialize the
slot check, quote claim and intent insertion per wallet in one database
transaction before calling the merchant. At capacity, return `429 open_invoice_limit`
with the wallet's open count and limit; leave the quote unused and make no merchant call.

Count intents being created, payable invoices and unresolved merchant outcomes.
A slot is freed once payment is verified or there is proof that no payable invoice
remains (including definite non-creation). Use the merchant's expiry terms, not
the browser timer or quote deadline. After a timeout, look up the stored operation
or merchant reference; escalate unresolved cases at the adapter's deadline.
Reopening takes no new slot; a verified late payment still credits the wallet once.

**Balance** lists only enabled, qualified methods for this customer and channel.
With none, new funding is unavailable; existing funds, payment status and receipts
remain accessible. There is no fallback to the operator of another installation.

### Estimation risk and provider expense

Stream estimates are customer policy, not confirmed usage/expense. Retain:

- final/partial/missing usage completeness and nullable component observations;
- the logical settlement reference and its basis/tariff/cap;
- estimator version, sizing/output counters, and observation gaps, without bodies;
- confirmed/estimated/unknown provider expense and its currency/evidence;
- divergence risk and bounded reasons for unobserved reasoning/cache, missing
  final usage, estimates, gaps, or waiver.

Merge cumulative snapshots once. Unknown expense cannot produce confirmed profit.
Compare matching currency and request/attempt coverage; preserve original
estimates as audit evidence after reconciliation.

### Wallet transactions and contention

Use short `READ COMMITTED` transactions with guarded updates, not a separate
balance read and unconditional decrement. Check the authenticated wallet, workspace
and currency and require `available >= hold >= 0`. A zero hold is valid only when
the complete published tariff and bound prove zero exposure for that request.
Keep its scoped request, reservation and once-only closure; no wallet funds move.
An unknown component cannot qualify as zero. For a positive hold the operation
claim, wallet update, reservation, balanced postings and price snapshot commit
together or all roll back.

Settlement/release conditionally closes the exact held reservation once. For
hold `H` and charge `C`, require `0 <= C <= H`, remove `H` from reserved, and
return `H - C` to available. Release uses `C = 0`. Losing concurrent closers
read the committed result instead of decrementing reserved again.

Use uniform lock order and bounded lock/statement timeouts. Retry whole
transactions for supported transient failures. A lost commit acknowledgement
requires same-operation lookup, never inference resend. All credit/refund/adjustment
and spend-counter writers use this accounting owner. Measure wallet contention;
`READ COMMITTED` does not remove locks or make arbitrary multi-row decisions safe.

Payments follow server intent → signed verified event → idempotent journal
credit → receipt. Bind intents and event deduplication to the configured merchant
and environment as well as provider IDs; sandbox credentials/events cannot post
to a live wallet even if external references coincide. Callbacks cannot choose the
workspace/amount. Duplicate, delayed, refunded, and out-of-order events have
explicit transitions; administrative money changes require actor/reason/reference.

### Money scenarios and worked checks

SC-03 expands the existing journal/reservation rules into customer-visible cases;
it does not select a merchant, real tariff, tax treatment or commercial permission.
All amounts below are synthetic test fixtures in USD, calculated as integer
microUSD. Each independent case starts with available `10.000000`, reserved zero;
the test hold is `2.000000`, not a required minimum balance or a model-price quote.

| Case | Ordered domain actions | Expected available / reserved / net request charge | Customer explanation |
| --- | --- | --- | --- |
| Normal completion | Reserve 2; observe supported final usage priced at 1.2; close once | `8.800000 / 0.000000 / 1.200000` | Two dollars were held; actual cost was 1.2; unused 0.8 became available |
| Proven zero exposure (instead of the 2 USD hold) | All applicable rates are explicitly zero; scope, finite bounds and physical capacity still pass. Close the zero reservation once. | `10.000000 / 0.000000 / 0.000000` | The request and its measured tokens are visible with a confirmed zero charge. With a required rate missing instead, reject before send. |
| Proven not dispatched | Reserve 2; cancel before any dispatch; commit release | `10.000000 / 0.000000 / 0.000000` | No generation was sent; release is shown only after commit |
| Disconnected, outcome unknown | Reserve 2; disconnect after possible execution; await evidence/deadline | `8.000000 / 2.000000 / pending` | The hold is not a final charge; disconnection alone proves neither success nor free use |
| Partial usage at deadline | No final usage; valid cumulative input prices to 0.4. Visible output alone would yield a 0.6 estimate. Settle the evidenced 0.4 only. | `9.600000 / 0.000000 / 0.400000` | Partial, not estimated or final; unmeasured output is unknown, not billed again. |
| Waiver at deadline | Previous uncertain case has no substantive forwarded output and no usable usage; apply launch waiver | `10.000000 / 0.000000 / 0.000000` | Reservation released by policy; provider expense may still be unknown/nonzero |
| Bounded estimate at deadline | Previous uncertain case has substantive output, no usable provider usage, and its saved estimator yields 0.6; settle | `9.400000 / 0.000000 / 0.600000` | Charge is explicitly estimated under the saved policy, not labelled exact |
| Late lower usage | After the 0.6 estimate, authoritative charge under the original tariff is 0.4; credit 0.2 once | `9.600000 / 0.000000 / 0.400000` | Original charge remains visible together with a separate correction |
| Late higher usage | Alternative to the previous row: after the 0.6 estimate, later priced evidence is 0.8 | `9.400000 / 0.000000 / 0.600000` | No additional customer debit; 0.2 is operator exposure, not hidden debt |
| Bound violated before settlement | With a hold of 2, supported final usage at the saved tariff prices to 2.3 | `8.000000 / 0.000000 / 2.000000` | Customer debit stops at the hold. Preserve the uncapped valuation and 0.3 discrepancy separately from actual provider expense; fence the affected paid route/variant pending sizing and tariff requalification. |

For each closure assert `available_after = available_before + hold - charge`,
`reserved_after = reserved_before - hold`, `0 <= charge <= hold`, balanced postings
and one operation identity. For the normal case, `8 + 2 - 1.2 = 8.8`; the initial
10 equals available 8.8 plus net charge 1.2. Repeat each closure/correction and drop
its first acknowledgement: all amounts must remain unchanged on recovery.

Payment steps are similarly explicit:

1. Validate the caller, funding policy, accepted quote and unique operation. Persist
   an intent before contacting the payment provider; no credit yet.
2. Replaying the same operation and quote returns the existing intent. Reusing
   its `operation_id` with a different quote, method, amount or currency is a
   conflict. To use another method while an invoice is open, the customer
   reviews a fresh quote and confirms it with a new `operation_id`. The second
   invoice does not cancel, replace or extend the first.
   Closing the checkout tab does not cancel the invoice. From payment history,
   the customer can reopen the same invoice while the original adapter confirms
   it is unpaid, still payable and resumable on this channel. The invoice's
   expiry governs this action, not the expiry of its already accepted quote.
3. Verify the provider event and match merchant/reference/amount/currency to the
   original intent. Unverified redirect, message or screenshot remains no evidence.
4. Post one balanced journal transaction per verified paid invoice and link its
   receipt. Equal amounts in the same wallet do not make two payments duplicates.
   A synthetic 5 USD top-up changes 10 to 15 once; three deliveries of that
   verified effect still leave 15.
5. Resolve delayed/unknown payment state by querying the same operation/provider
   reference. Notification failure never reverses a confirmed credit.

For a voluntary refund, the customer's request in Balance is not an accounting
event. On owner approval, the wallet lock orders the original payment's refundable
remainder and available-balance checks with inference admission. The journal moves
the amount from available to a distinct refund reserve. A private worker durably
claims the same operation before calling the original merchant. On confirmed
success the reserve moves to payment clearing once; on proven failure it moves back
to available. An unknown result keeps the reserve until lookup of that same
operation proves the outcome. Provider-specific escalation is HD-02, not the
inference-waiver deadline. The local implementation uses credited sandbox USD
principal only, in whole cents; fees and imposed reversals are outside that path.

For an approved synthetic 2 USD refund from a 10 USD wallet: reservation leaves
available 8 and refund-reserved 2; confirmed success leaves available 8 and reserved
zero with 2 returned externally; proven failure restores available 10; unknown
outcome keeps available 8/reserved 2 pending reconciliation. A duplicate success
cannot return another 2. The public reserved total includes inference and refund
holds, with separate breakdowns; a refund is wallet activity, not negative model
usage or provider expense.

An externally imposed reversal after spending is not an ordinary voluntary refund.
For example, a 10 USD funding event followed by 6 USD spend leaves 4 USD, not enough
to absorb a 10 USD reversal. Show restricted spending and the unresolved obligation;
do not write `-6` into the nonnegative spendable wallet, delete the 6 USD usage or
invent that the customer legally owes a recoverable debt. HD-04/09 must approve the
separate accounting representation and customer terms; absent that decision, paid
launch is blocked. In-progress inference holds keep their own closure rules.

## Usage and operator views

Store tenant/key-scoped logical outcomes and separate physical attempts with
route revision, execution certainty, usage, expense, retry reason, and risk.
Never sum the logical charge once per attempt. A shared key identifies a key
and workspace, not the human who used it; individual attribution needs assigned keys.

Store a sanitized, length-bounded User-Agent label (at most 256 characters) as
untrusted client metadata. Strip control characters and redact known credential
patterns; never use it for authentication, pricing, authorization or proof of a
person/application. Keep the original authenticated workspace/key/user linkage
separate and snapshot a safe display label so later renames do not alter ownership.
Do not log all request headers to obtain this field. Full IP addresses are not
part of normal usage; short-lived abuse controls have separate restricted storage.

User views are tenant-scoped. Privileged changes/reads are audited. Operational
logs, audit, usage, expense, and journal have separate access/retention. No raw
prompts, responses, cookies, authorization, or provider bodies by default; authorized
continuation content is the separate policy above. Metrics labels are bounded,
not key/user/prompt/arbitrary-input labels. Deletion retains required financial
records while removing eligible personal data.

### Errors and production diagnostics

Diagnostics ship in the first release through role-scoped interfaces.
A user should understand what happened, whether output or
money is affected, what is known versus uncertain, and the next safe action.
An owner should follow the same request across admission, attempts, execution and
settlement without reading customer content. No new log-search/incident platform
is required: use the existing core observations, Hosted durable records, bounded
structured logs and the documented monitoring stack.

#### Diagnostic audiences and navigation

| Audience | Browser surface | Information and authority |
| --- | --- | --- |
| Customer | `/app/usage`, own request detail | Safe explanation, stable code, request ID, observed outcome, usage completeness, reserve/charge status and safe next action; own workspace only |
| Installation owner | `/admin/usage?tab=errors`, detail at `/admin/usage/requests/{request_id}` | Authorized usage filters and request receipt with the primary observed issue, code, usage and separate charge state |
| Installation owner | `/api/hosted/v1/admin/operations/*` (control API) | Background jobs, refresh/payment/settlement/backup/storage incidents, alert state and diagnostics controls |

The owner's Issues filter applies to the Usage list. The operator table is not
exposed to customers. Background incidents do not become fake inference
requests. Paired Desktop clients may read only safe request/error detail within
their [Usage scope](HOSTED_TARGET.md#desktop-hosted-scope). Extended capture and its session
administration require owner browser authority; starting capture requires
[owner confirmation](HOSTED_CONTRACTS_TARGET.md#owner-confirmation-by-action).

#### Normalized diagnostic record and evidence

Keep a versioned allowlisted diagnostic DTO, shared by server projections and typed
web/desktop clients. Reuse core error codes and `ErrorOrigin`; do not reclassify
origin from an English message, a code prefix or an HTTP status. Hosted operational
failures also identify their emitting component. Source attribution is not proof
of root cause: show "cause not established" when evidence is insufficient.

| Field/group | Meaning and constraint |
| --- | --- |
| `diagnostic_version`, `event_id` | Schema version and server-generated event identity; duplicate event delivery does not create another occurrence |
| `occurred_at`, `observed_at`, `sequence` | UTC event/collection times and source-local ordering; distinguish delayed observation, do not invent unrecorded stages |
| `workspace_id?`, `request_id?`, `attempt_id?`, `job_id?`, `correlation_id` | Server-established links; a request event needs its workspace/request, an operations event needs its real job/component context |
| `component`, `stage` | Emitter and observed execution phase, independently from alleged cause |
| `origin?`, `code`, `category` | Core `provider`/`account`/`relay` origin where observed, stable code and UI category; absent origin is unknown, not a new core enum variant or an inferred account fault |
| `severity` | `info`, `warning`, `error`, `critical`; operational importance, not a replacement for execution outcome or root-cause evidence |
| `summary_key`, `safe_parameters` | Locale dictionary key and bounded allowlisted parameters; no arbitrary provider/body interpolation |
| `cause_status`, `evidence` | `confirmed` or `unknown` cause with typed safe supporting observations; missing evidence stays missing |
| `execution_certainty?`, `execution_state?` | Request-only projection of sending/execution evidence and canonical logical outcome; not applicable to an unrelated background event |
| `accounting_state?`, `settlement_basis?`, `usage_completeness?` | Request-only projection from the accounting/usage owners; pending is not zero, failed execution does not imply refund |
| `next_action`, `retry_after_seconds?` | Evidence-derived action, not a guess that every transient-looking error is safe to resend |
| `coverage`, `expires_at` | Complete/partial/unavailable retained detail and expiry; missing diagnostics cannot render as an empty healthy system |

Diagnostic stage names are `authentication`, `admission`, `queue`, `reservation`, `dispatch`,
`upstream_read`, `protocol_conversion`, `client_delivery`, `continuation`,
`checkpoint`, `settlement`, `payment`, `credential_refresh`, `backup`, `retention`, `storage`,
`configuration`, or `unknown`. H01/H12 map actual observation points to these
names; a stage is recorded where observed, not inferred from the final error alone.
Stable categories are `authentication`, `policy`, `capacity`, `quota`, `timeout`,
`transport`, `protocol`, `cancellation`, `accounting`, `payment`, `storage`,
`worker`, `configuration`, or `unknown`.

Owner-only evidence may include safe HTTP statuses, protocol/adapter version,
bounded allowlisted structural field/type/offset information, route revision and
validated upstream correlation ID. Keep source/key references as internal IDs or
masked labels. No raw body, tool arguments, arbitrary JSON field names, full URL
query, auth assertion, cookie, secret, or free-form exception dump. Redaction after
capturing everything is not the data-collection policy.

For each code/category, H12 fixes a message key, severity rule, evidence predicate,
customer-safe projection and next action. The emitting component owns the code;
the UI owns translation. An unfamiliar code displays "Unclassified error" with a
safe reference.

#### Owner errors list and request detail

Default to a seven-day UTC reporting window. The Issues filter shows
one row per logical request with a known failed/incomplete outcome, unresolved
outcome, or an accounting problem requiring attention. A completed request with
failed settlement remains visible, with its successful execution clearly separate.
Normal confirmed cancellation and recovered attempt failures are separate optional
filters, not automatically red system failures. Historical failures are not erased
when later evidence resolves uncertainty; the current state and history differ.

The [owner list](HOSTED_WEB_TARGET.md#ws-20--usage-errors-and-request-details)
shows time, public model and pool source. Keep the outcome and charge state
visible on narrow screens. Use the same dialog for a row and an exact ID lookup.
Keep customer/key, accounting and diagnostic selectors available through
links and the [owner API](../../hosted/server/OPERATIONS.md#owner-usage)
without requiring a toolbar control for every field. Search and filter values
are bounded selectors, not SQL, regex execution or an authority override.

Separate summary counters for failed, incomplete, uncertain, confirmed cancelled,
accounting-problem requests and failed physical attempts. Explain that the counters
may overlap: do not sum them into a fictitious number of failed requests. If showing
a failed-request rate, name it and use `failed / (completed + incomplete + failed)`;
exclude active, uncertain and confirmed cancelled work, disclose the denominator
and show unavailable when empty. Keep failed-request, completion and internal
service-defect rates distinct.

The [request receipt](../../hosted/web/DESIGN.md#request-receipt) separates
execution from settlement. Show the observed problem once, measured durations
and usage completeness. Socket writes do not prove human receipt. The journal
and reservation projection supply the active hold, pending state or posted net
charge. Show the original charge and amount returned only after a committed
correction. A diagnostic event cannot claim a refund.

Keep the attempt timeline, supplier valuation, tariff revisions and internal IDs
out of the dialog. The authorized API retains this evidence under the logical
request. Physical attempts explain why another
attempt was permitted, with available non-execution evidence. A recovered attempt
failure does not change a successfully completed request to failed. Viewing a
problem, acknowledging an alert or copying a summary never retries execution,
changes a tariff, releases money or changes pool membership.

#### Customer wording and safe next actions

The customer sees its own request's stable public code/ID, short explanation,
known execution/charge state and next action. Omit upstream identities, physical
route/attempt diagnostics, internal exception details and other customers. Unknown
financial/execution data has an explicit pending/unavailable state, not a reassuring
but unsupported "no charge" message.

| Observed situation | Example English summary | Required explanation/action |
| --- | --- | --- |
| Client connection closed, completion unknown | "Connection closed; request outcome is being checked" | Show uncertainty and real hold status; refresh status rather than suggest blind resend |
| Invalid upstream response shape | "Could not process the model response" | Preserve stable adapter code; owner gets safe stage/shape evidence, not a fabricated cause or raw body |
| Capacity unavailable before dispatch | "No capacity is currently available" | Retry guidance only with proven non-dispatch; show release only after committed closure |
| Upstream credential requires renewal | "The model is temporarily unavailable" | Owner receives connection-specific renewal guidance; customer sees no account identity |
| Completed output with pending settlement | "Response completed; charge is being reconciled" | Distinguish completed execution from pending money; do not offer another generation as repair |

`next_action` is one of `retry_when_allowed`, `wait_for_capacity`, `check_status`,
`fix_request`, `sign_in_again`, `owner_recovery`, `contact_support`, or `none`.
H12 defines the evidence/permission predicate for each. `retry_when_allowed`
requires proven pre-execution rejection/non-send and current policy/grants; an
HTTP 429/5xx or retry-after value alone is insufficient. The existing control API's
`retryable` flag must agree conservatively with this contract. Inference duplicate
responses retain their existing no-reexecution/idempotency policy.

Offer "Copy support summary" as an explicit action: schema/build version, time,
safe code, request/correlation ID, permitted state fields and coverage. Do not
include prompts, responses, full keys, account email, unrelated events or current
browser URLs/query strings. Never upload a support bundle automatically. Localized
labels and accessible text convey outcomes without relying on red/green alone.

#### Browser failures and unavailable services

The web shell and feature boundaries must render a safe fallback for an unexpected
render failure instead of a blank page. Distinguish a failed reporting read, session
expiry, permission denial, incompatible API version and unreachable backend. A
connection failure stays unclassified until its network, proxy or server cause
is confirmed. Classify deliberate navigation/request aborts separately from incidents.

Keep the last successful snapshot visibly stale with its time, or show unavailable;
never replace failed usage/balance reads with zeros. Retrying a safe read is separate
from submitting payment, key creation, refund or inference again. After a mutation
loses its response, look up the existing operation/status according to its domain
contract; reloading an error boundary cannot repeat the mutation.

Browser support summaries contain only frontend build/API version, time, a stable
local error code, route template and the last relevant server request ID when
available. A browser-only reference is labelled local and cannot masquerade as a
server request. Exclude query strings, DOM/form contents, arbitrary exception text,
stack traces and client-storage dumps. Keep production source maps in restricted
build artifacts, not public static assets. Do not install a third-party session
replay/error collector or an unrestricted browser-log upload endpoint for launch.
Browser-only failures reach support through explicit copy/share; backend diagnostics
cannot claim to have observed a failure recorded only in the browser.

#### Operations, alerts and temporary diagnostics

Use the owner operations API for refresh, payment, reconciliation, worker, database,
storage and backup failures, with last occurrence, component, safe code, count,
impact, current condition and runbook. Group repeated notifications by stable
component/category/source scope, not raw message text or a customer's prompt.
Keep request failures distinct from background failures, even when linked by a
correlation ID. Pre-authentication failures are bounded security/operations events;
an unverified request field cannot assign them to a customer.

Default cancellation produces no service-outage alert. Recovered retry noise and
repeated quota failures are grouped; sustained rates or latency can raise a warning.
Stuck settlement/holds, unavailable durable stores, failed refresh across usable
capacity and missing backup delivery follow explicit threshold/runbook rules.
Define severity, observation window, threshold, recovery condition, cooldown and
notification destination before enabling each alert. Acknowledgement records
operator receipt; resolution requires the defined recovery condition.

Normal production diagnostics are always safe and bounded. Extended diagnostics
add only approved timing/state/structural metadata, not customer content. They do
not require a debug binary or a public developer console. Starting capture requires
an owner session, CSRF protection, one-use confirmation, an audited reason and
one explicit request/job scope or allowlisted component/source combination.
No arbitrary log query, filesystem read, all-headers mode or unrestricted global
capture is exposed through the API.

Proposed launch defaults: 10-minute duration, 30-minute hard maximum and one active
extended-capture session per installation. Event/byte/rate budgets are finite
required deployment settings qualified in H16; an unset budget disables capture.
Server-enforced expiry/budget exhaustion, owner revocation and explicit stop end
capture. Repeated calls cannot extend its original deadline. After restart, restore
only an authorized unexpired session with recoverable budget counters; otherwise
stop it. Every start/stop/expiry has an audit record without captured payloads.
Show scope, remaining time and consumed budget while active.

Do not expose stack traces, SQL, raw exceptions or backend file paths to customers.
Do not serialize request/config structures with generic debug formatting. Required
settlement evidence and privileged-action audit remain durable domain obligations;
optional diagnostic detail is not a second billing journal. A failed diagnostic
sink or full optional buffer must not generate another request or lose a charge:
mark coverage incomplete, bound/drop optional detail, and raise a safe health signal.
Keep collecting minimal mandatory evidence or apply the existing fail-closed rule
for the affected domain. Prevent recursive "logging failed" event storms.

### Initial data policy

These are proposed launch defaults, not existing Desktop settings.
The owner can shorten eligible retention; extending it requires a documented
purpose, customer notice and bounded storage. Lifecycle cleanup is a monitored,
idempotent job; deleting an account cannot bypass financial reconciliation.

| Data | Default and access |
| --- | --- |
| Prompts, answers, raw provider bodies and auth headers | No operational logging or response-replay archive |
| Request/attempt detail, safe errors and User-Agent label | 30 days; own workspace for customers, audited operator access |
| Optional request-linked `diagnostic_events` | At most the request-detail 30-day window; owner-only technical evidence, customer projection allowlisted separately |
| Daily token/charge aggregates without User-Agent or bodies | 365 days for customer reports; journal remains authoritative |
| Model health observations | Retain the bounded 7-day status window, including evidence still valid at its start. Expose only scoped aggregate intervals; expiring history never changes route authorization. |
| Customer notices / terminal notification outbox and delivery detail | 30 days for scoped in-app notices, 14 days after terminal delivery/outbox state; never extend owning data expiry or retain raw messages/recipient secrets |
| Readiness observations | 30 days of safe check evidence; current validity still depends on revision/expiry, privileged activation audit follows its own policy |
| Operational logs and non-request `diagnostic_events` | 14 days, redacted, operator-only; no customer-visible installation event feed |
| Extended-capture events and `diagnostic_sessions` | Request milestones expire 168 hours after request start, never reset by capture; session metadata 14 days after closure, privileged audit 180 days |
| Security and privileged-action audit | 180 days; restricted, append-only access; never store login assertions or tokens |
| Optional encrypted continuation payload | Off unless a supported route explicitly needs and permits it; then 24-hour TTL, 8 MiB per session and 256 MiB per workspace, with a separately configured global cap; reject unsupported resume rather than retaining more silently |
| Provider credentials and identity-provider client secrets | While explicitly registered; encrypted vault; removal revokes/deletes live references and fences pending work |
| Journal, payments, refunds and settlement evidence | No automatic purge in the initial implementation; set a jurisdiction-reviewed archival/deletion schedule before paid launch, separate from optional usage detail |
| Encrypted backups | Daily snapshots retained 30 days; owner-only recovery keys held separately; deletion/expiry and revocation reapplied before restored traffic |

Continuation metadata expires with its turn/session; financial references may
survive without content. Use explicit deletion/tombstone records so a restore
cannot revive removed identities, credentials or retained payloads. Backups age
out rather than promising immediate physical erasure from every prior snapshot.
Notify customers of these boundaries. No raw request capture is enabled for
support; credential exports require a separate explicit privileged action.

Capture expiry stops collection; it does not promise instant deletion of already
permitted evidence. Compute each event's expiry at write time from its class and
the earlier owning-detail expiry where applicable. Linking an event to a request
does not make otherwise forbidden operational/account data customer-visible.
Expired optional detail is deleted independently of journal, reconciliation and
audit obligations; those domains retain their own minimal required evidence, not
an indefinite duplicate diagnostic payload. Cleanup and restore reapply the same
cutoffs. Session metadata expiry cannot erase the required start/stop audit trail.

Initial customer session design: 7 days absolute or 24 hours idle. Administrator
session limits and recent proof follow the [owner session policy](../../hosted/server/OPERATIONS.md#owner-confirmation).
Revoke sessions/keys on security recovery and enforce limits server-side; provider
policy may be stricter.
Idempotency claims retain canonical digests, not bodies, for at least 7 days after
terminal settlement and longer while execution/reconciliation remains open.
