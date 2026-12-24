import { accountSignInMethodIds, connectorSignInMethods, isAccountSignInMethod, signInAdapters, type AccountSignInMethod } from "@shared/accounts/sign-in/accountSignInMethods";
import type { AccountLoginValues, LoginNotePatch } from "@shared/accounts/sign-in/loginNotes";
import type { EmailCodePreview } from "@shared/accounts/sign-in/emailCode";
import type { AccountMethodUsage } from "@shared/accounts/accountEconomics";
import type { AccountSalePricing } from "@shared/pricing/saleTypes";
import { isAccountSalePricing, isSaleBand, isSaleDiscounts, isTokenPriceReference, isTokenRateSet, saleModelKey, type SaleBand, type SaleDiscounts,
  type TokenPriceReference } from "@/pricing/accountSalePricing";
import type { ApiEquivalentSummary, TokenRateSet } from "@shared/pricing/pricing";
import { isQuotaLimitBasisPoints, type AccountQuotaLimitControl, type QuotaSnapshot, type QuotaWindowUsage } from "@shared/quota/quota";
import { isCatalogPublisher, isTextProtocol, parseSupplierTerms, type CatalogIdentity, type PriceTiming, type Rule, type SupplierTerms } from "../models/catalog";
import { ControlError, InvalidControlResponse, control, controlResponse, isUnixMillis, isUuid, record } from "../control";
import { confirmedModelRevision, withAccountReceipt } from "./accountEdit";
import { isLocalModelId, maxImagePrice, maxLocalModels } from "../pool/localPoolCatalog";
import type { ModelFlag } from "./memberModels";
import { parseUnsignedDecimal } from "../wireDecimal";
import { poolMemberStatuses, type PoolMemberStatus } from "@shared/pool/poolStatus";

const root = "admin/local-accounts";
export const accountFileLimit = 4 * 1024 * 1024 + 16 * 1024;
export const accountImportLimit = 1024;
export const accountExportLimit = 256;
export const accountMembershipLimit = 32;

type LocalQuota = Pick<QuotaSnapshot, "primary" | "secondary" | "supplemental" | "availableCreditsMicroUnits"
  | "providerCreditsUnlimited" | "directBalanceMicroUsd" | "updatedAtMs" | "error" | "limitReached">;

export type LocalQuotaReader = {
  method: Exclude<AccountSignInMethod, "siwc">;
  access_only_expires_at_ms: number | null; subscription_until_ms: number | null;
  display_eligible: boolean; quota: LocalQuota;
};

type LinkedSubscription = {
  method: LocalQuotaReader["method"]; plan: string;
  active_until_ms: number | null; observed_at_ms: number | null; access_only_expires_at_ms: number | null;
};

type LocalAccountEconomics = {
  api_equivalent: ApiEquivalentSummary | null;
  methods?: AccountMethodUsage[];
  purchase_cost_micro_usd: number | null;
  usage_incomplete: boolean;
  ledger_key: string | null;
  quota_window_usage: QuotaWindowUsage | null;
};

export type LocalAccount = {
  id: string; revision: string; label: string; note: string; method: AccountSignInMethod; exportable: boolean;
  connector_id?: string; rules_revision?: string;
  card_id?: string; trash_revision?: string; methods?: AccountSignInMethod[]; identity_available?: boolean;
  enabled: boolean; draining?: boolean; in_pool: boolean; pool_eligible: boolean; models_ready: boolean;
  health: "unknown" | "healthy" | "degraded" | "unhealthy" | "blocked";
  last_error_code?: string;
  quota: LocalQuota; plan: string | null; expires_at_ms: number | null; subscription_until_ms: number | null;
  token_renewing?: boolean;
  imported_proxy_endpoint?: string; proxy_endpoint: string | null; proxy_id?: string;
  quota_sign_in_methods?: AccountSignInMethod[];
  linked_quota_readers?: LocalQuotaReader[];
  linked_subscriptions?: LinkedSubscription[];
  quota_limit_controls?: AccountQuotaLimitControl[];
  quota_limit_source?: { id: string; method: LocalQuotaReader["method"] };
  economics?: LocalAccountEconomics;
  pool_status?: PoolMemberStatus;
  siwc_retry_at_ms?: number;
  pool_rank?: number;
  state: "connected" | "identity_only" | "sign_in_required";
};

