// NextEDA 标志「差分对」（design/logo/mark.svg）：两条平行走线一起按 45° 拐一次弯，间距处处相等。
// 上线跟文字色（currentColor），下线用沉金（--color-accent），亮暗主题不用两份。
// 20 px 及以下用 16 网格重画的版本（线更粗、拐点对齐像素），不是把 24 网格直接缩小。
// 旁边总有字标，所以对读屏隐藏。
const GRID_24 = {
  viewBox: "0 0 24 24",
  strokeWidth: 1.9,
  ink: "M2.5 12.5H10l5-5h6.5",
  accent: "M2.5 16.5h9.16l5-5h4.84",
};
const GRID_16 = {
  viewBox: "0 0 16 16",
  strokeWidth: 1.7,
  ink: "M1.6 8.6h4.9l3.5-3.5h4.4",
  accent: "M1.6 12.1h6.35l3.5-3.5h2.95",
};

export function BrandMark({ size }: { size: number }) {
  const g = size <= 20 ? GRID_16 : GRID_24;
  return (
    <svg
      aria-hidden="true"
      viewBox={g.viewBox}
      width={size}
      height={size}
      fill="none"
      strokeWidth={g.strokeWidth}
      strokeLinecap="round"
      strokeLinejoin="round"
    >
      <path d={g.ink} stroke="currentColor" />
      <path d={g.accent} stroke="var(--color-accent)" />
    </svg>
  );
}
