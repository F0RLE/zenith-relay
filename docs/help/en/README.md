# Zenith Relay

Use a **pool** to let Relay choose an available connection for each request
and show you the result in **Usage**. To use one account or API source
directly, [work without the pool](#work-without-the-pool).

[Quick start](#quick-start) | [How Relay works](#how-relay-works) |
[Overview](#1-overview) | [Connections](#2-connections) | [Pool](#3-pool) |
[Access](#4-access) | [Usage](#5-usage) |
[Recovery](#6-recovery) | [Settings](#7-settings) | [Errors](#8-errors)

## Quick start

Install your client and have an account or provider API key ready.
On a Mac, see [Install on macOS](#install-on-macos) before opening Relay.

### First setup

If you have no connections, a guide appears near the bottom of the sidebar
in **Computer** mode. On the first step, select the globe to change languages.
Select the current step to go to the right control.
You decide when to perform each action. **Done** means Relay checked the app
profile and available models without sending a request to a provider.

Select **×** to hide the guide. To show it again, select **Help → Open guide**.

### Connect an application through the pool

1. Select **Computer**. For your first text request, choose one connection:
   - **Account:** open **Connections → Accounts → Sign in**. Choose **SIWC**
     or **Excel** and [complete sign-in](#account-sign-in).
   - **API key:** open **Connections → Sources → Add source**. Choose the
     provider, enter its key and [save the source](#api-sources).
2. Open **Pool → Members**. If the connection isn't listed, select **Add**,
   choose it and confirm. One member is enough.
3. In **Pool → Model Rules**, check that the model you want is enabled.
4. Under **Pool → Connect**, choose [ChatGPT](#chatgpt),
   [Claude Desktop](#claude-desktop) or [OpenCode](#opencode).
   If the local API is stopped, Relay starts it before connecting.
   Save your work first: Relay closes Claude Desktop to update its profile.
   For other clients, [enter the local API address and key](#local-api).
5. In the client, choose the model and send a short message. Open
   **Usage** in Relay. The new row shows the result and the pool member.

If you see **New provider** instead of **Add**, check whether the connection
is already a member. If it isn't, [check eligibility](#check-these-first).
For images, see [Image requests](#image-requests).

### Work without the pool

- **Codex:** on the account card, select **Launch in ChatGPT** to switch accounts.
  SIWC and Excel (BPS) require the pool.
- **API:** add a source in **Connections → Sources**, then choose your
  application with **Launch** at the bottom of the card.

Direct requests bypass rotation and the **Usage** log. Return to the pool
through **Pool → Connect** in **Computer** mode.

## How Relay works

A pooled request follows this path:
**application → Relay API → eligible member → provider**.

- **Connection:** a saved account sign-in or an API address with its key.
- **Pool member:** a connection allowed to receive requests through Relay.
  Saving a connection and adding it to the pool are separate actions.
- **Model:** an exact provider model ID with its own access requirements.
- **Client:** the application that sends requests. Connect it to the pool
  after adding members.

### Operating modes

| Mode | How it works |
| --- | --- |
| **Computer** | The pool and API run on this computer. |
| **Relay Hosted** | The pool and API run on the server. Manage them in the app or a browser. |

In **Computer**, closing the window keeps Relay in the tray; quitting stops
the local API and automations. Changing modes keeps the local API running and
credentials on this device.

Choose **Relay Hosted**, enter the server address and select **Sign in**.
Relay remembers the verified address. If the server is unavailable, Relay
retries on the sign-in screen. Editing the address stops retries.

Open **Appearance** in the sidebar to change the language or theme without
leaving the server. Choose **Relay Hosted** again to change the address.
Owner sign-in does not pair this computer. For an existing pairing, select
**Paired device → Check access**. Pairing does not grant owner access.
**Forget on this computer**
removes the local pairing. Revoke the grant on the server to end device access.

### Copy API sources to a server

This requires an active pairing with an HTTPS server. The copy action is
not in the owner panel.

1. After checking device access, open **Connections → Copy API sources to the server**.
   Choose up to eight Responses sources and verify the destination and routes.
2. In the owner panel, open `/admin/connections?tab=api#desktop-access`.
   Paste the review text into **API sources**. Approve each source with your passkey.
3. Within ten minutes of approval, choose **Check server result** and
   **Copy to server** on that row in Desktop.

The copy includes the source's assigned proxy and its authentication, or keeps
the route direct. **Shared proxy** marks sources that keep the same proxy on the
server. Your local connection is unchanged. The new connection is
saved outside the server pool. If the result is unclear, check the same operation
before clearing its local review.

### Install on macOS

Move the downloaded DMG application to **Applications**. The build is ad-hoc
signed and not notarized. If macOS blocks the first launch, use
**System Settings → Privacy & Security → Open Anyway** for this application.
Do not disable Gatekeeper for the whole system.

If the release checksum matches but macOS still reports the app as damaged,
remove quarantine only from the application:

~~~sh
xattr -dr com.apple.quarantine "/Applications/Zenith Relay.app"
~~~

## 1. Overview

**Overview** shows pool activity, connections, models, errors, and charts.
Filter by period and connection; open **Usage** for individual requests.

### Reading the charts

**Today** covers 24 hours including the current hour; **Week**, 7 days;
**Month**, 30 days, in local time. The connection filter applies to charts and
**Requests/Errors**. Errors count all recorded failures; **Connections** counts
enabled accounts/API sources; **Models**, the pool's published models.

| Chart | Meaning |
| --- | --- |
| **Token usage** | Input includes instructions/history/tools and cache reads/writes; output includes reported reasoning. Left axis: tokens; right: cache-hit %. |
| **API equiv. used** | Estimated cost at API prices. Coverage depends on available prices. |
| **Requests** | Requests per interval, including errors; individual outcomes are in **Usage**. |
| **Performance** | **Average speed**: all output tokens/s, including reasoning, over the whole request including wait time. **Output speed**: estimated rate after the first token, excluding reported reasoning. Click a label to toggle its line. |

Purple dashes show **Cache hit rate**, the cached share of input. Headers summarize
the period; speed is total tokens/time. Hover or focus for exact values.
Gaps/**—** mean unmeasured; warnings indicate loading errors.

### Weekly quota in $

This chart estimates the value of a full week of quota from usage in Relay.
It is not a cash balance.

- **How it works.** Relay needs two readings covering at least 5% of the
  weekly allowance and known prices. It sends no extra provider requests.
  Each account in a workspace counts once. Plus and Pro are separate.
  For SIWC, link Excel or Codex for the same account and workspace.
- **What to compare.** Start with **All models**. Selecting one model
  excludes mixed-model intervals. Menus appear only when there is a choice.
- **Why the current estimate can be blank.** It uses current prices and
  favors readings from the last day. It expires at reset or 72 hours after
  measurement began, whichever comes first. History stays visible. Hover or
  focus an hourly or daily point for its time, value at the prices then
  and range if available.
  Direct subscription use and delayed quota updates can reduce accuracy.

### Balances and estimates

Balance and quota come from providers; **API equiv. used** is Relay's estimate at API prices.

**No balance API** means unreadable. **Stats access denied** is a
statistics refusal; model requests may still work. Failed refreshes retain
the last value, marked stale.

## 2. Connections

Save accounts, API sources, and proxies, and configure automations here.

### Account sign-in

Open **Connections → Accounts → Sign in** and choose a method:

<!-- relay:topic:sign-in -->

- **SIWC** is the standard sign-in method for the pool. Allow access to your ChatGPT plan when you sign in.
- **Excel** lets you send requests through Excel and see the account's quota.
- **Codex** lets you switch accounts in Codex. You may need a mobile number to sign in. SIWC and Excel don't normally require one.

Under **Sign in to see quota** on the SIWC card, choose **Excel** or **Codex** and sign in to the same account.
A new method uses the card's network settings. A saved method uses its own.
If a proxy applies, the sign-in button says “via proxy”.
If Relay offers **Sign in again with SIWC**, use it to reauthorize the SIWC connection itself.

<!-- relay:topic-end:sign-in -->

For Codex, see [image requests](#image-requests). Excel and SIWC require manual
pool admission and access checks for their own authorization.

1. In **Connections**, select the sign-in method. On Windows select **Open sign-in
   page**. Right-click a field in **Sign-in details** or on the sign-in page to edit text
   without hiding the form. On macOS or Linux select **Open sign-in window**.
2. Sign in: Relay saves the account and closes the dialog.
3. Add the account to **Pool** manually when needed.

To switch routes, finish active requests, select the client badge, and click
**Connect**. Relay finds a matching saved connection or opens sign-in. Ambiguous
matches stop the switch. Each method keeps its own authorization and quota.
Switching preserves sign-ins, **Notes**, weight and concurrency but clears the
image-only opt-in. Check automation model compatibility: rules follow the
selected route. Codex/BPS can use saved **Notes** on all three OSes; new accounts,
missing **Notes**, and SIWC require manual sign-in.

**Sign in with a proxy** uses the only compatible HTTP(S) proxy or offers a choice.
HTTP does not encrypt the proxy password. HTTPS verifies the proxy certificate.
Right-click reuses the previous choice, if available, only for new accounts.
A proxy configured for the card or method is required for sign-in, quota reads
and requests; a proxy failure never falls back to direct access for SIWC or
Excel. Direct access applies only when no proxy is set and pool policy permits it.
If Relay can't copy network settings when adding Excel or Codex to SIWC, select **Sign in with a
proxy** in the error dialog. Choose a proxy manually and sign in again to the
same account and workspace.

Each sign-in window starts a new session without prior cookies (InPrivate on
Windows).
A card keeps one Relay-generated device profile across restarts and
reauthentication, whichever method is selected. Pool requests use that card
profile instead of your computer's or another connection's identity. A new
method added to the card keeps its own sign-in storage. A draft profile is kept
only after the account is saved; canceling removes it.
When adding an account or signing in to see quota, the timer starts when
you open the form or sign in with a proxy.

In the card’s **Notes** or **Sign-in details**, use the pencil to edit saved
details. Empty notes open for typing. Relay encrypts a new account’s draft as
you type. It survives cancellation and restarts. Only drafts opened in this dialog move
to the card’s **Notes** after sign-in. Clear all fields to discard a draft.

**Mailbox link** saves the HTTPS link, not the code. When signing in again,
copy the link or choose **Get code** if a path segment or query parameter
matches your **Email** address. Relay checks text, static HTML or JSON.

For an existing **Excel** account, right-click **Sign-in required**
to use saved email/password and optional authenticator 2FA. Left-click stays manual.
Sign-in uses the account's network settings on Windows, macOS and Linux.
CAPTCHA, additional checks, consent, unfamiliar forms or a 45-second limit
leave the same page available for manual continuation. On Windows select
**Sign in manually** to stop autofill; on macOS or Linux select
**Open sign-in window**. Email/SMS codes and social sign-in remain manual. Relay validates account
identity before saving; adding a route never reuses another client's grant.

If the sign-in page reports deactivation, select **Close**. When signing in
again, **Move to trash** removes only the displayed sign-in method from the card.

If SIWC confirms exhausted quota before generation, Relay cools that connection
and selects the next eligible pool member. Once generation starts or execution
is uncertain, the request is not replayed.
After changing your email, choose **Sign in again** on the original account card.
Use the same method and workspace.
The close button or Escape cancels sign-in before saving.

### Import, export, and account state

In **Import**, choose files or paste text. You can also drop files into Relay.
Select accounts or individual sign-in methods. Errors appear next to each record.
Use the back arrow to change the source without importing. After a partial
failure, retry only failed records.

**Options → Add selected to pool after import** applies to eligible Excel connections
and API sources. Add Codex separately from its account card. You can import
a Free account, but the card only offers pool access if a model is available.
See [image availability](#image-requests) and [Codex text access](#text-models-through-codex-sign-in).

Sub2API account exports also work with the API's `data` wrapper. From a 9Router
JSON database export, Relay reads only Codex OAuth connections. If a CLIProxyAPI
file has SIWC selected, sign in with SIWC in Relay.

**Export** selects all available sign-in methods on the chosen cards. Uncheck
unwanted methods, enter a password and download `.json.age`. **Advanced**
includes notes, proxies and the package description. **Settings → Pool data →
Require a password for exports** is on by default. Turning it off allows plain
files, clipboard exports and other formats.
**Include notes** adds the saved email, phone, password and 2FA secret.
The preview groups those methods and marks the one selected in the file.
Unverified associations are saved as separate connections; link them in
**Connections**. When reimporting a matching connection, **Fill in notes**
only fills empty fields.

Share the password
separately. To import, drop the `.age` file into Desktop and enter its password.

Excel transfers the session data present in the file and also supports
Sub2API. For SIWC, use Zenith and sign in again on the new device. To include
a separate note in a Zenith file, open **Package description**. Keep the file
private and do not use the same refresh token on two devices.

When signing in again, a hint below **Sign-in details** can show a previous proxy
sign-in or a country from a proxy check. It does not change the route.

Moving accounts is local only. It requires Relay for Windows and a trusted
HTTPS `localhost` server built with `local-account-workspace` in compatibility mode.
Strict mode and remote servers do not support this move. Sign in as the owner
in the launcher, select up to 32 connections (including linked sign-ins) in
**Connections → Accounts** and choose **Move to server**. In the server pane,
choose **Move to Desktop** to bring them back. A move keeps saved sign-ins and
removes the cards from the source. Add them to the destination pool separately.
Cookies and browser storage are not moved:
the receiving card creates its own profile, and the source profile is removed
only after the move is confirmed. After a disconnect, reconnect to the same
server and choose **Resume account move**.

Cards and plan filters use the selected or a linked sign-in's plan. If SIWC
has no quota readings, Relay shows fresh Excel/BPS quota or falls back to
Codex. A linked Excel or Codex reading supplies quota (and available reset
credits) only; it does not move generation to that method. A standalone SIWC
card without its own reading or a linked reader shows `—` for unknown quota.
Confirmed BPS exhaustion pauses SIWC; BPS errors don't sign it out.
The meter keeps the linked reading and reset time even when SIWC hits its limit.
Hover over or focus the account icon for status and the next retry, if known.
**Refresh** on the card checks access, models and quota. Hover or focus for the source and
freshness. Credits age separately and remain visible until a complete read.

Choose how much quota to keep on **5 hours** or **Weekly**. With **Keep 33%**,
Relay stops sending new requests when 33% or less remains. **0%** removes the
limit. A quota reset keeps it. Drag or use arrow keys in 1% steps. Scrolling
edits only a focused slider.

The key shows token expiry (hover for date; `—` if unknown).
A refresh token may renew access; a revoked session needs sign-in.
Retry network failures later; credential recovery preserves your enabled state
and membership. Follow the card's sign-in hint. The shared visibility control
reveals account details hidden by default.

**Remove from pool** stops new assignments but keeps the connection.
Left-click **Delete** in **Connections** to move an account to **Trash**: sign-in
data and its browser profile stay, pool participation and background tasks stop.
**Trash → Restore** returns it disabled and outside the pool; enable and add it
separately. Right-click **Delete → Delete permanently** (or use the action below
a Trash card), then confirm to irreversibly remove the account, sign-in data and
browser profile.
**Include account proxies** (Zenith or CLIProxyAPI) saves the addresses and
credentials for the selected connections. CLIProxyAPI exports one Codex connection
per file. Relay ignores file proxies by default. Select **Import proxies with
accounts** to use them for new accounts only. HTTP(S) proxies require a port.

### Account timezones

The timezone follows the assigned proxy's observed exit IP automatically.
Hover over the proxy for its timezone and check time.

Checks run in the background even while Proxies is closed. An observation stays
valid for 15 minutes and refreshes before expiry; failures retry after a delay.
Model requests never wait for geolocation. When no current timezone is known,
the client's original timezone is kept, without guessing from country or latency.

Relay changes existing timezone fields in the account's request environment
and web-search location, including HTTP and WebSocket requests.
Dates, ordinary text, system timezone, and API-source requests stay unchanged.

### Proxies

In **Connections → Proxies → Import**, paste one address per line. Assign a
proxy in the account settings or use the lock when adding an account.
Use **⋯ → Export** for one proxy, or the toolbar for all or selected proxies.
The `.txt.age` file includes credentials, not assignments. Choose **Import
from .txt.age**, enter its password and select the file. Plain `.txt` and
clipboard exports are not encrypted.

**Test proxy** shows country/city and HTTPS-check time.
Hover over the location for exit IP, timezone, and the saved check date.
Model access is checked separately; a configured proxy is required and a proxy
failure never falls back to direct.

The bottom strip keeps three actions: connectivity, **Test speed**, and accounts.
Select **Test speed → Start test** for a Cloudflare download capped at 25, 100
or 250 MB including 2 s of warm-up. Tests run in order and can be cancelled.
**History** and comparison reuse saved results. Select the location for **Network & IP**.
Under **Reputation**, confirm a source. Relay checks the Spamhaus list locally
or sends the IP with your key to the selected service (AbuseIPDB or CrowdSec).
Relay does not save the key.
Set an optional name through the card's **Rename proxy** menu; the address and
assignments stay unchanged.

Exit country is automatic; city/timezone use an optional online lookup.
A failed city lookup keeps the country.
IPv4/IPv6 conflicts hide region/timezone; hover for IPs. One available IP family is sufficient.

New, unlocated, and legacy proxies are checked once automatically; use
**Test proxy** to refresh. The detected timezone applies without restarting.

Each card shows account and API-source assignments. Deleting an account proxy
asks for confirmation and returns those accounts to the common proxy, or to a
direct connection when no common proxy is set and direct access is permitted.
First replace an API-source proxy in the source settings. For a common proxy,
use **Clear common proxy** on this tab and confirm before deleting its entry.
This removes the common setting, not entries in proxy storage or explicit
account assignments. Subsequent inherited requests use direct access only
when pool policy permits it; otherwise they remain unavailable.

### API sources

1. Open **Connections → Sources → Add source**.
2. Select the service or **Custom API**, and enter a name, address, and provider
   key. **Get API key** opens the selected service's console.
3. Save the source and check the discovered models. If the catalog did not
   load, check the address, key, and error on the card.
4. Add the source to **Pool** or select **Launch** at the bottom of the card for a direct connection.

Choose **… → Edit** on the card. In **Generation**, leave a group on **Automatic**
or select its upstream protocol. New models in that group inherit the choice.

**General → Check connection** tests HTTP and, for Responses sources, WebSocket
using the saved address, key and proxy, without generation. A throttled HTTP
check skips WebSocket.

Direct ChatGPT launch requires a Responses endpoint. If direct launch is
unavailable because of the API format, add the source to the pool and connect
the application through it, provided the pool supports the required conversion.

**Moonshot / Kimi API** and **Kimi Code** are different connections. Choose
the preset for your key and console region. Check Kimi Code quota and MiniMax
balance/M Plan quota in the provider's console. Other supported services are
listed in the add-source dialog.

### Automations

In **Connections → Automations → Add automation**, choose the action, pool
accounts and a model if needed. Enable the rule. Automations use your
subscription allowance and run only while Relay is running.

- **Start a countdown.** Relay sends a short request when the primary quota
  recovers. If the model becomes unavailable, edit the rule to choose
  another. Relay won't substitute one.
- **Weekly reset.** By default, resets are a reserve for a week with 0%
  remaining. Relay uses ordinary quota on other compatible accounts first
  and waits if their availability is unknown. A reset or subscription
  nearing expiry can release the reserve. An imminent natural reset takes
  priority.
- **Reset at a threshold.** Under **Reset timing → At a quota threshold**,
  enter the remaining weekly percentage. Zero or blank means exhausted only.
  A full week never triggers a reset, even at 100%. A confirmed threshold
  reset won't repeat before the original weekly reset date.

Both reset modes need fresh weekly data and the next reset date. A five-hour
or model limit alone never spends a reset credit. Relay verifies recovery
before another automatic reset. You can still reset manually.

For SIWC, a linked Excel or Codex sign-in checks quota and performs the reset
even when it isn't in the pool. Hover or focus the time in **Last event**
to see the result.

### Saved account recovery

Saved personal-server settings now open **Computer**. Server credentials and
inactive local recovery records are preserved. Stop the old server's use of an
account before choosing **Recover local account**. Recovery uses the local copy;
the account stays disabled and outside the pool until you explicitly enable it.
**Relay Hosted** connects to a separate installation. To share this computer's
pool, enable **Access → Local API → Port and network → Allow local network access**.

## 3. Pool

### Members and route selection

**Members** contains SIWC connections with plan-use consent, eligible BPS connections, and
API sources added to the pool. In **Connections**, use **Add to pool** on a
saved account or the bulk action; addition is immediate without an account-kind warning.

Select members with the button on each card, or use the checkbox above the cards
to select the entire pool. The same toolbar then offers refresh, enable, disable
and **Remove from pool** for the selection. Removal asks for confirmation and keeps
accounts, API sources and their credentials in **Connections**. After a partial
failure, selection is retained and cards show the persisted state.

### Pool rotation

<!-- relay:topic:pool-rotation -->

Cards run left-to-right, then down: active, ready, waiting, unavailable and disabled.
Request routing depends on model, protocol, load and session ownership.

In **Pool rotation settings → Supply**, choose accounts, APIs or both.
With **Automatic** and **Accounts and APIs**, new independent requests rotate
among eligible accounts and providers for the same model. API charges can apply
even when an account has quota. Choose **Accounts only** to avoid them.
**API after quota** only allows API use
after every matching account has confirmed quota exhaustion. Missing accounts,
busy slots and errors do not activate this backup.

#### Modes

- **Automatic:** distributes new requests by workload and shares. Relay considers
  remaining quota and consumption in the five-hour and weekly windows, resets
  and subscription expiry. A close expiry increases a member's share without
  assigning it every request. Without a fresh reading, an eligible connection
  keeps its base share regardless of sign-in method. Members handling less
  work from existing chats receive more new requests.
  For a new text chat or a switch to a cold connection, Relay skips members
  with 1% quota or less only if a fresh reading shows another eligible
  member has more than 1% left.
  Quota differences move a warm chat only at 10% remaining or less and with
  a replacement at least 10 percentage points ahead. For a linked reading
  the threshold is 2%. A stale or missing estimate cannot move a chat.
  The rule also protects a warm backup while the primary is rate-limited.
  When a recent cache hit covered most of the input, Relay won't move a chat
  just because another connection responded faster. Load, failures and quotas
  still apply. Speed affects selection after 20 successful measurements per
  route and reasoning level within ten minutes. Fresh reset counts add urgency
  only while the matching weekly reset rule is enabled.
- **Expiring first:** new independent requests prefer the eligible subscription
  with the earliest fresh expiry date.
  Existing conversations keep their warm connection and quota safeguards. When
  expiry dates are unavailable, Relay uses normal adaptive selection.
- **Round robin:** independent requests cycle through available members in
  saved order. **Use custom request shares** enables weighted distribution.
- **Primary & reserve:** the first compatible available member handles requests;
  later members are reserves when earlier ones are unavailable or full.
  Reserve API requests may spend their balance.

Drag members or use the arrows to reorder. Shares distribute new requests,
not tokens. All modes skip unavailable or full members.

Set a ceiling under **Concurrent requests** or clear it for **Auto**. Relay adjusts
the number of slots based on load and how the source responds. **RPM** separately
limits sends over the last 60 seconds across the member's models. Clearing it
removes your RPM limit, not provider quotas or cooldowns. The member's name
is followed by active requests, slots and any reason for waiting. Changes save
automatically. Lowering a limit does not interrupt active requests.

If you set a quota reserve, Relay requires a fresh reading for that window.
Within one percentage point of the cap, Relay sends one request at a time and
waits for an updated reading after each send. A single request can use more than
the remaining margin.

Changing modes preserves order, shares and limits. It never interrupts active work,
clears cooldowns or moves an owner-bound continuation to another account.

<!-- relay:topic-end:pool-rotation -->

### Failures and retries

With **Wait for route recovery** enabled, temporary throttling or model-capacity
refusals first wait for the same member, using provider cooldowns and increasing
retry delays. This preference lasts up to 30 seconds within the request's remaining
send and wait limits. After that, normal route and continuation rules apply;
SIWC temporary failures do not authorize switching to another account.

The pool may select another member after a refusal before generation.
A started or uncertain request is not automatically replayed on another account.
Continuing a conversation may also require its original member.
Having several accounts therefore does not guarantee that every interruption
will be invisible to the client. You can cancel a wait in the client.

### Models and member policies

There are two permission levels:

- **Pool member policy** determines which of that member's models can be used.
- **Pool → Model Rules** controls pool-wide availability, order, reasoning,
  speed and context.

A model must be enabled at both levels and available from the provider.
Permission in Relay does not unlock a restricted model or replenish quota.
A model listed by the API may not have a compatible route for ChatGPT.

Models share an order across accounts and APIs: developer, family, class,
newest version first. Drag models or groups; **Reset model order** restores it.
**Fast/Ultrafast** require support in both the model reference and connection;
they do not guarantee response times. BPS uses **Standard**.
For text models, **Short context** uses the published default, or 25% of a known
maximum only if that default is unknown. **Long context** uses the known maximum.
Hover over the token count for the reference maximum. **Custom limit** accepts
1,024–2,000,000 tokens within the hard maximum; saves after a pause or Enter,
while Escape cancels the draft. Other changes save automatically.
The pool and active requests keep running. Hover over the client status icon
or focus it to check for refresh errors or a required restart. OpenCode
may need a new session. Claude Desktop manages its own history without forced trimming.

### Prices and additional settings

For an API source, open **Pool member policy → Pricing**. Choose a tier
(Standard, Flex, Priority or Ultrafast) and input range when several are
available. These controls select the rate to edit, not the request speed
or context limit.

API estimates use the actual tier and input size. Relay checks the provider
price, then the catalog, then the manual fallback. Missing prices show `—`,
not another tier's rate. Cache reads and writes have separate prices.
Account cards combine lifetime usage across linked Codex, Excel and SIWC
connections. Hover over API equivalent for the breakdown. Switching methods
or signing in again preserves their retained usage; pool totals count it once.
Click `—` under **Payback** to set **Purchase cost, USD**. **Weekly remaining** uses shared
workload calibration, not cash; linked routes count once. Hover for details.
Catalog updates revalue recent measurements in the background without consuming
quota. Missing or expired evidence shows `—`.

To stop sending new requests to an account, open **Pool member policy → Settings**.
Turn off **Assign new requests** and select **Save policy**.

## 4. Access

The address and key are at the top. Narrow windows show icons for apps and API actions.

### Local API

1. In **Access**, start the API. Click **API endpoint** and paste it into your client's base URL field.
2. Click **API key**. Paste this Relay key into the client's API key field,
   not the provider key you saved in **Connections**.
3. Choose a supported request format and the exact ID of an enabled model.
4. Send a request and check it in **Usage**.

If the port was in use, free it or save a different port under **Port and network**,
then start the API again. If the API is running but account states did not
sync, select **Restart API**.

The usual base address for an OpenAI-compatible client is:

```text
http://127.0.0.1:14998/v1
```

In **Computer** mode, the pool runs on this device.
Use the displayed address; the port may differ.
`127.0.0.1` is local only. For another computer or phone, open **Port and network**, enable
**Allow local network access** and copy the **Network API address** and
**Network API key**. Start the API separately. Local profiles and keys stay
unchanged, including when rotating the network key. Disabling sharing
closes network access.
Use trusted private IPv4 networks; HTTP is unencrypted. Allow the port
only on private firewall profiles; never forward it to the internet.
Browser-origin requests and account management are blocked.
Do not add `/v1` twice.

**Which key goes where**

| Key | Where to use it |
| --- | --- |
| Provider key | In the API source under **Connections**. |
| Relay request key | In the application you are connecting to the pool. |

Select **Reissue API key** and confirm. The old key stops working and the new key
is copied to the clipboard. Update manually configured clients. Saving a new port
under **Port and network** restarts a running API. Update client addresses.

**Request rules → Wait for route recovery** can hold eligible text requests until a member
becomes available again. The client can cancel the wait.
This does not fix a wrong key, an invalid format, or a response already started.

**New OpenAI models:** use enabled IDs from `/v1/models`, not just names from
public announcements. Some models support Chat Completions for text but require
a Responses upstream for tools. Keep **Request format** on **Automatic**, or select
a compatible Responses route; changing format does not grant model access or
missing capabilities. Check the [model rules](#models-and-member-policies)
and the [application's request format](#applications) if a tool is missing.

SIWC in **Responses** mode omits client output-token caps, which the preview API does not
support. The provider sets the response bound, so answers may exceed the requested
cap and use more quota. Other routes retain their existing limit handling.

**Paths for manual setup**

| Format | Path from the server root |
| --- | --- |
| Model catalog | `/v1/models` |
| Responses | `/v1/responses` |
| Chat Completions | `/v1/chat/completions` |
| Anthropic Messages | `/v1/messages` |
| Gemini | `/v1beta/models/{model}:generateContent` |
| Gemini Interactions | `/v1beta/interactions` |

Streaming Gemini uses `/v1beta/models/{model}:streamGenerateContent?alt=sse`.

For Interactions, use the server root without `/v1`; `stream: true` enables SSE.
Relay converts between Interactions and the other four generation formats.
Native forwarding requires a source configured for Interactions, not just
GenerateContent. `previous_interaction_id` needs the original key, model and
route; `store: false` does not save continuation state. Provider-hosted tools
stay native. Agents, background runs and retrieval are unavailable.

**Anthropic Message Threads (Desktop)**

Use a native Messages route that supports Message Threads. On both turns, send
the following request to your local API with its key:

```http
POST /v1/messages?beta=true
Authorization: Bearer YOUR_LOCAL_KEY
Content-Type: application/json
anthropic-version: 2026-10-21
anthropic-beta: message-threads-2026-08-12
```

Create a thread with the current history. Send `system` and `tools` here if needed.

```json
{
  "model": "YOUR_MODEL_ID",
  "max_tokens": 256,
  "thread": {"type": "create"},
  "messages": [{"role": "user", "content": "Reply with OK."}]
}
```

Continue from the last reply's `id` (in SSE, wait for `message_stop`). Send only the new messages;
omit `system` and `tools`. Keep the same key and fixed fields, including `model`,
the `anthropic-beta` set, and top-level `cache_control`.

```json
{
  "model": "YOUR_MODEL_ID",
  "max_tokens": 256,
  "thread": {"type": "continue", "previous_message_id": "PREVIOUS_MESSAGE_ID"},
  "messages": [{"role": "user", "content": "What did you just say?"}]
}
```

Relay keeps the route binding in memory for up to five minutes. On
`404 thread_not_found`, create a new thread with the full client-side history,
without old `cache_control` breakpoints in messages. Smaller requests do not
guarantee cache hits or lower charges.

### Applications

Choose an application under **Pool → Connect**. If the local API is stopped,
Relay starts it with the current access settings only after you select the app
and accept any required confirmation. Applications open automatically
unless you turn off **Settings → Application → Launch applications after connecting**.
Select a client in **Access**. If there are more than three applications,
select **All** to search or pin up to three shortcuts.

**Request format** sets the format Relay uses to send requests to the model provider.
Each application has its own setting.
**Automatic** keeps native-first routing. A manual choice uses only compatible
pool routes; unavailable formats are not offered, and requests do not silently
fall back to another format. Use the model's native protocol when the client
supports it. Conversion can resend history and see fewer provider cache hits.
Rotation still distributes work among eligible members.
Saving does not restart the client. Retained continuations keep their route;
new requests without retained ownership use the new setting. If prompted,
reconnect the application to the pool to replace its old shared connection.
Direct provider connections, image generation, and HTTP/WebSocket are separate.

Select the filename beside the client name. Choose its **Application path**
with the folder button or enter an absolute path, then **Save**. Use the desktop
`.app` on macOS or `.exe` on Windows; shortcuts, CLI commands, arguments and
configuration folders are invalid. Clear and save to restore automatic discovery.
Saving only stores the local path; it neither connects nor launches the client.

Launch priority: saved path → `OPENCODE_BIN` / `CLAUDE_DESKTOP_BIN` → discovery.
Fix or clear an invalid override; Relay never silently substitutes an installation.
OpenCode/Claude require a running desktop process. A timeout preserves settings;
check the installation and retry.

**Application proxy.** In **Access**, select an app, then **Connection
→ Application proxy**. Choose the common proxy or a saved HTTP(S) proxy.
This does not change pool or account routes. Quit the app completely, use
**Overview → Launch application** and leave Relay open. If you open a connected
app from its usual icon, Relay offers to reopen it. It may connect directly first.

ChatGPT, Codex and Skydive share this proxy setting. Before testing, a green chain
means the app opened an HTTPS tunnel. Some components can ignore proxy settings. The built-in proxy
allows only app services and sign-in hosts, so child tools may lose access to
other sites. To turn it off, choose **Default** and restart the app.

Click the chain to test without signing in. The left link shows HTTPS, the right
shows WebSocket. Hover for details. WebSocket may require sign-in.
VPN detection is an estimate based on the network interface.

### ChatGPT

In **Access → ChatGPT**, choose **Current Codex account**, a saved account, or
**Without account** (Relay API key). Select **Connect** to restart the app.
This sets the Codex sign-in, including for voice and dictation. Model requests
still use the pool. For a partial import,
Relay checks for a matching Codex sign-in, then tries to refresh the selected
account if needed. If details are still missing, sign in again in **Connections**.

Set model order and context in [Pool → Model Rules](#models-and-member-policies).
Relay prefers names from the account catalog. Codex may shorten them. If the
list hasn't changed after saving, reopen the client. No pool restart is needed.

Choose **Ultra** for delegating to subagents or **Persistent** for long tasks
in Codex, not in Model Rules. Relay checks each mode separately in the account
catalog for the selected model. If the account provides no effort list, Relay
can use the installed Codex catalog for Ultra. Both modes require streaming,
tools and permission to use Max in the pool. Max alone enables neither mode.

Automatic compaction uses about 90% of the selected window, subject to known
input/output limits; there is no separate compaction switch.

For **SIWC**, Relay compacts through a text summary on the same connection,
without calling tools. Relay restores its checkpoint as a summary on the
next turn.

Continue writing normally in the same Codex chat. Where the model has only
SIWC routes, Relay skips an incompatible encrypted checkpoint from earlier
compaction. The Codex transcript is unchanged. The model receives the available
history and instructions, but not what was stored only in that checkpoint.

Enable **Background tasks** for activity summaries and task titles.
**Memory extraction** reads previous chats (`memories.extract_model`);
**Memory summaries** consolidates them (`memories.consolidation_model`).
Each stage has its own permission and pool model; **Application default** clears
the override. Connect ChatGPT to the pool first, and restart it after changing
a model. The main chat model stays unchanged.

Both memory stages default to allowed, independently of summaries/titles.
Their switches affect only new requests explicitly marked by the client;
blocked work appears in Usage as a local restriction. They preserve saved
memory, reads, in-flight work and chat compaction; enabling memory in Codex
remains separate. A selected model still needs sufficient context and capabilities.

**WebSocket** controls ChatGPT → Relay; BPS and converted routes still
use HTTP upstream. Changes ask to restart ChatGPT. Request details show
**Client transport**.

### Claude Desktop

In **Computer** mode, select **Pool → Connect → Claude Desktop**.
Relay validates the connection, closes Desktop, and writes its own profile while
keeping other profiles. It launches Desktop again only when automatic launch is
enabled. For explicit launch, use **Overview → Launch application → Claude Desktop**.
Managed device inference policy can override the local profile.

On Windows, Relay can save a proxy without credentials directly in a supported
Claude Desktop profile. In that case, just restart Claude. Select **Default**
before switching to the common proxy or a proxy requiring a password.

The list preserves pool names/order, with one entry per enabled Messages-routable
model and at most 200 models. Excess models are rejected before changing profiles.
Claude-compatible IDs route to the real model. Desktop's effort menu is capped
at the highest allowed level, but it may still show unsupported intermediate
choices: the current profile cannot supply an exact sparse list. For a model
with Low/High/Max, choose one of those levels. Relay rejects Medium and XHigh.
Disabled thinking stays disabled.

After updating Relay, reconnect Claude Desktop and start a new chat. Relay
enables on-demand MCP schemas. For native Messages, the provider must also
support tool discovery.

Caching/prices follow the actual provider. Required features that cannot be
converted return an error. `Claude-3p/configLibrary` is the profile directory,
not an executable path. Do not share its Relay profile: it contains a pool key.

Use [Recovery](#6-recovery) to return to the saved profile. Automatic rollback
keeps a newer selection. Background refresh skips externally edited profiles;
reconnecting preserves unrelated preferences. If the recovery record is lost,
reconnecting cannot identify the previous profile.

### OpenCode

Use OpenCode 2.x. Choose **Pool → Connect → OpenCode** for the pool, or
**Launch** at the bottom of an API source card to use it directly. If you already connected
OpenCode with an older Relay build, reconnect once. Relay replaces its own
entries and keeps your other providers. Manage the saved config in
[Recovery](#6-recovery).

In **Access → OpenCode → Transport**, choose how OpenCode connects to the local
API. **Automatic** uses WebSocket when every model in the Responses group supports
native Responses. **WebSocket** also covers Responses routes that require conversion.
If the connection cannot open, OpenCode falls back to HTTP. Other formats always
use HTTP. Choose **HTTP** to use it for Responses too. If the change does not take
effect, start a new OpenCode session.

### Model verification

Relay automatically rejects ChatGPT account responses reporting another model
or an internal downgrade ID such as `degrade2`. Dated versions of the same
model are accepted.

## 5. Usage

Find the row for your request by time and model. Open its details to check
which member handled it, how long it took and what the provider reported.
If a row is missing, clear filters and check that the client uses the pool.

Filter by period, request type, status, model or pool member. **More filters**
adds protocol, transport, error category and request ID. **24 hours** is a
rolling period. Pages hold up to 50 records; **⋯ → Export** saves diagnostics
for all matching requests across pages in one JSON file.

Details show the outcome, timing, cost and tokens. **Input from cache** is the
share of input tokens the provider reported as cached for that send. No valid
pair of counts means no percentage. The table lists each token category
and its API-price equivalent. **Technical details** includes the protocol,
connection choice, model differences and copyable IDs. If the provider reports
cache storage, its default and the writes for each duration appear there separately.
`≈` marks an API-price estimate; `—` marks missing data, distinct from zero.

The list includes retries and tool lookups; **Client requests** counts each final
outcome once. Timings start with the client request. Cache tokens are included in
input, reasoning in output. Logs exclude request/response text and secrets.

Cache reads and writes are different; paid writes can cost more than ordinary
input. Compare total cost, not only hit rate. HTTP versus WebSocket alone does
not determine cache reuse. Keep earlier instructions, tools and history unchanged
and append new turns; transport-specific route requirements still apply.

**Technical details → Save diagnostics** exports redacted JSON locally, including recorded routing,
context comparisons and transport timings. TTFT comparisons use recorded
single-send requests on the same route, grouped by effective reasoning. They show
sample counts, median, p95 when sufficient, input/cache sizes and missing data.

### Response timeouts

`http_headers_timeout` (504, Relay) can occur after work has started.
Relay won't retry or disable the account. Check the result before retrying.

- `ZENITH_RELAY_HTTP_HEADERS_TIMEOUT_SECONDS` sets a total of 1–1800 seconds
  for native HTTP connection, upload and waiting for headers across attempts,
  including provider queueing. Unset, zero or invalid means no limit.
  Response bodies, BPS and native WebSockets are excluded.
- `ZENITH_RELAY_IMAGE_HEADERS_TIMEOUT_SECONDS` (1–1800) can only extend
  an enabled limit for image generation, edits and Responses requests
  that allow the native image tool.

### Image requests

Use an image-capable API source or select **Add to pool for images** on the
Codex account card. You can also select the account in **Pool → Members → Add**.
Sign-in alone does not add it. Relay must run, not the Codex application.
Codex text access has a [separate setting](#text-models-through-codex-sign-in).

Use `/v1/images/generations` or `/v1/images/edits`, the local API key and an
image model from `/v1/models`. Native ChatGPT/Codex uses no extra text-model
call; Excel/BPS and subscription-sharing connections are unsupported. The
provider determines access and limits. Relay hides image models for known Free
Codex plans, not for unknown plans. If no other models are available, the
connection can't be added to the pool; existing members can still be removed.
The provider restriction appears in the API response, not on the card.

A full main Codex quota does not prove unlimited images. Image-only connections
show no weekly remaining-value forecast from other accounts' text usage. Actual
image usage, API-equivalent cost and payback remain visible; enabling Codex text
access restores a text forecast, not an image allowance.

Edits accept JSON image URLs/data URLs or multipart files and masks. Desktop
limits the entire image generation or edit request to 128 MiB, not each file.
`stream: true` returns partial/completed base64 images; nonstreaming
`response_format: "url"` returns inline data URLs. Relay does not host/save files.
Details show completed images and reported text/image input tokens, already in
totals. Missing usage/prices stay unknown; subscription credit charges are not
available. Interruptions retain observed usage without automatic regeneration.

## 6. Recovery

In **Computer** mode, this page restores the saved client connection.
A snapshot does not recover quota, deleted Relay accounts or deleted conversations.

1. Open the client's tab. Before making changes, enter a **Snapshot name**
   and select **Create snapshot**. If a single-use snapshot already exists,
   the tab shows it instead of the form.
2. Check the date and connection, select **Restore** and confirm. This replaces
   the current connection even if another app changed it.

**ChatGPT** snapshots are reusable until you delete them. They restore the saved
sign-in or signed-out state, active route and Relay binding. Automatic rollback
instead keeps a newer sign-in. Chats, MCP and reasoning preferences stay intact.
Relay restores the saved model selection when the route changes or the config
is missing. Inactive profiles retain their overrides but may share defaults.
If protected storage is unavailable, restore access first. If the connection
changes during capture, finish editing and create the snapshot again.

**OpenCode** restores the selected provider, its saved configuration and model,
even after changes outside Relay. If no model was selected, the default applies
again. Other providers and preferences stay current. Relay recreates a missing
config from the snapshot and leaves OpenCode's separate login store alone.

**Claude Desktop** saves the profile selection, not the profile contents or
sign-in. Relay restores that selection even if another app changed it. Relay
closes Desktop if needed without relaunching it. If you deleted the saved
profile, restore it in Claude Desktop first.

OpenCode and Claude Desktop each keep one snapshot, removed on successful
restore. On conflict, finish editing and retry. Recovery works with the local API stopped.

## 7. Settings

Choose a theme and language in **Appearance**. **System default** follows the
system language at startup. Check the version in **Application**.
Theme, language and mode save immediately. Use **Save**
where shown, for example after changing the API port.

In **Computer** mode, Relay switches ChatGPT profiles without asking by default.
To confirm each switch, turn off **Application → Switch ChatGPT profiles without confirmation**.
Relay creates a protected backup before switching either way.

**Launch applications after connecting** defaults to on. Turn it off to configure
clients without opening them. The choice saves immediately, survives restarts
and preserves a previously disabled value. Explicit launch actions still work.

On Windows, turn on **Application → Start Zenith Relay with applications**
and select Codex, Claude Desktop or OpenCode. At sign-in and after you quit
Relay, a background helper waits for a selected desktop client to start.
Relay opens in the system tray and starts the local API only if it was enabled.
If the first request arrives before the API is ready, retry it. Turn the setting
off or clear the last checkbox to remove the helper from Windows startup.

**Overview → Launch application** preserves the connection, profile, keys,
catalog and running client—even with the API stopped, an empty pool or external
profile changes. Use **Pool → Connect** to attach Relay. Manual ChatGPT context
settings survive catalog updates, reconnection and recovery.

**Updates.** Select **Check** beside the version or **Update available**.
Read the changes and select **Update**.
Checking a version does not install an update.
The Windows portable folder must be writable.

**Relay folders.** In **Settings**, open the data or logs folder or copy its
path. Expand **Other Relay folders** for preferences, the database, backups,
cache and temporary files. Windows and Linux also show WebView profiles;
macOS manages them itself.

**Diagnostics.** Errors and crashes are always recorded. In **Computer** mode,
enable **Pool data → Debug mode** for detailed operation logs and shortcuts
to individual log folders under **Diagnostics**.

**Reset local pool data** clears accounts (including Trash), sources, pool
keys, automations, pool settings and usage. It first undoes managed Claude
Desktop and ChatGPT connections. A failure there stops deletion, but a later
cleanup error can occur after records are gone. Use [Recovery](#6-recovery)
**before resetting** if you need the saved connection: reset discards the
Claude Desktop snapshot and does not restore OpenCode.

### Text models through Codex sign-in

In **Computer** mode, go to **Settings → Application → Text models through Codex sign-in**.
Read the warning and wait 10 seconds to confirm. Canceling leaves settings intact; reopening
restarts the countdown. This applies to current and future Codex members added
manually. Turn it off immediately without removing accounts or image access.
Model verification stays enabled.

This experimental route is not official OpenAI API access. Errors, restrictions,
and lower availability or quality are possible. The requested model name does
not confirm which model served the request.

## 8. Errors

### Check these first

| What happens | What to do |
| --- | --- |
| A saved account is missing from the member picker | Select the active sign-in on its card. Accounts already in the pool or awaiting recovery aren't listed. SIWC requires permission to use your plan. |
| I can't add a Codex account | Check [image availability](#image-requests). Codex defaults to images only. [Text access](#text-models-through-codex-sign-in) is a separate experimental option. |
| The local API failed to start while connecting | If the address is unavailable, check **Access → Port and network**. Select **Retry** to continue connecting. |
| The API is running but has no models | Check members, provider access, and model permissions both in the member policy and in **Model Rules**. Starting the API does not add models. |
| The client cannot connect | Check the address, port, and Relay request key. `127.0.0.1` only works on the same computer. |
| A request is missing from **Usage** | Clear filters and check the mode. Direct account or source launch bypasses the pool. |
| Every member is waiting for quota | Wait for the provider's reset or add another available connection. **Refresh** only rereads quota. |
| A context change had no effect | Close and relaunch ChatGPT. Check that you are using a connection managed by Relay. |

If this did not help, search for the code or message in the reference below.

<!-- relay:error-reference -->

Open the affected card's error or the request in **Usage**. Read **Error origin**,
Relay category, provider code, and HTTP status together. For example,
`invalid_api_key` can refer to the pool key or an external provider key.
Fix the connection named in the details.

If a provider request ID is shown, copy it when contacting that provider.
It identifies the provider's request separately from Relay's local request ID.
Relay also includes a supported provider ID in the error message returned to
the client, so it remains visible in clients that display only the message.

This reference covers Relay codes and recognized failure cases. External
providers may return other messages; their redacted details remain available.
`exceeded retry limit` means the client exhausted retries: the last error,
such as 429, explains why. More retries do not replenish quota.

### Routes, pool and access

| Code or message | Cause | Action |
| --- | --- | --- |
| `admission_queue_full` | Relay reached the waiting-request count or retained-memory limit for the pool or request key. No new provider request was sent. | Reduce concurrent waiting requests or their input size, let queued requests finish, then retry. |
| `admission_wait_expired` | The logical request exhausted its total admission wait or retry deadline. | Retry as a new request after capacity recovers; review concurrency limits or the explicit wait-until-available setting. |
| `no_eligible_source` · 503 · "no eligible source is available for this model" | No member currently qualifies for this model and format. | In **Pool**, check membership, pool and member model rules, sign-in, quota, pauses, and draining. Wait for busy members or add a compatible reserve. Test a new independent request and inspect its route in **Usage**. Removing unhealthy accounts is unnecessary for rotation. |
| `exceeded retry limit`, `unexpected status` | The client reports a failed request or exhausted retries. | Check the last HTTP status and code in **Usage**. For 429, distinguish quota exhaustion from request frequency; for 503, inspect available routes. Resolve that cause before retrying. |
| `all_sources_cooling_down`, `all_candidates_cooling_down` · 429 | Eligible routes are paused after rate limits. | Wait for `Retry-After` or the next attempt time. Reduce concurrent requests. A reserve must support the same model and format. |
| `all_sources_temporarily_unavailable` · 503 | Eligible members are temporarily unavailable after failures. | Inspect each member's last error and wait for recovery. Fix network failures; follow the quota instructions for exhaustion. |
| `model_not_found` · 404 | The model is absent from the pool's available catalog. | Refresh models in **Connections**, check the exact ID and both sets of **Pool** model permissions, and confirm client format compatibility. |
| `route_not_found` · 404 | The requested API path does not exist. | Check the Relay API address and use an endpoint supported by the connected client. |
| `method_not_allowed` · 405 | The endpoint does not accept this HTTP method. | Use the method required by that endpoint; for example, generation uses POST. |
| `invalid_api_key` · 401 from Relay | The client uses an invalid or old pool key. | Copy the address and key from **Access**, or reconnect the application. Rotating the key invalidates its predecessor. |
| `client_api_not_allowed` · 403 | The client key does not permit this API format. | Connect through the intended client profile and use an allowed endpoint with the Relay request key. |
| `invalid_host` · 400 | The local API received an unsuitable Host. | Use the address shown in **Access** without a proxy rewriting Host. For another device, enable **Allow local network access** and use the displayed LAN address. |
| `gateway_stopped`, `gateway_unavailable`, `runtime_unavailable` | The API is stopped, unreachable, or not ready. | Start the local API and check the address/port. Choose a free port if occupied, then reconnect the client. For LAN access, check the private network and firewall. |
| `codex_background_blocked_activity_summary`, `codex_background_blocked_task_title` | A ChatGPT background request was disabled. | Enable **Access → ChatGPT → Background tasks** for summaries and titles. |
| `codex_background_blocked_memory_extraction`, `codex_background_blocked_memory_consolidation` | Relay disabled this memory stage (403). | Enable **Memory extraction** or **Memory summaries** under **Access → ChatGPT**. No provider call or empty success is generated. |

### Quota, rate limits and provider permissions

| Code or message | Cause | Action |
| --- | --- | --- |
| `upstream_billing_error`, `billing_error` · 402 | The provider reported a billing issue. | Check the request status and source billing settings before resending. |
| `upstream_insufficient_balance`, `insufficient_balance` · 402 | The source has insufficient funds. | Check its balance or use another eligible source. The request does not wait for a top-up. |
| `upstream_quota_exhausted`, `insufficient_quota`, `quota_exhausted` · 429 | The quota is exhausted. | Check the plan and quota reset time. |
| `upstream_key_spend_limit`, `api_key_spend_limit_exceeded` · 429 | The source API key reached its spending limit. | Check the key budget with the provider. |
| `upstream_project_spend_limit`, `project_spend_limit_exceeded` · 429 | The project reached its spending limit. | Check the project budget. |
| `upstream_organization_spend_limit`, `organization_spend_limit_exceeded`, `upstream_organization_usage_limit`, `organization_usage_limit_exceeded` · 429 | The organization reached a spending or usage limit. | Check its budget and plan. |
| `upstream_enforced_spend_limit`, `enforced_spend_limit_reached` · 429 | The monthly spending limit was reached. | Check the usage tier or wait for reset. |
| `upstream_contract_spend_limit`, `contract_spend_limit_reached` · 429 | The contract spending limit was reached. | Check the contract budget. |
| `upstream_daily_quota`, `daily_quota_exceeded` · 429 | The daily quota is exhausted. | Wait for the daily reset. |
| `upstream_provider_quota`, `quota_exceeded` · 429 | A provider quota was reached. | Check its reset time with the provider. |
| `upstream_rate_limited`, `rate_limit_exceeded` · 429 | A request or token limit was reached. | Respect `Retry-After`. On a 429, `Request too large` alone does not mean the context is full. |
| `upstream_turn_rate_limited`, `turn_rate_limit_exceeded` · 429 | The current conversation turn reached a rate limit. | Wait for the stated delay before continuing. This error alone does not require another login or account; Relay does not rotate the pool or pause the whole account. |
| `upstream_session_budget_exceeded`, `budget_reached` · 400 | The provider reports that this session's budget is reached. | Start a new session or adjust its budget. Relay ends the request without retrying, rotating or pausing the account. |
| `upstream_usage_not_included`, `usage_not_included` · 403 | The plan does not include this capability. | Choose an entitled model or connection. A normal quota reset does not grant a new capability. |
| `upstream_siwc_not_eligible`, `subscription_sharing_user_not_eligible` · 403 | SIWC is unavailable for this user, workspace or policy. | Check SIWC eligibility and plan-use permission. Relay does not rotate accounts for this refusal. |
| `upstream_unauthorized` · `invalid_api_key` from a provider | The provider rejected authentication. | Update an external API key in **Connections**, then refresh models. BPS with a saved refresh token renews access before the next request; the failed generation is not repeated automatically. Follow the account's recovery hint and sign in again when refresh is no longer possible. Changing the pool key does not fix provider authorization. |
| `upstream_account_disabled`, `account_deactivated` · 403 | An account, workspace, or project is disabled. | Check its provider dashboard and restore access through that provider. Use another permitted member while it is unavailable. |
| `upstream_account_verification_required`, `account_verification_required` | The provider requires account verification. | Complete it on the provider website, then refresh sign-in and account data. See [BPS sign-in requirements](#account-sign-in). |
| `upstream_forbidden`, `permission_denied` · 403 | The account or key lacks permission for this operation. | Check project, key, and model permissions with the provider. You may be able to list a model without having permission to send it requests. |
| `upstream_invalid_workspace`, `invalid_workspace_selected` · 403 | The selected upstream workspace is invalid. | Select a valid workspace or sign in again. Relay ends this request without rotating accounts or applying a cooldown. |
| `upstream_access_program_invalid`, `invalid_access_program`, `unsupported_access_program` · 400 | The selected access program cannot be used with this model. | Choose a supported model/program combination. Relay does not downgrade the requested mode or rotate accounts. |
| `upstream_access_program_not_enabled`, `access_program_not_enabled` · 403 | The selected access program is not enabled. | Check program availability for the selected account and model. This request refusal does not invalidate the account or apply a cooldown. |
| `upstream_region_unsupported`, `unsupported_country_region_territory` | The provider does not serve the connection's region. | Check the provider's supported regions and permitted network configuration. Use a connection available in your region. |
| `upstream_edge_challenge`, `edge_security_challenge` | Edge security, including Cloudflare 1010, blocked API access. | Check the API address, proxy and provider access. Signing in again does not resolve this block. |
| `upstream_model_not_found` · provider `model_not_found` | This provider does not expose the requested model ID. | Refresh this source's models and verify key access. Remove an obsolete permission or select an actual available ID. |
| `upstream_protocol_unavailable` | No compatible route uses this application's selected upstream protocol. | Select the application in **Access** and choose Automatic or enable a compatible route. Relay does not silently change the selected format. |
| `upstream_route_degraded`, `route_degraded` | The ChatGPT response reports a different model or an internal downgrade id such as `degrade2`. | Relay rejects it in JSON, SSE (including response.created) and WebSocket. A pre-generation refusal can rotate; generated or delivered output is never replayed. Dated snapshots of the same model are allowed. The account pauses briefly. This checks reported identity, not quality. |
| `upstream_model_unavailable`, `model_not_available` · 403/503 | The model is temporarily unavailable, including Basis Points `Model access has changed`. | The route pauses this model on the member. BPS `basispoints_model_access_changed` and `model_not_allowed` pause its canonical model and aliases for 30 minutes. The failed request ends without another account or a transport change. This is not exhausted quota. |
| `upstream_model_unsupported`, `model_not_supported` | The selected provider path does not support this model. | Refresh the source catalog and verify the model ID, API address, key permissions, and provider support. Relay will use another compatible member when one is available. |
| `upstream_model_capacity`, `model_at_capacity` | The model is temporarily overloaded. | Wait or use another compatible source. Signing in again does not increase provider capacity. |

### Requests, history and tools

| Code or message | Cause | Action |
| --- | --- | --- |
| `invalid_request`, `upstream_invalid_request` · 400 / 422 | The body or a request parameter is invalid. | Fix the field named in the redacted message. Requests need a JSON object, nonempty model, and valid `stream`; path/body models must agree. Compact responses do not support streaming. |
| `invalid_stream_id` · 400 | A Responses WebSocket `stream_id` is invalid. | Use 1–256 ASCII letters, digits, `_`, `-` or `.`; omit the field for the default stream. |
| `upstream_context_too_large`, `context_too_large`, `context_length_exceeded` | History exceeds the model context. | Shorten history/attachments, summarize, start a new conversation, or choose a model with a larger context. |
| `request_too_large`, `upstream_payload_too_large` · 413 | The request exceeds a Relay or provider limit. | Shorten history or remove attachments. Desktop accepts up to 128 MiB of HTTP JSON; the provider may accept less. |
| `request_encoding_unsupported` · 415 | Unsupported or stacked request compression. | Use an uncompressed JSON body or a single `gzip` / `zstd` encoding. |
| `request_encoding_invalid` · 400 | Compressed input is corrupt, incomplete or needs a zstd window above 64 MiB. | Update the client or send plain JSON. Desktop limits both compressed and expanded HTTP JSON to 128 MiB each. |
| `compaction_response_invalid` · 502 | Context compaction returned no valid encrypted result. | Keep the history. Check the connection and usage before retrying. Relay does not repeat the generation automatically. |
| `upstream_instructions_required`, `missing_required_parameter` | A required field, including instructions, is absent. | Supply the field named by the provider or update the client generating it. Retrying the same body does not fix it. |
| `upstream_unsupported_request`, `unsupported_request` | A parameter or capability is unsupported. | Disable the named parameter, tool, or mode and use a compatible format. |
| `upstream_content_policy`, `content_policy_violation` | Provider policy rejected the request, including `This request was blocked by our usage policy`. | A real HTTP 403 stays 403, even if a host labels it insufficient_quota. Relay does not zero quota, pause the account or rotate members for this refusal. Check the provider's rules and route access; headers do not establish permission. |
| `response_continuation_unavailable`, `response_affinity_miss` | The response owner is unavailable or the required continuation context is missing/changed. | Restore the original account/API or resend complete replayable history. Gemini continuation tokens require the same local key, model and original contents; they cannot move to another owner. Start a new conversation if state is lost. A rotation mode change cannot restore context. |
| `upstream_previous_response_not_found`, `previous_response_not_found` | The provider no longer knows the previous response. | Resend full history without the stale response reference, or start a new conversation. Do not transfer just a response ID to another API. |
| `thread_not_found`, `thread_unsupported_request` | The Messages thread is unavailable or unsupported. | Start a new conversation with the full history and omit `thread`. |
| `thread_already_continued`, `thread_continue_in_flight` | A continuation already exists or is in progress. | Wait for the reply and use the latest message ID. |
| `thread_fingerprint_mismatch` | Conversation settings changed. | Restore the original settings, including `cache_control`. |
| `upstream_tool_call_mismatch`, `tool_call_not_found` | A tool result has no matching call, or a call has no result. | Relay retries once when the complete pair proves a missing or confused call identifier. It never removes results or guesses between parallel calls. If the error remains, update the client and resend the complete call/result pair, or start a new conversation if the missing history cannot be recovered. |
| `upstream_encrypted_content_invalid`, `invalid_encrypted_content` | The account rejected encrypted reasoning or compaction context. | For reasoning alone, Relay can remove the rejected ciphertext and its bound ID, retain visible summaries, and retry once before output. An encrypted compaction checkpoint blocks this repair: Relay keeps the complete history and returns the error. Return to the connection that created the item or start a new task with ordinary history. Do not manually edit encrypted blocks. |
| `tool_use_not_supported`, `chat_feature_not_supported` | This route cannot represent the requested tool or feature. | Function tools and their results are supported on compatible Chat Completions routes. Check the model's format capabilities; choose a matching native route or remove the specifically unsupported option. |
| `upstream_conflict`, `conflict` · 409 | State changed or another operation is in progress. | Check the earlier operation's status. For a continuation conflict, restore the conversation history. |
| `upstream_candidate_rejected`, `source_rejected` | A route rejected the request without a more specific category. | Read the provider code/message and check model, permissions, and format. A new independent request can use a compatible reserve. |

### Adapters and images

| Code or message | Cause | Action |
| --- | --- | --- |
| `adapter_binding_unsupported`, `source_protocol_invalid`, `source_pool_protocol_unsupported` | Relay could not build a compatible automatic route for the requested protocol and model. | Refresh the source catalog and verify its API address and model ID. Use another member when the provider does not expose a compatible native path or translatable format. |
| `adapter_invalid_request` | The adapter cannot translate the request. | Remove the field named in the message or choose a native-format source. |
| `adapter_parameter_unsupported` | A meaningful request parameter has no lossless mapping on the selected route. | Check `error.param` and use a compatible native route. For `text.format` in command approval, a BPS-only pool cannot provide native strict JSON: add an allowed compatible route, not an approval bypass. Encrypted history also requires its native route; do not delete it. |
| `adapter_compaction_unsupported` | The route cannot perform the requested compaction or use an encrypted checkpoint. | Return to the original provider and account to keep the compacted context. |
| `adapter_continuation_missing`, `adapter_continuation_mismatch` | Adapter continuation state is lost or belongs to another binding. | Restore the former source/adapter. Transfer complete history or start a new conversation when it is unavailable. |
| `adapter_tool_unsupported`, `adapter_reasoning_unsupported` | The adapter cannot represent the tool or reasoning mode. | Choose a supported capability or native format. Allowing a mode in model rules does not add upstream support. |
| `adapter_metadata_conflict` | Source and reference reasoning levels conflict. | Refresh both catalogs or use a compatible route. Relay never disables reasoning or lowers effort to bypass this conflict. |
| `token_count_unsupported` | No native API count endpoint. | Use a Messages/Gemini API source, not account transports or cross-protocol estimates. |
| `token_count_response_invalid` | Missing/invalid count or oversized response. | Check the provider endpoint. Failure never becomes zero or an estimate. |
| `adapter_upstream_response_invalid`, `adapter_upstream_stream_invalid` | The provider response does not match a supported conversion. | Update Relay and check the source's API address and format. If reproducible, use a source with a native format and report the code and request ID. |
| `invalid_image_model`, `image_generation_not_enabled` | The image model or capability is unavailable. | Check the image model, member inventory, and pool permissions. A normal text model is unsuitable for image endpoints. |
| `image_generation_user_error` | The provider rejected image parameters. | Correct the prompt, size, format, or named parameter. Image edits require at least one nonempty input image. |
| `image_output_missing` | The request ended without the expected image. | Inspect **Usage**, verify provider support, and retry once or use another compatible route. |

### Connections, streams and WebSocket

| Code or message | Cause | Action |
| --- | --- | --- |
| `siwc_websocket_required` | Relay couldn't open the required WebSocket to the SIWC provider. | Check that the endpoint and proxy allow WebSockets. Changing the client connection to HTTP does not change this step. |
| `upstream_transport_connect`, `upstream_transport_request`, `upstream_transport` | The provider connection failed or closed before a response arrived. | Open the request's technical details. For a connection failure, check the address, DNS, certificate and proxy. If the request may have been sent, check the outcome before retrying. |
| `upstream_transport_timeout`, `upstream_request_timeout`, `request_timeout`, `upstream_gateway_timeout`, `gateway_timeout` · 408 / 504 | A timeout expired; local WebSocket also waits for initial `response.create`. | The request may have run. Check the result and usage before resending. |
| `relay_outcome_pending` · 503 | Relay could not confirm the result. | Check request status and usage before resending. |
| `relay_upstream_failed` | The service ended the response with an error. | Check partial output and usage before resending. |
| `upstream_transport_body`, `upstream_body`, `upstream_error` | The response did not arrive in full. | Check the network, proxy and any output. Relay does not combine answers from different members. |
| `upstream_server_error`, `internal_server_error` · 500 | Internal service failure. | Check the result and usage before resending. If it persists, give the provider the request ID. |
| `upstream_bad_gateway`, `bad_gateway` · 502 | The gateway received an invalid response. | Check API status and the original result before resending. |
| `upstream_overloaded`, `server_is_overloaded`, `upstream_unavailable`, `service_unavailable` · 503 | The service is overloaded or unavailable. | Check the original result and respect the retry delay. |
| `upstream_not_found`, `not_found` · provider 404 | The API path or resource does not exist. | Verify base URL and path prefix. Restore history instead when the message concerns a previous response. |
| `upstream_status`, `upstream_failure` | No more specific provider classification is available. | Use the actual status and redacted details: 401/403 access, 429 quota/frequency, 5xx service health. An unknown code is not success. |
| `upstream_stream`, `stream_error`, `upstream_terminal` | The provider reported an error or the stream ended before completion. | Check the provider code or WebSocket details. `close_restart` signals a restart, not a timeout. Initial HTTP 200 does not prove success. Check what already ran before retrying. |
| `http_headers_timeout` · 504 | The optional Relay native HTTP deadline expired before response headers; upstream execution may have started. | Check the client outcome before manually resending. Increase or unset `ZENITH_RELAY_HTTP_HEADERS_TIMEOUT_SECONDS` for slow sources. No automatic replay or account penalty occurs. |
| `http_send_start_timeout` · 504 | HTTP/3 startup exceeded 10 seconds, not a generation timeout. | Check connectivity and the client outcome before resending. Later requests temporarily use TCP; no automatic replay or account penalty. To disable HTTP/3, restart with `ZENITH_RELAY_HTTP3=0`. |
| `stream_invalid` | Invalid stream event. | Share the request ID and the `relay_stream_parser` entry from the diagnostic export. |
| `stream_incomplete`, `upstream_websocket_closed`, `upstream_websocket` | The connection ended before completion. | Check network and proxy timeouts. Check the result and usage before resending. |
| `stream_first_output_timeout`, `stream_idle_timeout`, `websocket_idle_timeout`, `stream_semantic_timeout` | Legacy/external timeout; current Relay does not time out active generation. | Update Relay, check provider/proxy limits, or cancel a stuck request in the client. |
| `stream_event_too_large` | A WebSocket frame exceeded Relay's 64 MiB frame limit. | Shorten that turn or use HTTP streaming. For a small request, verify the API and report its error ID. |
| `upstream_websocket_unsupported`, `websocket_not_supported` | The provider cannot use WebSocket. | Use HTTP streaming. If automatic fallback fails, disable **Access → ChatGPT → WebSocket** and reconnect the client. |
| `upstream_websocket_slow_handshake`, `websocket_slow_handshake` | The optional initial WebSocket connection took too long; no generation was sent over it. | Relay can use HTTP before sending the request, without penalizing the account. If this repeats, check connection and proxy latency. |
| `upstream_websocket_handshake_rejected`, `websocket_handshake_rejected` | The upstream relay's internal WS connection returned 403, not an account-authentication failure. | Check endpoint/proxy permissions. No automatic replay or HTTP downgrade. |
| `upstream_websocket_connection_limit`, `websocket_connection_limit_reached` | The WebSocket reached its lifetime limit. | Open a new connection. Do not resend an interrupted request if its outcome is unknown. |
| `websocket_stream_limit_reached` | This connection reached its limit of distinct streams. | Reuse a `stream_id` or open a new connection. |
| `client_websocket` | The client connection broke before the response finished. | Check the result and usage before resending. |
| `client_cancelled`, `upstream_cancelled` | The client or provider cancelled the request. | Nothing is needed for intentional cancellation. Otherwise check the result and usage before resending. |
| `response_incomplete` | The answer ended incomplete, for example at an output limit. | Inspect the finish reason. Increase a supported output limit, reduce the task, or request continuation with retained history. |

### Sign-in and credentials

| Code or message | Cause | Action |
| --- | --- | --- |
| `account_auth`, `credential_refresh_requires_reauth`, `invalid_grant`, `refresh_token_expired`, `invalid_refresh_token`, `refresh_token_invalidated`, `token_invalidated` | Sign-in expired, was revoked, or cannot be refreshed. | Sign in to that account again in **Connections**. An old export of an invalid session will not restore access. |
| `refresh_token_missing`, `access_token_missing`, `api_key_missing`, `missing_credentials` | A required token or key is absent. | Sign in or import a fresh complete export. Save API keys in their source cards. |
| `refresh_token_reused`, `upstream_refresh_token_reused`, `credential_refresh_retryable`, `account_refresh` | A transient refresh failure, including concurrent token rotation. | Wait for refresh and check again. New sign-in is needed only if an explicit reauthentication condition subsequently appears. |
| `refresh_lock_timeout`, `refresh_lock_unavailable`, `refresh_lock_configuration` | Another process owns refresh or its lock is inaccessible. | Wait, close duplicate Relay processes, and check data-folder access. Do not manually remove an active process's lock. |
| `credentials_missing`, `secret_missing`, `account_secret_missing`, `source_secret_missing`, `quota_secret_missing`, `credential_load_failed`, `account_runtime_credential_missing` | The record exists but its protected credentials cannot be read or are missing. | Restore the OS user's secret-store access; sign in again or re-enter the source key if lost. Copying only the database is insufficient. |
| `invalid_credentials`, `invalid_token_set`, `secret_invalid`, `account_secret_invalid`, `quota_secret_invalid`, `invalid_access_token`, `access_token_rejected`, `invalid_identity_token` | Credentials are incomplete, damaged, or rejected. | Obtain a fresh export/sign-in. Do not manually alter JWT or token contents. |
| `invalid_account`, `invalid_account_identity`, `invalid_account_id`, `invalid_chatgpt_account_id`, `provider_account_id_missing`, `account_runtime_provider_account_id_missing` | A valid account identifier is missing. | Sign in again or import the full account export, including its identifier. An unsuitable token alone is not enough. |
| `provider_account_lookup_failed`, `account_check_unavailable`, `account_check_failed`, `account_refresh_failed` | Provider account verification failed. | Check credentials, network, and proxy. Wait after 429; sign in after 401. Retry the affected record's check. |
| `account_check_response_too_large` | Account verification exceeded its response limit. | Verify API/proxy configuration. Update Relay and report the error if the correct connection reproduces it. |
| `account_identity_claim_conflict`, `account_identity_mismatch`, `account_changed` | Credentials belong to different accounts or the record changed during the operation. | Refresh the list and restart import from one consistent export. Do not combine separate sign-ins. |
| `agent_identity_invalid`, `invalid_agent_task_id`, `invalid_task_id`, `not_agent_identity`, `models_agent_task_invalid` | Agent identity/task data is invalid or obsolete. | Repeat a supported sign-in or import the complete current package. Do not transfer task IDs/signatures between accounts. |
| `callback_invalid`, `invalid_login_id`, `expired`, `callback_already_received` | An OAuth callback is invalid, expired, or already consumed. | Start a fresh sign-in and finish the latest attempt. For an already accepted callback, check the account list before repeating. |
| `callback_port_unavailable`, `listener_unavailable` | The local callback listener is unavailable. | Close the process occupying the sign-in port or use the supported manual callback flow; begin a new attempt. |
| "OAuth authorization was denied", "state does not match", "token endpoint rejected" | Sign-in was cancelled, belongs to another attempt, or was rejected. | Restart sign-in from Relay in one window. Check provider availability and its message. Never share callback URLs. |

### Quota, model and subscription checks

| Code or message | Cause | Action |
| --- | --- | --- |
| `quota_unauthorized`, `models_unauthorized`, `models_invalid_access_token`, `subscription_unauthorized`, `subscription_access_token_invalid` | Monitoring authentication was rejected. | Refresh account sign-in and check its data again. |
| `models_forbidden` | The model-list request returned HTTP 403; this alone does not prove an account block. | Verify model access separately. Initial sign-in and refresh preserve this error without blocking an otherwise healthy account. |
| `pool_models_unavailable` | The pool has no available ChatGPT-compatible models. | Check enabled members and model rules, refresh model access, then reconnect. |
| `quota_forbidden`, `subscription_forbidden` | The provider forbids these data reads. | Check account/workspace permissions and regional availability. Verify model access separately. |
| `account_profile_rate_limited`, `quota_rate_limited`, `models_rate_limited`, `subscription_rate_limited` | Checks are too frequent. | Wait for the pause; do not repeatedly press refresh. |
| `quota_timeout`, `models_timeout` | A quota or model-list check timed out while connecting or reading the response. | Check internet and the configured account or common proxy, then refresh. A timeout does not prove that the account is blocked; saved values remain until a successful check. |
| `quota_transport`, `models_transport`, `subscription_transport`, `quota_probe_failed` | A monitoring request failed to complete because of a connection error. | Check internet and the configured proxy, then refresh. The last recorded quota or model list may remain visible until a successful check. |
| `quota_upstream`, `models_upstream`, `subscription_upstream`, `quota_http_status`, `models_http_status`, `subscription_http_status` | The monitoring service failed or returned an unexpected status. | Inspect the status. Retry transient failures later; correct access/request problems for 4xx. This does not prove zero quota. |
| `models_endpoint_not_found` | The model-catalog endpoint returned HTTP 404. | Check the endpoint and proxy, update Relay, then refresh models. The saved catalog and existing account access remain available. |
| `quota_invalid_response`, `quota_invalid_percentage`, `models_invalid_response`, `subscription_invalid_response` | Monitoring data is invalid. | Check for proxy/login pages replacing API responses. Update Relay and report a persistent code without the raw response body. |
| `quota_response_too_large`, `models_response_too_large`, `subscription_response_too_large` | Monitoring response size exceeded the limit. | Verify API and proxy configuration. A repeat on the correct connection needs provider/Relay compatibility investigation. |
| `models_invalid_account_id`, `subscription_account_id_invalid`, `subscription_account_missing` | The check cannot find the account. | Select the correct workspace and repeat sign-in/import. |
| `models_invalid_client_version`, `models_invalid_endpoint`, `models_client_init`, `subscription_configuration`, `quota_policy_invalid` | Monitoring parameters are unsupported. | Update Relay and check saved connection settings; report the code if already correct. |
| `quota_proxy_unavailable`, `models_proxy_unavailable`, `account_runtime_proxy_invalid` | The account proxy is invalid or unavailable. | Correct its URL/credentials and assignment in **Connections**, then check again. |
| `quota_authorization_prepare`, `quota_token_prepare`, `quota_token_refresh`, `quota_prepare`, `models_prepare`, `models_authorization_prepare`, `token_authority_failed` | Monitoring could not prepare the local sign-in, token, or model check. The account itself may still be usable. | Refresh the account again. If it remains, sign in again or check the account proxy. This is not a provider rejection of the account. |
| `quota_secret_load`, `quota_secret_store`, `models_secret_store` | Monitoring cannot access protected credentials. | Restore the OS user's secret store and restart Relay. Sign in again if the secret is lost. |
| `quota_storage`, `models_storage`, `quota_queue_failed` | The check cannot be queued or its result persisted. | Wait for current operations, check disk space and folder permissions, then [open the logs](#7-settings). |
| `models_profile_restore` | An unfinished profile restoration prevents refresh. | Finish ChatGPT recovery and refresh models again. |
| `reset_credits_failed` / quota reset failure | Reset failed or its result is uncertain after a disconnect. | First refresh quota and reset credits. 401: sign in; 403/404: unavailable for this account; 429: wait; 5xx: retry later. Do not spend another credit if the reset already succeeded. |

### API balances and prices

| Code or message | Cause | Action |
| --- | --- | --- |
| Balance "Unsupported" (`unsupported`) | The key cannot read a balance or its format is unrecognized. | Check the provider dashboard. A working `/v1` does not guarantee balance access. Do not substitute dashboard passwords for API keys. |
| Balance "Unauthorized" (`unauthorized`) | Statistics require different permissions or the key is invalid. | Check key permissions. Missing statistics alone do not disable otherwise working inference. |
| Balance `rate_limited`, `unavailable`, `invalid_response`; `source_stats_unavailable` | Statistics were limited, unavailable, or malformed. | Wait after 429; otherwise check API/network and refresh. Retained values are stale, and an unknown balance is not zero. |
| `pricing_catalog_refresh_failed` | The price reference could not refresh. | Check connectivity and retry later. Older prices may remain; missing prices do not remove models. |
| `source_pricing_identity_invalid`, `model_price_invalid`, `source_model_price_invalid` | Price identity or amount is invalid. | Use an existing model ID and nonnegative USD prices per million tokens. A manual set needs input and output prices; do not confuse per-token and per-million rates. |
| `account_purchase_cost_invalid` | The account purchase price is invalid or too large. | Correct the USD amount in **Pool member rules → Settings**. The purchase price is used to calculate payback. |

### Imports and connection settings

| Code or message | Cause | Action |
| --- | --- | --- |
| `empty_input`, `malformed_json`, `json_too_deep`, `input_too_large`, `too_many_items`, `invalid_source_file` | The import is empty, invalid, or too large. | Use the original supported JSON/TXT and split large packages. Do not paste HTML, archives, or a quoted JSON string as an object. |
| `unsupported_bundle_version`, `unsupported_snapshot_version`, `unsupported_schema` | The data version is unsupported. | Update Relay to a compatible version. Do not edit the version number or overwrite the original file. |
| `ambiguous_credentials`, `unknown_auth_mode`, `import_input_conflict` | Incompatible authentication methods or import inputs are mixed. | Use one consistent export and authentication method per record; do not combine an API key and OAuth account credentials. |
| `use_source_import` | This record is an API source. | Add it under **Connections → Sources**. |
| `duplicate_item`, `item_not_selectable`, `import_selection_invalid` | A duplicate or unready import row is selected. | Select one valid record in the preview, correct its errors, and retry only failed rows. |
| `item_not_found`, `import_not_found`, `session_not_found`, `import_expired`, `import_session_invalid`, `invalid_session_id`, `session_collision` | The import preview is unavailable or stale. | Create a new preview from the original file, check selected records, and confirm again. |
| `import_invalid`, `preview_invalid`, `snapshot_invalid`, `snapshot_mismatch`, `snapshot_unsafe` | Temporary import data changed, is damaged, or unsafe. | End this attempt and create a fresh preview. Do not edit temporary snapshots manually. |
| `import_serialize`, `preview_serialize`, `secret_serialize` | Import data could not be prepared. | Retry using a current original export. Update Relay and report the diagnostic code, without the package contents, if it persists. |
| `refresh_exchange_failed`, `refresh_exchange_unavailable` | Refresh-token exchange failed or is unavailable. | Check network/proxy. Obtain a fresh sign-in for invalid tokens; otherwise retry after a pause. |
| `source_base_url_invalid`, `source_invalid`, `source_self_route` | The API address is invalid or points back to Relay. | Use the actual external API base URL and correct prefix. Never point a source at this same pool, which creates a loop. |
| `source_model_discovery_failed`, `source_test_failed`, `models_required` | Relay could not read a usable model catalog. | Check the key, API address, provider permissions, and network, then refresh models. A successful catalog is enough for inventory; it does not prove every generation feature. |
| `source_probe_unavailable` | A legacy explicit diagnostic request failed because of authorization, rate limiting, timeout, or a temporary provider error. Normal setup, catalog refresh, and route selection do not call it. | Check the key and provider status. This diagnostic result does not change model inventory or automatic routing. |
| `source_probe_unsupported` | A legacy explicit diagnostic request received HTTP 404 or 405 for its selected model and format. | Verify the address and model ID. The diagnostic result does not add or remove models or choose the route. |
| `source_probe_invalid_response` | A legacy explicit diagnostic request did not receive a complete text response. | Check the provider's documented endpoint. Normal model discovery and routing do not depend on this diagnostic. |
| `source_probe_stale` | The connection changed during a legacy explicit diagnostic request, so its result was discarded. | Save the current address and key, then refresh the source catalog. |
| `invalid_label` | The record name is invalid. | Use a short nonempty name without control characters and save again. |
| `source_store_failed`, `account_store_failed`, `source_secret_store_failed` | The connection or secret could not be saved. | Check disk space and data/secret-store access. Refresh the list before retrying to avoid duplicates. |

### Pool settings and background checks

| Code or message | Cause | Action |
| --- | --- | --- |
| `pool_routing_conflict` | Settings changed during saving. | Rotation automatically retries against current settings. If the error remains, wait for other edits to finish and repeat your change using the displayed values. |
| `pool_members_empty`, `pool_members_too_many` | No members were selected or the operation exceeds its limit. | Select existing members and split very large operations. |
| `account_not_found`, `account_missing`, `source_not_found`, `source_priority_target_not_found`, `not_found` | A record was removed or belongs to another pool. | Refresh and select an existing connection in the correct environment. An old editor cannot restore a deleted record. |
| `max_retry_candidates_invalid`, `source_recovery_delay_invalid` | A configured retry value or member recovery delay is outside supported bounds. | Correct the retry value or the delay in member **Settings**. Pool recovery is automatic. |
| `model_id_invalid`, `model_order_invalid` | A model ID/order is invalid or duplicated. | Refresh the catalog and select actual model IDs without duplicates. |
| `reasoning_levels_invalid`, `model_service_tier_unsupported`, `model_context_unsupported`, `model_reasoning_recovery_failed` | The selected reasoning mode, speed, or context size is absent from the model reference, a pool connection cannot carry it, or model settings could not be recovered. | Refresh models and choose a supported mode, Standard speed, or the default context. Reopen model rules after a recovery failure. |
| `configuration_store_failed`, `configuration_runtime_failed`, `runtime_reload_failed`, `gateway_sync_failed`, `source_runtime_invalid` | Configuration could not be saved or applied to the runtime. | Refresh and inspect actual pool membership/settings, fix the named connection, and apply again. Use diagnostics if it persists; a closed dialog is not proof of success. |
| `wake_task_not_found`, `wake_account_missing` | A background task/account is absent from this environment. | Open the task in its owning environment and select an existing account. |
| `wake_model_unavailable`, `wake_invalid_request`, `wake_invalid_configuration`, `wake_invalid_endpoint` | Background request configuration/model is unsuitable. | Choose an entitled model and supported task parameters. |
| `wake_invalid_access_token`, `wake_invalid_provider_account_id`, `wake_unauthorized`, `wake_credentials_unavailable` | Background work has no usable account sign-in. | Restore account sign-in and checks in **Connections**. Make sure the rule is enabled and wait for its next automatic run when the condition is met. |
| `wake_forbidden`, `wake_tags_unsupported`, `wake_confirmation_unsupported` | The selected background-task option is unsupported. | Check account rights and use supported account selection and automatic execution. |
| `wake_rate_limited` | The provider limited background requests. | Wait and reduce task frequency/concurrency. |
| `wake_proxy_unavailable`, `wake_timeout`, `wake_transport`, `wake_upstream`, `wake_http_status` | Network or provider failure interrupted background work. | Check proxy and HTTP status, resolve the cause, then retry. |
| `wake_request_too_large`, `wake_response_too_large`, `wake_invalid_response` | Background request/response size or format is invalid. | Use a short request and compatible model. Check the connection and update Relay if persistent. |

### Profiles and local data

| Code or message | Cause | Action |
| --- | --- | --- |
| `profile_restore_blocked` | The profile changed, rollback would replace a newer sign-in, or the saved Claude Desktop profile is missing. | Finish editing or restore the missing profile in Claude Desktop. Check the snapshot in **Recovery** before retrying. |
| `recovery_required`, `cleanup_incomplete` | Recovery or cleanup did not finish. | Open **Recovery** and check the operation diagnostics. Keep your backups, finish recovery, then try again. Don't start with a full data reset. |
| `account_rotation_recovery_required` | Account token rotation cannot safely resume; the request was not sent. | Sign in to that account again. Preserve its data instead of resetting Relay. |
| `account_credential_store_unavailable` | Protected account credentials could not be read before dispatch. | Check access to the operating system credential store, then retry. Do not delete account data to work around a temporary storage failure. |
| `snapshot_missing`, `snapshot_io` | A required snapshot is missing or unreadable. | Check environment, backup existence, and folder access. Reconfigure the client if the backup is lost; do not replace it with an empty file. |
| `profile_attach_unavailable`, `system_key_missing`, `diagnostic_key_unavailable` | Managed client attachment could not complete. | Refresh the local API state and reconnect the application. Use the current Relay request key after rotation. |
| `proxy_invalid`, `proxy_unavailable`, `proxy_route_ambiguous` | Proxy configuration is invalid or both bypass and proxy use are selected. | Choose one route: shared proxy, individual proxy, or bypass. Correct URL and credentials. |
| `proxy_assignment_invalid`, `proxy_assignment_duplicate` | Bulk proxy assignment does not match the selected accounts. | Supply one URL per selected account and remove duplicate assignments. |
| `proxy_check_timeout` | The connection check exceeded 12 seconds. | Check the address and port, or retry later. The saved proxy is retained. |
| `proxy_check_connection_failed`, `proxy_check_auth_failed` | The selected proxy could not be reached or rejected authentication. | Correct its address, port, username and password. No direct connection is attempted. |
| `proxy_check_rejected`, `proxy_check_invalid_response` | The check service rejected the request or returned no valid exit IP. | Retry later and check whether this proxy permits HTTPS traffic to Cloudflare. This does not establish model availability. |
| `proxy_check_unavailable` | The saved proxy could not be read or was removed during a check. | Refresh the list and restore access to protected storage before retrying. |
| `secret_store_unavailable`, `credential_store_unavailable`, `vault_failed` | Protected storage is unavailable. | Restore access for the current OS user and preserve protected storage. Do not replace an existing vault key. |
| `io`, `store_failed`, `persistence_failed`, `account_token_persistence`, `credential_persist_failed`, `metadata_persist_failed` | Reading/writing data or refreshed credentials failed. | Check disk space, permissions, and file locks; close duplicate Relay processes. Preserve a backup before recovery and inspect diagnostics if persistent. |
| `usage_persistence_failed`, `response_affinity_persistence_failed` | Usage or response ownership could not be persisted. | Restore disk writes. Usage may have gaps, and continuation after restart may require complete history. |
| `account_export_failed` | Account export could not be created. | Check protected-credential access and retry the selected record. Exports contain sign-in material and must not be sent to support. |
| `diagnostic_model_unavailable` | No compatible model is available to diagnostics. | Enable a working member's model in **Pool** and retry. |
| `diagnostic_failed`, `diagnostic_upstream_failed`, `diagnostic_invalid`, `diagnostic_incomplete`, `diagnostic_too_large` | A diagnostic request failed or returned an invalid/incomplete response. | Inspect its route/provider error in **Usage**. A successful catalog read is not a successful model answer. |
| `portable_update_unsupported`, `portable_update_unavailable` | No suitable portable update exists for this platform/version. | Choose the official Relay package for your OS/architecture and preserve data before manual update. Do not substitute another platform's package. |
| `portable_not_writable`, `portable_update_failed` | The update could not be written, downloaded, or prepared. | Check disk space, application-folder permissions, and update-server connectivity. Close duplicate Relay processes and retry. For manual updates, use the official package for your platform and preserve data. |
| `invalid_state`, `invalid_configuration`, `unsupported_value`, `operation_failed` | The action or parameters do not suit the current state. | Read the specific message, refresh, and correct the named field/mode. Report the code and diagnostic stage when settings are already valid. |

### If the code is missing

Providers may introduce their own codes. The saved provider code/message in
request details is more specific than a general HTTP status. Relay does not
mix a partial answer with a new answer from another member after output begins.
Continuation may require complete history or the original connection.

For support, include Relay version, operating mode, action, model, HTTP status,
error origin, code, and request ID. Check **Usage** and the [diagnostic logs](#7-settings).
Do not send keys, cookies, sign-in files, account exports, or conversations.