export const localAccountCardId = (account: LocalAccount) => account.card_id ?? account.id;

const boundedText = (value: unknown, max: number) => typeof value === "string" && value.length <= max;
const millisOrNull = (value: unknown) => value === null || isUnixMillis(value);
const nonnegativeInteger = (value: unknown): value is number =>
  typeof value === "number" && Number.isSafeInteger(value) && value >= 0;
const positiveOrNull = (value: unknown) => value === null || nonnegativeInteger(value);
const quotaWindow = (value: unknown) => record(value) && (value.kind === "primary" || value.kind === "secondary")
  && isUnixMillis(value.observedAtMs) && millisOrNull(value.resetAtMs) && positiveOrNull(value.windowMinutes)
  && (value.availableBasisPoints === null || positiveOrNull(value.availableBasisPoints) && Number(value.availableBasisPoints) <= 10000);

function localQuota(value: unknown) {
  return record(value) && (value.primary === null || quotaWindow(value.primary)) && (value.secondary === null || quotaWindow(value.secondary))
    && (value.supplemental === undefined || Array.isArray(value.supplemental) && value.supplemental.every(entry =>
      record(entry) && typeof entry.id === "string" && typeof entry.label === "string" && quotaWindow(entry.window)))
    && typeof value.limitReached === "boolean" && millisOrNull(value.updatedAtMs)
    && (value.error === null || record(value.error) && typeof value.error.code === "string" && isUnixMillis(value.error.occurredAtMs))
    && (value.availableCreditsMicroUnits === undefined || positiveOrNull(value.availableCreditsMicroUnits))
    && (value.directBalanceMicroUsd === undefined || positiveOrNull(value.directBalanceMicroUsd))
    && (value.providerCreditsUnlimited === undefined || typeof value.providerCreditsUnlimited === "boolean");
}

function isMethodList(value: unknown, allowEmpty = false): value is AccountSignInMethod[] {
  return Array.isArray(value) && (allowEmpty || value.length > 0) && value.length <= accountSignInMethodIds.length
    && value.every(isAccountSignInMethod) && new Set(value).size === value.length;
}

function isQuotaReader(value: unknown): value is LocalQuotaReader {
  return record(value) && (value.method === "excel_bps" || value.method === "codex")
    && millisOrNull(value.access_only_expires_at_ms) && millisOrNull(value.subscription_until_ms)
    && typeof value.display_eligible === "boolean" && localQuota(value.quota);
}

function isLinkedSubscription(value: unknown): value is LinkedSubscription {
  return record(value) && (value.method === "excel_bps" || value.method === "codex")
    && boundedText(value.plan, 64) && millisOrNull(value.active_until_ms)
    && millisOrNull(value.observed_at_ms) && millisOrNull(value.access_only_expires_at_ms);
}

function isQuotaLimitControl(value: unknown): value is AccountQuotaLimitControl {
  return record(value) && (value.window === "five_hours" || value.window === "week")
    && (value.slot === undefined || value.slot === "primary" || value.slot === "secondary")
    && isQuotaLimitBasisPoints(value.basisPoints)
    && (value.confirmedUntilMs === undefined || value.slot !== undefined && isUnixMillis(value.confirmedUntilMs));
}

function isQuotaLimitSource(value: unknown) {
  return record(value) && isUuid(value.id) && (value.method === "excel_bps" || value.method === "codex");
}

function isWeeklyValue(value: unknown) {
  if (!record(value) || !quotaWindow(value) || !isUnixMillis(value.windowStartMs) || !isUnixMillis(value.resetAtMs)
    || !nonnegativeInteger(value.windowMinutes) || !nonnegativeInteger(value.availableBasisPoints)
    || typeof value.ledgerKey !== "string" || value.ledgerKey.length === 0 || value.ledgerKey.length > 128
    || !record(value.calibration)) return false;
  const calibration = value.calibration;
  return boundedText(calibration.profileId, 128) && boundedText(calibration.workload, 256)
    && positiveOrNull(calibration.cacheBand) && positiveOrNull(calibration.outputBand)
    && positiveOrNull(calibration.medianMicroUsd)
    && [calibration.lowMicroUsd, calibration.highMicroUsd, calibration.accountCount,
      calibration.profileCount, calibration.pricingCoverageBasisPoints].every(nonnegativeInteger)
    && isUnixMillis(calibration.observedAtMs) && isUnixMillis(calibration.validUntilMs);
}

