import type { ReactNode } from "react";

/** The caller supplies a redacted endpoint or null, never the original proxy URL. */
export function proxyCardIdentity(name: string, endpoint: string | null, detailClass: string) {
  return {
    heading: endpoint && name === endpoint ? <ProxyCardAddress endpoint={endpoint} /> : null,
    detail: endpoint && name !== endpoint ? <span className={detailClass} data-relay-tooltip={endpoint}
      data-relay-tooltip-press="" tabIndex={0}><ProxyCardAddress endpoint={endpoint} inline /></span> : null,
  };
}

/** Render an already redacted endpoint. Keep the port visible even for a long DNS name. */
export function ProxyCardAddress({ endpoint, inline = false }: { endpoint: string; inline?: boolean }) {
  const parts = /^([a-z][a-z0-9+.-]*):\/\/(\[[^\]]+\]|[^:/@]+)(:\d+)$/i.exec(endpoint);
  if (!parts) return endpoint;
  const [, scheme, host, port] = parts;
  return <span className="proxy-address" data-inline={inline || undefined} dir="ltr">
    <span className="proxy-address-scheme">{scheme}<span>://</span></span>
    <span className="proxy-address-host">{host}</span>
    <span className="proxy-address-port">{port}</span>
  </span>;
}

type Counter = { icon: ReactNode; count: string; tooltip: string; ariaLabel?: string; descriptionId?: string };

function ProxyCounter({ counter, className }: { counter: Counter; className?: string }) {
  const { count, tooltip, ariaLabel, descriptionId, icon } = counter;
  return <span className={className} data-relay-tooltip={tooltip} data-relay-tooltip-press="" tabIndex={0} aria-label={ariaLabel}>
    {icon}
    {ariaLabel ? count : <><span aria-hidden>{count}</span><span className="sr-only" id={descriptionId}>{tooltip}</span></>}
  </span>;
}

export function ProxyCardDetails({ location, latency, speed, accounts, common, sources }: {
  location: ReactNode; latency: ReactNode; speed: ReactNode; accounts: Counter;
  common?: ReactNode; sources?: Counter | undefined;
}) {
  return <div className="proxy-card-details">
    {location}{latency}{speed}
    <ProxyCounter counter={accounts} className="proxy-card-accounts" />
    {(common || sources) && <span className="proxy-card-uses">
      {common}
      {sources && <ProxyCounter counter={sources} />}
    </span>}
  </div>;
}
