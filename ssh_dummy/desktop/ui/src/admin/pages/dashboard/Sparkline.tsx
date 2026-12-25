import { dashboardText as t } from "./dashboardText";

export function Sparkline({ points, label, width = 120, height = 32 }: {
  points: number[]; label: string; width?: number; height?: number;
}) {
  if (points.length === 0) {
    return <span className="admin-sparkline-empty" aria-label={label}>{t.noSamples}</span>;
  }
  const min = Math.min(...points);
  const max = Math.max(...points);
  const span = max - min || 1;
  const pad = 3;
  const innerW = Math.max(1, width - pad * 2);
  const innerH = Math.max(1, height - pad * 2);
  const coords = points.map((value, idx) => {
    const x = points.length === 1 ? width / 2 : pad + (idx / (points.length - 1)) * innerW;
    const y = pad + innerH - ((value - min) / span) * innerH;
    return `${x.toFixed(1)},${y.toFixed(1)}`;
  });
  const latest = points[points.length - 1];
  return <svg className="admin-sparkline" role="img" aria-label={`${label}: ${latest}`}
    width={width} height={height} viewBox={`0 0 ${width} ${height}`}>
    {points.length === 1
      ? <circle cx={width / 2} cy={height / 2} r={2.5} fill="currentColor" />
      : <polyline fill="none" stroke="currentColor" strokeWidth="1.75" points={coords.join(" ")} />}
  </svg>;
}