function accountUsage(usage: unknown) {
  return usage === null || record(usage)
    && [usage.microUsd, usage.pricedTokens, usage.unpricedTokens].every(nonnegativeInteger);
}

function accountEconomics(value: unknown) {
  if (!record(value)) return false;
  const methods = value.methods;
  return accountUsage(value.api_equivalent)
    && (methods === undefined || Array.isArray(methods) && methods.length <= accountSignInMethodIds.length
      && methods.every(item => record(item) && accountUsage(item.apiEquivalent) && typeof item.incomplete === "boolean")
      && isMethodList(methods.map(item => item.clientKind)))
    && positiveOrNull(value.purchase_cost_micro_usd) && typeof value.usage_incomplete === "boolean"
    && (value.ledger_key === null || typeof value.ledger_key === "string" && /^[a-f0-9]{64}$/.test(value.ledger_key))
    && (value.quota_window_usage === null || isWeeklyValue(value.quota_window_usage)
      && record(value.quota_window_usage) && value.quota_window_usage.ledgerKey === value.ledger_key);
}

function isAccount(value: unknown): value is LocalAccount {
  return record(value) && isUuid(value.id) && isUuid(value.revision) && typeof value.label === "string" && typeof value.note === "string"
    && isAccountSignInMethod(value.method) && typeof value.exportable === "boolean"
    && (value.connector_id === undefined || value.connector_id === signInAdapters[value.method].id)
    && (value.rules_revision === undefined || isUuid(value.rules_revision))
    && (value.card_id === undefined || isUuid(value.card_id))
    && (value.trash_revision === undefined || isUuid(value.trash_revision))
    && (value.identity_available === undefined || typeof value.identity_available === "boolean")
    && (value.methods === undefined || isMethodList(value.methods) && value.methods.includes(value.method))
    && (value.plan === null || boundedText(value.plan, 64))
    && (value.imported_proxy_endpoint === undefined || boundedText(value.imported_proxy_endpoint, 512))
    && (value.proxy_endpoint === null || boundedText(value.proxy_endpoint, 512))
    && (value.proxy_id === undefined || value.proxy_endpoint !== null && isUuid(value.proxy_id))
    && (value.quota_sign_in_methods === undefined || value.method === "siwc"
      && isMethodList(value.quota_sign_in_methods) && !value.quota_sign_in_methods.includes("siwc"))
    && (value.linked_quota_readers === undefined || value.method === "siwc"
      && Array.isArray(value.linked_quota_readers) && value.linked_quota_readers.length <= 2
      && value.linked_quota_readers.every(isQuotaReader)
      && new Set(value.linked_quota_readers.map(reader => reader.method)).size === value.linked_quota_readers.length)
    && (value.linked_subscriptions === undefined || Array.isArray(value.linked_subscriptions)
      && value.linked_subscriptions.length <= 2 && value.linked_subscriptions.every(isLinkedSubscription)
      && new Set(value.linked_subscriptions.map(reader => reader.method)).size === value.linked_subscriptions.length)
    && (value.quota_limit_controls === undefined || Array.isArray(value.quota_limit_controls)
      && value.quota_limit_controls.length <= 2 && value.quota_limit_controls.every(isQuotaLimitControl)
      && new Set(value.quota_limit_controls.map(control => control.window)).size === value.quota_limit_controls.length)
    && (value.quota_limit_source === undefined || value.method === "siwc" && isQuotaLimitSource(value.quota_limit_source))
    && millisOrNull(value.expires_at_ms) && millisOrNull(value.subscription_until_ms)
    && (value.token_renewing === undefined || typeof value.token_renewing === "boolean")
    && typeof value.enabled === "boolean" && typeof value.in_pool === "boolean"
    && (value.draining === undefined || typeof value.draining === "boolean")
    && (value.economics === undefined || accountEconomics(value.economics))
    && (value.pool_status === undefined || poolMemberStatuses.some(status => status === value.pool_status))
    && (value.siwc_retry_at_ms === undefined || value.method === "siwc" && isUnixMillis(value.siwc_retry_at_ms))
    && (value.pool_rank === undefined || value.in_pool && nonnegativeInteger(value.pool_rank))
    && typeof value.pool_eligible === "boolean" && typeof value.models_ready === "boolean"
    && (value.last_error_code === undefined || typeof value.last_error_code === "string"
      && /^[a-z0-9_.-]{1,64}$/.test(value.last_error_code))
    && (value.health === "unknown" || value.health === "healthy" || value.health === "degraded"
      || value.health === "unhealthy" || value.health === "blocked") && localQuota(value.quota)
    && (value.state === "connected" || value.state === "identity_only" || value.state === "sign_in_required");
}

