export function hostedErrorKey(cause: unknown) {
  switch (cause) {
    case "copy_review_pending": return "hostedCopy.pending";
    case "device_not_authorized": return "hosted.denied";
    case "device_access_expired": return "hosted.expired";
    case "device_storage_unavailable": return "hosted.storage";
    case "device_invitation_mismatch": return "hosted.invitationMismatch";
    case "invalid_device_invitation": return "hosted.invalid";
    case "invalid_device_filter": return "hosted.filterExpired";
    case "desktop_pool_changed": return "hostedPool.changed";
    default: return "hosted.unavailable";
  }
}

export function hostedAdminError(cause: unknown) {
  switch (cause) {
    case "invalid_hosted_address": return { label: "hosted.invalidAddress", hint: "hosted.addressHint" } as const;
    case "hosted_config_unrecognized": return { label: "hosted.notHosted", hint: "hosted.addressHint" } as const;
    case "device_server_unavailable": return { label: "hosted.serverUnavailable", hint: "hosted.reconnectHint" } as const;
    case "hosted_admin_tls_untrusted": return { label: "hosted.adminTlsUntrusted" } as const;
    case "hosted_admin_sign_in_failed": return { label: "hosted.signInFailed" } as const;
    case "hosted_admin_passkey_unsupported": return { label: "hosted.passkeyUnavailable" } as const;
    default: return { label: "hosted.adminWindowUnavailable" } as const;
  }
}
