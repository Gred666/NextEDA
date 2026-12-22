import styles from "./Home.module.css";

/** 一束走线（样稿 design/mockups/331-layout.html 的 `traces()`）：九根从左边进来、45° 拐上去、停在焊盘上，中间两根是沉金 */
const LINES = Array.from({ length: 9 }, (_, i) => {
  const y = 800 - i * 15;
  const bend = 1072 - i * 6.2;
  const rise = 236 + i * 4;
  const end = 1352 + ((i * 53) % 70);
  return {
    d: `M-400 ${y}H${bend}L${bend + rise} ${y - rise}H${end}`,
    cx: end + 5,
    cy: y - rise,
    lit: i === 3 || i === 4,
  };
});

export function Traces() {
  return (
    // 外层向右滑进来、里层反向滑回原位：只动 transform，看起来是从左到右画出来
    <div className={styles.traces} aria-hidden="true">
      <div className={styles.wipe}>
        <svg
          aria-hidden="true"
          viewBox="0 0 1440 860"
          preserveAspectRatio="xMaxYMax slice"
          fill="none"
          strokeWidth="1.6"
        >
          <g>
            {LINES.map((l) => (
              <g key={l.d} className={l.lit ? styles.lit : styles.dim}>
                <path d={l.d} />
                <circle cx={l.cx} cy={l.cy} r="4.5" />
              </g>
            ))}
          </g>
        </svg>
      </div>
    </div>
  );
}
