import styles from "./Composer.module.css";

/** 分段条：一排互斥的选项，底下的滑块滑到选中的那个 */
export function Seg<T>({
  label,
  options,
  value,
  onPick,
}: {
  label: string;
  options: { value: T; label: string }[];
  value: T;
  onPick: (value: T) => void;
}) {
  const at = options.findIndex((o) => o.value === value);
  return (
    <fieldset
      className={styles.seg}
      aria-label={label}
      style={{ "--n": options.length, "--at": at } as React.CSSProperties}
    >
      {at >= 0 && <i aria-hidden="true" />}
      {options.map((o) => (
        <button key={o.label} type="button" aria-pressed={o.value === value} onClick={() => onPick(o.value)}>
          {o.label}
        </button>
      ))}
    </fieldset>
  );
}