export type TrashedLocalAccount = { id: string; label: string; trash_id: string; trashed_at_ms: number };

function isTrashedAccount(value: unknown): value is TrashedLocalAccount {
  return record(value) && isUuid(value.id) && typeof value.label === "string"
    && isUuid(value.trash_id) && isUnixMillis(value.trashed_at_ms);
}

export type LocalAccountInventory = {
  items: LocalAccount[]; signInMethods: AccountSignInMethod[]; trashed?: TrashedLocalAccount[];
  useConnectorIds?: boolean;
  savedProxyRoutes: boolean; memberRules: boolean;
};

export async function readLocalAccounts(signal?: AbortSignal): Promise<LocalAccountInventory> {
  const data = await control(root, signal ? { signal } : undefined);
  if (!Array.isArray(data.items) || data.items.length > accountImportLimit || !data.items.every(isAccount)
    || new Set(data.items.map(localAccountCardId)).size !== data.items.length)
    throw new Error("Invalid account list");
  const trashed = data.trashed;
  if (trashed !== undefined && (!Array.isArray(trashed) || trashed.length + data.items.length > accountImportLimit
    || !trashed.every(isTrashedAccount))) throw new Error("Invalid account trash");
  const useConnectorIds = data.account_connectors !== undefined;
  const methods = useConnectorIds ? connectorSignInMethods(data.account_connectors)
    : data.sign_in_methods === undefined ? ["siwc"] : data.sign_in_methods;
  if (!isMethodList(methods, useConnectorIds)
    || data.saved_proxy_routes !== undefined && typeof data.saved_proxy_routes !== "boolean"
    || data.member_rules !== undefined && typeof data.member_rules !== "boolean")
    throw new Error("Invalid sign-in methods");
  return { items: data.items, signInMethods: methods, savedProxyRoutes: data.saved_proxy_routes === true,
    ...(useConnectorIds && { useConnectorIds }),
    memberRules: data.member_rules === true,
    ...(trashed !== undefined && { trashed }) };
}

type LocalMemberSettings = { draining: boolean; purchase_cost_micro_usd: number | null };
type MemberSnapshot = LocalMemberSettings & { revision: string; rules_revision: string };
function isMemberSnapshot(value: unknown): value is MemberSnapshot {
  return record(value) && isUuid(value.revision) && isUuid(value.rules_revision) && typeof value.draining === "boolean"
    && (value.purchase_cost_micro_usd === null
      || typeof value.purchase_cost_micro_usd === "number" && positiveOrNull(value.purchase_cost_micro_usd));
}
type LocalMemberModel = ModelFlag & { publisher?: CatalogIdentity["publisher"]; reference?: TokenPriceReference };
export type LocalMemberRules = MemberSnapshot & {
  items: LocalMemberModel[];
  sale_pricing?: AccountSalePricing; pool_discounts?: SaleDiscounts;
};

function isLocalMemberModel(item: unknown): item is LocalMemberModel {
  return record(item) && isLocalModelId(item.model) && typeof item.allowed === "boolean"
    && (item.publisher === undefined || isCatalogPublisher(item.publisher))
    && (item.reference === undefined || isTokenPriceReference(item.reference));
}

export async function readLocalMemberRules(id: string, signal: AbortSignal): Promise<LocalMemberRules> {
  if (!isUuid(id)) throw new Error("Invalid account");
  const data = await control(`${root}/${id}/member`, { signal });
  const { items, sale_pricing, pool_discounts } = data;
  if (!isMemberSnapshot(data) || !Array.isArray(items) || items.length > maxLocalModels || !items.every(isLocalMemberModel)
    || new Set(items.map(item => saleModelKey(item.model))).size !== items.length
    || sale_pricing !== undefined && !isAccountSalePricing(sale_pricing, isLocalModelId)
    || pool_discounts !== undefined && !isSaleDiscounts(pool_discounts, isLocalModelId)) throw new Error("Invalid account member rules");
  const { revision, rules_revision, draining, purchase_cost_micro_usd } = data;
  return { revision, rules_revision, items, draining, purchase_cost_micro_usd,
    ...(sale_pricing !== undefined && { sale_pricing }), ...(pool_discounts !== undefined && { pool_discounts }) };
}

