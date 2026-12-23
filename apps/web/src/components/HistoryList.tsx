// Past dictations, newest first, with copy and delete.

import type { HistoryEntry } from "../storage";

export interface HistoryListProps {
  entries: readonly HistoryEntry[];
  enabled: boolean;
  onCopy: (text: string) => void;
  onDelete: (id: string) => void;
  onClear: () => void;
}

const timeFormat = new Intl.DateTimeFormat(undefined, { dateStyle: "short", timeStyle: "medium" });

export function HistoryList({ entries, enabled, onCopy, onDelete, onClear }: HistoryListProps) {
  return (
    <section className="history" aria-labelledby="history-heading">
      <h2 id="history-heading">History</h2>
      {!enabled && <p>History is off. Turn it on in Settings to keep past dictations.</p>}
      {entries.length === 0 ? (
        enabled && <p>No dictations yet.</p>
      ) : (
        <>
          <ol aria-label="History entries" className="history__list">
            {entries.map((entry) => (
              <li key={entry.id} className="history__entry">
                <time dateTime={new Date(entry.timestamp).toISOString()}>
                  {timeFormat.format(entry.timestamp)}
                </time>
                <p className="history__text">{entry.text}</p>
                {entry.outcome.kind === "copiedOnly" && (
                  <p className="history__note">Not inserted: {entry.outcome.reason}</p>
                )}
                <button type="button" onClick={() => onCopy(entry.text)}>
                  Copy
                </button>
                <button type="button" onClick={() => onDelete(entry.id)} aria-label="Delete entry">
                  Delete
                </button>
              </li>
            ))}
          </ol>
          <button type="button" onClick={() => window.confirm("Delete all history?") && onClear()}>
            Clear history
          </button>
        </>
      )}
    </section>
  );
}
