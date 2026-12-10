// NextEDA 标志（design/logo/mark.svg）：空心焊盘出发、只拐 135° 的走线、实心焊盘结束。
// 墨跟文字色走，焊盘用强调色，亮暗主题不用两份。旁边总有字标，所以对读屏隐藏。
export function BrandMark({ size }: { size: number }) {
  return (
    <svg aria-hidden="true" viewBox="0 0 24 24" width={size} height={size}>
      <path
        d="M6.7 14.7 9 17h2l8-8"
        fill="none"
        stroke="currentColor"
        strokeWidth="2.4"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
      <circle cx="5" cy="13" r="2.4" fill="none" stroke="currentColor" strokeWidth="1.8" />
      <circle cx="19" cy="9" r="3" fill="var(--color-primary)" />
    </svg>
  );
}