export type DiscountScope = { group: string } | { model: string };
const supplyBlocks = ["disabled", "sign_in", "paused", "excluded", "quota", "waiting", "unavailable",
  "private_only", "unsupported", "not_configured", "unpriced"] as const;
export type SupplyBlock = typeof supplyBlocks[number];
export type AccountSaleQuote = {
  id: string; label: string; subscription: string | null;
  allowed?: boolean; settings?: MemberSnapshot;
  available: boolean; discount_bps: number | null; rates: TokenRateSet; inherited?: TokenRateSet;
  supply?: { source: string; revision: string; protocol?: Rule["wire"]; terms: SupplierTerms; model_terms?: SupplierTerms };
  supply_configured: boolean;
  supply_block?: SupplyBlock;
  image_price_micro_usd?: number;
};
type PoolSalePricing = { revision: string; discounts: SaleDiscounts; accounts: AccountSaleQuote[]; bands?: Record<string, SaleBand> };
function isSaleBands(data: unknown): data is Record<string, SaleBand> {
  return record(data) && Object.entries(data).every(([key, band]) =>
    isLocalModelId(key) && key === saleModelKey(key) && isSaleBand(band));
}
function isAccountSaleQuote(data: unknown): data is AccountSaleQuote {
  return record(data) && isUuid(data.id) && boundedText(data.label, 256)
    && typeof data.available === "boolean" && typeof data.supply_configured === "boolean"
    && (data.allowed === undefined && data.settings === undefined
      || typeof data.allowed === "boolean" && isMemberSnapshot(data.settings))
    && (data.image_price_micro_usd === undefined || data.supply === undefined
      && typeof data.image_price_micro_usd === "number" && Number.isSafeInteger(data.image_price_micro_usd)
      && data.image_price_micro_usd > 0 && data.image_price_micro_usd <= maxImagePrice)
    && (data.supply === undefined
      ? supplyBlocks.some(reason => reason === data.supply_block)
        || data.supply_block === undefined && data.image_price_micro_usd !== undefined
          && data.supply_configured && data.available && data.allowed === true
      : data.supply_block === undefined && data.supply_configured && data.available && data.allowed !== false
        && record(data.supply) && isUuid(data.supply.source) && isUuid(data.supply.revision)
        && (data.supply.protocol === undefined || isTextProtocol(data.supply.protocol)))
    && (data.discount_bps === null || typeof data.discount_bps === "number" && Number.isInteger(data.discount_bps)
      && data.discount_bps >= 0 && data.discount_bps <= 10_000)
    && (data.subscription === null || boundedText(data.subscription, 64)) && isTokenRateSet(data.rates)
    && (data.inherited === undefined || isTokenRateSet(data.inherited));
}
function parseAccountQuotes(accounts: unknown): AccountSaleQuote[] {
  if (!Array.isArray(accounts) || accounts.length > accountImportLimit || !accounts.every(isAccountSaleQuote)
    || new Set(accounts.map(row => row.id)).size !== accounts.length) throw new Error("Invalid account quotes");
  return accounts.map(row => row.supply
    ? { ...row, supply: { ...row.supply, terms: parseSupplierTerms(row.supply.terms),
      ...(row.supply.model_terms !== undefined && { model_terms: parseSupplierTerms(row.supply.model_terms) }) } } : row);
}
function parsePoolSalePricing(data: Record<string, unknown>): PoolSalePricing {
  const { revision, discounts, accounts, bands } = data;
  if (!isUuid(revision) || !isSaleDiscounts(discounts, isLocalModelId)
    || bands !== undefined && !isSaleBands(bands)) throw new Error("Invalid pool sale pricing");
  return { revision, discounts, accounts: parseAccountQuotes(accounts), ...(bands !== undefined && { bands }) };
}
const salePricingPath = `${root}/sale-pricing`;
export async function estimateSaleDiscount(csrf: string, expected_revision: string, scope: DiscountScope,
  discount_bps: number | undefined, signal: AbortSignal) {
  const data = await control(`${salePricingPath}/estimate`, {
    method: "POST", headers: headers(csrf), signal,
    body: JSON.stringify({ expected_revision, scope, discount_bps: discount_bps ?? null }),
  });
  const previous = parseUnsignedDecimal(data.previous, 39);
  const proposed = parseUnsignedDecimal(data.proposed, 39);
  const { count } = data;
  if (typeof count !== "number" || !Number.isInteger(count) || count < 0 || count > 1000
    || previous === null || proposed === null || !count && (previous || proposed)) throw new Error("Invalid discount estimate");
  return { count, previous, proposed };
}

