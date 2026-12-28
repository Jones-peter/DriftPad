import { useRef, type KeyboardEvent, type ReactNode } from "react";

export interface SegmentedOption<T extends string> {
  value: T;
  label: string;
  icon?: ReactNode;
}

interface SegmentedControlProps<T extends string> {
  options: SegmentedOption<T>[];
  value: T;
  onChange: (next: T) => void;
  ariaLabel: string;
  /** When set, tabs get ids/aria-controls for `${idPrefix}-panel-<value>`. */
  idPrefix?: string;
}

/**
 * Tab-style segmented control with the WAI-ARIA tabs keyboard model:
 * only the selected tab is tabbable, Left/Right/Home/End move and
 * select.
 */
export function SegmentedControl<T extends string>({
  options,
  value,
  onChange,
  ariaLabel,
  idPrefix,
}: SegmentedControlProps<T>) {
  const tabRefs = useRef<Array<HTMLButtonElement | null>>([]);

  const onKeyDown = (event: KeyboardEvent, index: number) => {
    let next: number | null = null;
    if (event.key === "ArrowRight") next = (index + 1) % options.length;
    else if (event.key === "ArrowLeft")
      next = (index - 1 + options.length) % options.length;
    else if (event.key === "Home") next = 0;
    else if (event.key === "End") next = options.length - 1;
    if (next === null) return;
    event.preventDefault();
    const option = options[next];
    if (!option) return;
    onChange(option.value);
    tabRefs.current[next]?.focus();
  };

  return (
    <div className="dp-segmented" role="tablist" aria-label={ariaLabel}>
      {options.map((opt, index) => (
        <button
          key={opt.value}
          ref={(el) => {
            tabRefs.current[index] = el;
          }}
          type="button"
          role="tab"
          id={idPrefix ? `${idPrefix}-tab-${opt.value}` : undefined}
          aria-controls={idPrefix ? `${idPrefix}-panel-${opt.value}` : undefined}
          className="dp-segmented-item"
          aria-selected={value === opt.value}
          tabIndex={value === opt.value ? 0 : -1}
          onClick={() => onChange(opt.value)}
          onKeyDown={(event) => onKeyDown(event, index)}
        >
          {opt.icon}
          <span>{opt.label}</span>
        </button>
      ))}
    </div>
  );
}
