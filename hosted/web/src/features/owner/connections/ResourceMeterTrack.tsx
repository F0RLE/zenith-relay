export function ResourceMeterTrack({ label, percent, text }: {
  label: string; percent: number | null; text: string;
}) {
  return <div className="owner-quota-track" role="meter" aria-label={label} aria-valuemin={0} aria-valuemax={100}
    aria-valuenow={percent ?? undefined} aria-valuetext={text}>
    {percent != null && <span style={{ width: `${percent}%` }} />}
  </div>;
}