export async function readPoolSalePricing(model: string | undefined, signal?: AbortSignal) {
  const path = model === undefined ? salePricingPath : `${salePricingPath}?${new URLSearchParams({ model })}`;
  return parsePoolSalePricing(await control(path, signal ? { signal } : undefined));
}
export async function activateAccountSupply(csrf: string, account: AccountSaleQuote, model: string, access: string, operation: string,
  current?: Rule, peers?: readonly AccountSaleQuote[], timing?: PriceTiming) {
  if (!account.available || !account.supply) throw new Error("Account supplier unavailable");
  const additional = peers?.map(peer => {
    if (!peer.available || !peer.supply || current) throw new Error("Invalid account pool");
    return { account: peer.id, expected_revision: peer.supply.revision };
  });
  const result = await control(`${root}/supply`, {
    method: "POST", headers: headers(csrf),
    body: JSON.stringify({ account: account.id, model, expected_revision: account.supply.revision,
      expected_access: access, operation_id: operation, included_capacity: !current,
      ...(additional && { peers: additional }),
      ...(current && { use_price: { item: current.id, revision: current.revision, timing } }) }),
  });
  if (result.source !== account.supply.source || result.operation_id !== operation ||
    additional && result.members !== additional.length + 1) throw new Error("Invalid supplier receipt");
}
export async function saveSaleDiscount(csrf: string, expected_revision: string, scope: DiscountScope, discount_bps: number | undefined) {
  return withAccountReceipt(async operation_id => parsePoolSalePricing(await control(salePricingPath, {
    method: "PUT", headers: headers(csrf), body: JSON.stringify({ expected_revision, scope, discount_bps: discount_bps ?? null, operation_id }),
  })), async receipt => {
    const revision = confirmedModelRevision(receipt);
    const current = await readPoolSalePricing(undefined);
    if (current.revision !== revision) throw new ControlError(409, "local_account_changed");
    return current;
  });
}

export type AccountImportRow = {
  item_id: string; label: string; method: AccountSignInMethod | null;
  state: "sign_in_required" | "duplicate" | "unsupported" | "invalid";
};

function isImportRow(value: unknown): value is AccountImportRow {
  return record(value) && typeof value.item_id === "string" && /^import_[a-f0-9]{16}$/.test(value.item_id)
    && typeof value.label === "string" && (value.method === null || isAccountSignInMethod(value.method))
    && (value.state === "sign_in_required" || value.state === "duplicate"
      || value.state === "unsupported" || value.state === "invalid");
}

export type AccountImportReview = { id: string; rows: AccountImportRow[] };

const headers = (csrf: string) => ({ "X-Relay-CSRF": csrf, "Content-Type": "application/json" });

type AccountIdentity = { revision: string; identity: string };

export async function readLocalAccountIdentities(csrf: string, ids: string[], signal: AbortSignal) {
  const requested = new Set(ids);
  const { items } = await control(`${root}/identities`, {
    method: "POST", headers: headers(csrf), body: JSON.stringify({ ids }), signal,
  });
  if (!Array.isArray(items) || items.length > requested.size) throw new Error("Invalid account identities");
  const entries = new Map<string, AccountIdentity>();
  for (const item of items) {
    if (!record(item) || !isUuid(item.id) || !requested.has(item.id) || entries.has(item.id)
      || !isUuid(item.revision) || typeof item.identity !== "string" || !item.identity || item.identity.length > 320)
      throw new Error("Invalid account identity");
    entries.set(item.id, { revision: item.revision, identity: item.identity });
  }
  return entries;
}

type LocalAccountDisposition = { action: "trash"; revision: string } | { action: "restore" | "purge"; trash_id: string };
export type LocalAccountCommand = { action: "enabled"; enabled: boolean } | { action: "proxy"; url: string | null }
  | { action: "stored_proxy"; proxy_id: string } | { action: "automatic_proxy" } | { action: "refresh" }
  | { action: "quota_limit"; window: AccountQuotaLimitControl["window"]; basis_points: number; expected_basis_points: number; expected_quota_source?: string }
  | (LocalMemberSettings & { action: "member_rules"; rules_revision: string; changes: ModelFlag[]; sale_pricing?: AccountSalePricing });
