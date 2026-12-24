# Zenith Relay roadmaps

Desktop and Hosted share Core, not acceptance results. Start with the first
unverified condition in the relevant product's priority table.

## Where to start

| Product and order | Existing checks | Acceptance beyond local fixtures |
| --- | --- | --- |
| [Desktop delivery focus](DESKTOP.md#delivery-focus) | [One conversation](DESKTOP.md#qualify-one-route) · [synthetic checks](DESKTOP.md#first-local-checks) | [Installed clients and live providers](DESKTOP.md#current-confirmation-scope) |
| [Hosted engineering priorities](HOSTED.md#engineering-priorities) | [Local coverage](HOSTED.md#local-coverage) · [funded request](HOSTED.md#funded-request-regression-checks) | [Restart](HOSTED.md#management-restart-drill) · [capacity](HOSTED.md#capacity-drill) · [release blockers](HOSTED.md#remaining-release-work) |

## Find the acceptance criteria

| Change or question | Desktop and shared Core | Additional Hosted evidence |
| --- | --- | --- |
| Sign-in, quota, renewal, revocation | [Connector lifecycle](DESKTOP.md#future-connectors) · [partner checks](DESKTOP.md#partner-regression-cases) | [One source and route](HOSTED.md#qualify-one-additional-route) · [limits and settlement](HOSTED.md#partner-route-checks) |
| Streams, tools, cache, history or restart | [One changed wire](DESKTOP.md#if-a-conversation-fails) · [conversation measurements](DESKTOP.md#measure-a-conversation) | [Durable ownership](HOSTED.md#h11--continuations-and-durable-completed-turns) · [converted requests](HOSTED.md#partner-route-checks) |
| Queue, routing, proxy or throughput | [Local contention](DESKTOP.md#concurrency-and-load) · [matched measurements](DESKTOP.md#p1--measured-routing-and-performance-work) | [Execution topologies](HOSTED.md#execution-topologies) · [bottleneck checks](HOSTED.md#isolate-a-bottleneck) · [long streams](HOSTED.md#long-stream-peak) |
| Storage, reports, upgrade or loss of a host | [Local recovery](DESKTOP.md#qualify-one-route) · [client profiles](DESKTOP.md#future-application-integrations) | [Retention and exports](HOSTED.md#h12--usage-reports-export-and-retention) · [release recovery](HOSTED.md#h16--deployment-operations-and-recoverable-release) |
| Client or product expansion | [Application checks](DESKTOP.md#future-application-integrations) · [candidate improvements](DESKTOP.md#evaluate-a-client-improvement) | [Existing release blockers](HOSTED.md#remaining-release-work) · [later expansion](HOSTED.md#post-release-expansion) |
| Paid release | A local sign-in is not commercial permission. | [Opening conditions](HOSTED.md#public-opening-work) · [journey and sign-off](HOSTED.md#h17--end-to-end-paid-product-acceptance) |

<a name="hand-off-a-result"></a>

See [current behavior](../architecture/README.md#how-the-pieces-fit),
[deployment](../../hosted/server/OPERATIONS.md) and
[how to hand off a result](../CONTRIBUTING.md#hand-off-a-result).
