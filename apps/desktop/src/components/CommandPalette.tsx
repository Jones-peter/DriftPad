import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { Mascot } from "./ui/Mascot";
import { SearchIcon } from "./ui/Icons";

/**
 * Ctrl+K / Cmd+K command palette: fuzzy-searchable list of app
 * actions (navigation, session control, per-device connect /
 * disconnect). Purely presentational — App builds the action list
 * from live state and owns what each action does.
 */
export interface PaletteAction {
  id: string;
  title: string;
  /** Right-aligned secondary text (shortcut, state, address...). */
  hint?: string;
  /** Extra search terms that are not shown. */
  keywords?: string;
  icon?: ReactNode;
  /** Shown dimmed and not runnable (busy / already connected). */
  disabled?: boolean;
  run: () => void;
}

interface SubsequenceMatch {
  score: number;
  /** Matched character positions in the searched text. */
  indices: number[];
}

/**
 * Greedy subsequence match of `term` in `text` (both already
 * lower-cased). Consecutive and word-start hits score higher, gaps
 * and a late first hit score lower; null when `term` is not a
 * subsequence at all.
 */
function matchSubsequence(term: string, text: string): SubsequenceMatch | null {
  const indices: number[] = [];
  let score = 0;
  let from = 0;
  for (const ch of term) {
    const at = text.indexOf(ch, from);
    if (at === -1) return null;
    const prev = indices[indices.length - 1];
    if (prev !== undefined && at === prev + 1) score += 6;
    if (at === 0 || /[\s\-_/]/.test(text[at - 1] ?? "")) score += 5;
    if (prev !== undefined) score -= Math.min(4, at - prev - 1);
    indices.push(at);
    from = at + 1;
  }
  const first = indices[0] ?? 0;
  score += 20 - Math.min(12, first);
  return { score, indices };
}

export interface RankedPaletteAction {
  action: PaletteAction;
  /** Title positions matched by the query, for highlighting. */
  highlight: ReadonlySet<number>;
}

/**
 * Filters and ranks actions for `query`. Every whitespace-separated
 * term must subsequence-match the title (weighted double) or the
 * hint/keywords. An empty query keeps the caller's order. Disabled
 * actions still match (so "busy" devices are findable) but rank
 * below runnable ones with the same score.
 */
export function filterPaletteActions(
  actions: PaletteAction[],
  query: string,
): RankedPaletteAction[] {
  const terms = query.trim().toLowerCase().split(/\s+/).filter(Boolean);
  if (terms.length === 0) {
    return actions.map((action) => ({ action, highlight: new Set<number>() }));
  }
  const ranked: Array<RankedPaletteAction & { score: number; order: number }> = [];
  actions.forEach((action, order) => {
    const title = action.title.toLowerCase();
    const extra = `${action.hint ?? ""} ${action.keywords ?? ""}`.toLowerCase();
    const highlight = new Set<number>();
    let score = 0;
    for (const term of terms) {
      const inTitle = matchSubsequence(term, title);
      if (inTitle) {
        score += inTitle.score * 2;
        inTitle.indices.forEach((i) => highlight.add(i));
        continue;
      }
      const inExtra = matchSubsequence(term, extra);
      if (!inExtra) return;
      score += inExtra.score;
    }
    if (action.disabled) score -= 8;
    ranked.push({ action, highlight, score, order });
  });
  ranked.sort((a, b) => b.score - a.score || a.order - b.order);
  return ranked.map(({ action, highlight }) => ({ action, highlight }));
}

/** Title with the fuzzy-matched characters emphasised. */
function HighlightedTitle({
  title,
  highlight,
}: {
  title: string;
  highlight: ReadonlySet<number>;
}) {
  if (highlight.size === 0) return <>{title}</>;
  return (
    <>
      {[...title].map((ch, i) =>
        highlight.has(i) ? (
          <mark key={i} className="dp-palette-mark">
            {ch}
          </mark>
        ) : (
          <span key={i}>{ch}</span>
        ),
      )}
    </>
  );
}

interface CommandPaletteProps {
  open: boolean;
  actions: PaletteAction[];
  onClose: () => void;
}