export type LocalAccountTarget = Pick<LocalAccount, "id" | "revision" | "rules_revision">;

async function mutateAccount(path: string, csrf: string, command: object, timeoutMs?: number) {
  const response = await controlResponse(`${root}/${path}`, {
    method: "POST", headers: headers(csrf), body: JSON.stringify(command),
  }, timeoutMs);
  if (response.status !== 204) throw new InvalidControlResponse("Account change not acknowledged");
}

function editAccount(path: string, csrf: string, command: object) {
  return withAccountReceipt(operation_id => mutateAccount(path, csrf, { ...command, operation_id }), () => undefined);
}

export async function changeLocalAccountDisposition(csrf: string, id: string, command: LocalAccountDisposition) {
  await editAccount(`${id}/disposition`, csrf, command);
}

export function trashLocalAccount(csrf: string, account: LocalAccountTarget & Pick<LocalAccount, "trash_revision">) {
  return changeLocalAccountDisposition(csrf, account.id, { action: "trash", revision: account.trash_revision ?? account.revision });
}

export async function changeLocalAccount(csrf: string, account: LocalAccountTarget, command: LocalAccountCommand) {
  if (command.action === "member_rules") {
    return editAccount(`${account.id}/settings`, csrf, { ...command, revision: account.revision });
  }
  if (command.action === "enabled" && account.rules_revision) {
    return editAccount(`${account.id}/settings`, csrf, {
      ...command, revision: account.revision, rules_revision: account.rules_revision,
    });
  }
  await mutateAccount(`${account.id}/settings`, csrf, { ...command, revision: account.revision },
    command.action === "refresh" ? 120_000 : undefined);
}

export function saveMemberRules(csrf: string, id: string, snapshot: MemberSnapshot, changes: ModelFlag[], pricing?: AccountSalePricing) {
  const { revision, rules_revision, draining, purchase_cost_micro_usd } = snapshot;
  return changeLocalAccount(csrf, { id, revision }, {
    action: "member_rules", rules_revision, changes, draining, purchase_cost_micro_usd,
    ...(pricing && { sale_pricing: pricing }),
  });
}

export async function selectLocalAccountRoute(csrf: string, account: LocalAccountTarget, method: AccountSignInMethod) {
  const edit = account.rules_revision ? editAccount : mutateAccount;
  await edit(`${account.id}/route`, csrf, { revision: account.revision, rules_revision: account.rules_revision, method });
  return "selected" as const;
}

export async function setLocalAccountMembership(csrf: string, accounts: readonly LocalAccountTarget[], inPool: boolean) {
  if (!accounts.length || accounts.length > accountMembershipLimit) throw new Error("Invalid account selection");
  const edit = accounts.every(account => account.rules_revision) ? editAccount : mutateAccount;
  await edit("membership", csrf, {
    accounts: accounts.map(({ id, revision, rules_revision }) => ({ id, revision, rules_revision })), in_pool: inPool,
  });
}

export async function reviewLocalAccounts(csrf: string, documents: readonly File[] | string, password: string, signal: AbortSignal): Promise<AccountImportReview> {
  const body = new FormData();
  if (typeof documents === "string") body.append("document", new Blob([documents], { type: "text/plain" }), "accounts.json");
  else for (const file of documents) body.append("document", file, "accounts");
  if (password) body.append("password", password);
  const data = await control(`${root}/import`, { method: "POST", headers: { "X-Relay-CSRF": csrf }, body, signal });
  if (!isUuid(data.id) || !Array.isArray(data.rows) || data.rows.length > accountImportLimit || !data.rows.every(isImportRow)
    || new Set(data.rows.map(row => row.item_id)).size !== data.rows.length)
    throw new Error("Invalid account review");
  return { id: data.id, rows: data.rows };
}

export async function importLocalAccounts(csrf: string, id: string, itemIds: string[]) {
  const data = await control(`${root}/import/${id}`, { method: "POST", headers: headers(csrf), body: JSON.stringify({ item_ids: itemIds }) });
  if (typeof data.imported !== "number" || !Number.isInteger(data.imported) || data.imported < 0 || data.imported > itemIds.length)
    throw new Error("Account import not acknowledged");
  return data.imported;
}

