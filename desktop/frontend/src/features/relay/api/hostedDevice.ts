import { listen } from "@tauri-apps/api/event";
import type { HostedOwnerSection, HostedOwnerState } from "@shared/hosted/hostedOwnerWorkspace";
import { invoke } from "./commands";
import type {
  HostedCopyPreparation, HostedCopyReview, HostedCopyState, HostedDevicePage, HostedDeviceRead, HostedDeviceReview,
  HostedHours, HostedOverview, HostedPoolChange, HostedPoolReview, HostedReadScope, HostedUsage, HostedUsageFilter,
} from "./types/hostedDevice";

export const getPairing = () => invoke<HostedDeviceReview | null>("get_hosted_device");
export type HostedAdminView = { id: string; origin: string; account_move?: true };
export type HostedAdminState = HostedOwnerState | { kind: "prompting" | "sign-in" };
export type HostedAdminBounds = { x: number; y: number; width: number; height: number };
export type HostedAdminAppearance = { theme: "dark" | "light"; locale: string; sidebarCollapsed: boolean };
export const openHostedAdmin = (id: string, address: string, appearance: HostedAdminAppearance, promptPasskey: boolean) =>
  invoke<HostedAdminView>("open_hosted_admin", { id, address, appearance, promptPasskey });
export const closeHostedAdmin = (id: string) => invoke<void>("close_hosted_admin", { id });
export const placeHostedAdmin = (id: string, revision: number, bounds: HostedAdminBounds | null) =>
  invoke<void>("place_hosted_admin", { id, revision, bounds });
export const setHostedAdminAppearance = (id: string, revision: number, appearance: HostedAdminAppearance) =>
  invoke<void>("set_hosted_admin_appearance", { id, revision, appearance });
export const navigateHostedAdmin = (id: string, section: HostedOwnerSection) => invoke<void>("navigate_hosted_admin", { id, section });
export const onHostedAdminState = (receive: (id: string, state: HostedAdminState) => void) =>
  listen<[string, HostedAdminState]>("relay-hosted-admin-state", ({ payload }) => receive(...payload));
export const onHostedAdminOrigin = (receive: (view: HostedAdminView) => void) =>
  listen<HostedAdminView>("relay-hosted-admin-origin", ({ payload }) => receive(payload));
export const forgetPairing = (invitation: string) => invoke<void>("forget_hosted_device", { invitation });
export const readConnections = (invitation: string, after?: string) =>
  invoke<HostedDevicePage>("read_hosted_connections", { invitation, after: after ?? null });
export const preparePoolChange = (invitation: string, change: HostedPoolChange) =>
  invoke<HostedPoolReview>("prepare_hosted_pool_change", { invitation, change });
export const readAccess = (invitation: string) =>
  invoke<HostedDeviceRead<HostedReadScope[]> | null>("read_hosted_access", { invitation });
export const readOverview = (invitation: string, hours: HostedHours) =>
  invoke<HostedDeviceRead<HostedOverview>>("read_hosted_overview", { invitation, hours });
export const readUsage = (invitation: string, filter: HostedUsageFilter) =>
  invoke<HostedDeviceRead<HostedUsage>>("read_hosted_usage", { invitation, filter });
export const listCopySources = (invitation: string) =>
  invoke<{ id: string; label: string }[]>("list_hosted_copy_sources", { invitation });
export const getCopyReview = (invitation: string) =>
  invoke<HostedCopyReview | null>("get_hosted_copy", { invitation });
export const saveCopyReview = (invitation: string, operations: string[]) =>
  invoke<void>("save_hosted_copy_review", { invitation, operations });
export const prepareCopy = (invitation: string, sourceIds: string[]) =>
  invoke<HostedCopyPreparation>("prepare_hosted_copy", { invitation, sourceIds });
export const checkCopy = (invitation: string, operationId: string) =>
  invoke<HostedCopyState>("hosted_copy_status", { invitation, operationId });
export const confirmCopy = (invitation: string, operationId: string) =>
  invoke<HostedCopyState>("confirm_hosted_copy", { invitation, operationId });
export const clearCopy = (invitation: string, operationId: string) =>
  invoke<HostedCopyReview | null>("clear_hosted_copy", { invitation, operationId });