export function CommandPalette({ open, actions, onClose }: CommandPaletteProps) {
  const [query, setQuery] = useState("");
  const [active, setActive] = useState(0);
  const inputRef = useRef<HTMLInputElement>(null);
  const listRef = useRef<HTMLDivElement>(null);

  const results = useMemo(() => filterPaletteActions(actions, query), [actions, query]);

  // Fresh search each time the palette opens, focus in the input.
  useEffect(() => {
    if (!open) return;
    setQuery("");
    setActive(0);
    inputRef.current?.focus();
  }, [open]);

  // Keep the active row in range and visible as results change.
  useEffect(() => {
    setActive((prev) => Math.min(prev, Math.max(0, results.length - 1)));
  }, [results.length]);
  useEffect(() => {
    listRef.current
      ?.querySelector('[data-active="true"]')
      ?.scrollIntoView({ block: "nearest" });
  }, [active, results]);

  if (!open) return null;

  const runAt = (index: number) => {
    const item = results[index];
    if (!item || item.action.disabled) return;
    onClose();
    item.action.run();
  };

  /** Moves the active row by `step`, skipping disabled actions. */
  const move = (step: 1 | -1) => {
    if (results.length === 0) return;
    let next = active;
    for (let i = 0; i < results.length; i++) {
      next = (next + step + results.length) % results.length;
      if (!results[next]?.action.disabled) break;
    }
    setActive(next);
  };

  return (
    <div
      className="dp-palette-backdrop"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div className="dp-palette" role="dialog" aria-modal="true" aria-label="Command palette">
        <div className="dp-palette-search">
          <SearchIcon size={15} />
          <input
            ref={inputRef}
            type="text"
            role="combobox"
            aria-expanded="true"
            aria-controls="dp-palette-list"
            aria-activedescendant={
              results[active] ? `dp-palette-item-${results[active].action.id}` : undefined
            }
            placeholder="Type a command or device name…"
            aria-label="Search commands"
            value={query}
            onChange={(e) => {
              setQuery(e.target.value);
              setActive(0);
            }}
            onKeyDown={(e) => {
              if (e.key === "ArrowDown") {
                e.preventDefault();
                move(1);
              } else if (e.key === "ArrowUp") {
                e.preventDefault();
                move(-1);
              } else if (e.key === "Enter") {
                e.preventDefault();
                runAt(active);
              } else if (e.key === "Escape") {
                e.preventDefault();
                onClose();
              }
            }}
          />
          <kbd className="dp-kbd">Esc</kbd>
        </div>

        <div className="dp-palette-list" id="dp-palette-list" role="listbox" ref={listRef}>
          {results.length === 0 ? (
            <div className="dp-palette-empty">
              <Mascot pose="searching" size={52} />
              <p>No matches for “{query.trim()}”</p>
              <span>Try “connect”, “share” or a device name.</span>
            </div>
          ) : (
            results.map(({ action, highlight }, index) => (
              <button
                key={action.id}
                id={`dp-palette-item-${action.id}`}
                type="button"
                role="option"
                aria-selected={index === active}
                aria-disabled={action.disabled || undefined}
                data-active={index === active ? "true" : undefined}
                className={`dp-palette-item${index === active ? " dp-palette-item--active" : ""}${
                  action.disabled ? " dp-palette-item--disabled" : ""
                }`}
                onMouseEnter={() => setActive(index)}
                onClick={() => runAt(index)}
              >
                {action.icon && (
                  <span className="dp-palette-item-icon" aria-hidden="true">
                    {action.icon}
                  </span>
                )}
                <span className="dp-palette-item-title">
                  <HighlightedTitle title={action.title} highlight={highlight} />
                </span>
                {action.hint && <span className="dp-palette-item-hint">{action.hint}</span>}
              </button>
            ))
          )}
        </div>

        <div className="dp-palette-footer">
          <Mascot pose="idle" size={26} />
          <span>
            <kbd className="dp-kbd">↑</kbd>
            <kbd className="dp-kbd">↓</kbd> navigate
          </span>
          <span>
            <kbd className="dp-kbd">Enter</kbd> select
          </span>
          <span>
            <kbd className="dp-kbd">Esc</kbd> close
          </span>
        </div>
      </div>
    </div>
  );
}