export async function exportLocalAccounts(csrf: string, ids: string[], password: string, includeNotes: boolean) {
  const response = await controlResponse(`${root}/export`, {
    method: "POST", headers: headers(csrf), body: JSON.stringify({ ids, password, ...(includeNotes ? { include_notes: true } : {}) }),
  });
  if (response.headers.get("content-type") !== "application/octet-stream") throw new Error("Invalid account export");
  return response.blob();
}

export async function revealLocalAccountNotes(csrf: string, id: string, signal: AbortSignal): Promise<AccountLoginValues> {
  const { email, emailLink = "", password, phone, totpSecret } = await control(`${root}/${id}/notes`, {
    method: "POST", headers: headers(csrf), signal,
  });
  if (typeof email !== "string" || typeof emailLink !== "string" || typeof password !== "string"
    || typeof phone !== "string" || typeof totpSecret !== "string")
    throw new Error("Invalid account notes");
  return { email, emailLink, password, phone, totpSecret };
}

export async function updateLocalAccountNotes(csrf: string, id: string, patch: LoginNotePatch, signal?: AbortSignal) {
  const response = await controlResponse(`${root}/${id}/notes`, {
    method: "PATCH", headers: headers(csrf), body: JSON.stringify(patch), signal: signal ?? null,
  });
  if (response.status !== 204) throw new Error("Account notes not acknowledged");
}

export async function fetchLocalAccountEmailCode(csrf: string, email: string, signal?: AbortSignal): Promise<EmailCodePreview> {
  const data = await control(`${root}/email-code`, {
    method: "POST", headers: headers(csrf), body: JSON.stringify({ email }), signal: signal ?? null,
  });
  if (!record(data) || typeof data.code !== "string" || typeof data.link !== "string") {
    throw new Error("Invalid email code");
  }
  return { code: data.code, link: data.link };
}

type SignInDestination = { target: string; target_revision?: string } | { link_to: LocalAccountTarget & { quota_only?: true } } | undefined;

export async function startLocalAccountSignIn(csrf: string, method: AccountSignInMethod, destination: SignInDestination,
  signal: AbortSignal, useConnectorIds = false) {
  const adapter = signInAdapters[method];
  const issuer = useConnectorIds ? { connector_id: adapter.id } : { method };
  const data = await control(`${root}/sign-in`, {
    method: "POST", headers: headers(csrf), body: JSON.stringify({ ...issuer, ...destination }), signal,
  });
  if (!isUuid(data.id) || !isUnixMillis(data.expires_at_ms) || typeof data.url !== "string" || data.url.length > 8192
    || (useConnectorIds || data.connector_id !== undefined) && data.connector_id !== adapter.id
    || (data.manual_callback !== undefined && typeof data.manual_callback !== "boolean"))
    throw new Error("Invalid sign-in attempt");
  const url = new URL(data.url);
  if (url.origin !== adapter.origin || url.pathname !== adapter.path
    || url.username || url.password || url.hash) throw new Error("Invalid sign-in destination");
  return { id: data.id, url: url.href, expiresAt: data.expires_at_ms,
    nativeCallback: data.native_callback === true, manualCallback: data.manual_callback === true };
}

export async function completeLocalAccountSignIn(csrf: string, id: string, url: string, signal: AbortSignal) {
  const response = await controlResponse(`${root}/sign-in/${id}/callback`, {
    method: "POST", headers: headers(csrf), body: JSON.stringify({ url }), signal,
  });
  if (response.status !== 204) throw new Error("Invalid sign-in response");
}

export async function readLocalAccountSignIn(id: string, signal: AbortSignal) {
  const { status, account_id: accountId } = await control(`${root}/sign-in/${id}`, { signal });
  switch (status) {
    case "pending": case "callback_received": case "failed": case "expired": case "canceled":
      return { status } as const;
    case "completed":
      if (isUuid(accountId)) return { status, accountId } as const;
  }
  throw new Error("Invalid sign-in status");
}

export function cancelLocalAccountAction(csrf: string, action: "import" | "sign-in", id: string) {
  return controlResponse(`${root}/${action}/${id}`, { method: "DELETE", headers: { "X-Relay-CSRF": csrf } });
}
