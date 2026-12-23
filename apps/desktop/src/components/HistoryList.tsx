// Local dictation history: newest first, with Copy (`copy_text`, since the
// webview has no clipboard permission), Delete and Clear all, plus the
// `history.enabled` toggle. Loads when the tab opens; Refresh picks up new
// dictations.

import { useCallback, useEffect, useState } from "react";
import {
  clearHistory,
  copyText,
  deleteHistoryEntry,
  errorMessage,
  getHistory,
  type HistoryEntry,
  type InsertOutcome,
} from "../api";

interface Props {
  /** `history.enabled`. */
  enabled: boolean;
  onEnabledChange: (enabled: boolean) => void;
}

function outcomeText(outcome: InsertOutcome): string {
  switch (outcome.kind) {
    case "pasted":
      return "Pasted";
    case "typed":
      return "Typed";
    case "copiedOnly":
      return `Copied only (${outcome.reason})`;
  }
}

export default function HistoryList({ enabled, onEnabledChange }: Props) {
  /** `null` until the first load finishes. */
  const [entries, setEntries] = useState<HistoryEntry[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [confirmClear, setConfirmClear] = useState(false);

  const refresh = useCallback(async () => {
    try {
      setEntries(await getHistory());
      setError(null);
    } catch (err) {
      setError(errorMessage(err));
    }
  }, []);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  const run = async (action: () => Promise<void>) => {
    setError(null);
    setNotice(null);
    try {
      await action();
    } catch (err) {
      setError(errorMessage(err));
    }
  };

  const copy = (entry: HistoryEntry) =>
    run(async () => {
      await copyText(entry.text);
      setNotice("Copied to the clipboard.");
    });

  const remove = (entry: HistoryEntry) =>
    run(async () => {
      // `false` means it was already gone; drop it either way.
      await deleteHistoryEntry(entry.id);
      setEntries((list) => list && list.filter((e) => e.id !== entry.id));
    });

  const clear = () =>
    run(async () => {
      setConfirmClear(false);
      await clearHistory();
      setEntries([]);
    });

  return (
    <div className="history">
      <label className="checkbox">
        <input
          type="checkbox"
          checked={enabled}
          onChange={(event) => onEnabledChange(event.target.checked)}
        />{" "}
        Save dictation history on this computer
      </label>
      {!enabled && (
        <p className="hint">
          New dictations aren't saved. Entries already saved stay until you delete them.
        </p>
      )}
      <p>
        <button type="button" onClick={() => void refresh()}>
          Refresh
        </button>{" "}
        {confirmClear ? (
          <>
            Delete every entry?{" "}
            <button type="button" onClick={() => void clear()}>
              Delete all
            </button>{" "}
            <button type="button" onClick={() => setConfirmClear(false)}>
              Cancel
            </button>
          </>
        ) : (
          <button
            type="button"
            onClick={() => setConfirmClear(true)}
            disabled={!entries || entries.length === 0}
          >
            Clear all
          </button>
        )}
      </p>
      {notice && <p role="status">{notice}</p>}
      {error && (
        <p role="alert" className="error">
          {error}
        </p>
      )}
      {!entries ? (
        !error && <p>Loading history…</p>
      ) : entries.length === 0 ? (
        <p>No dictations yet.</p>
      ) : (
        <ul aria-label="History">
          {entries.map((entry) => {
            const when = new Date(entry.timestamp).toLocaleString();
            return (
              <li key={entry.id} aria-label={`Dictation from ${when}`}>
                <p className="history-text">{entry.text}</p>
                <p className="hint">
                  <time dateTime={new Date(entry.timestamp).toISOString()}>{when}</time> ·{" "}
                  {entry.engine === "cloud" ? "Cloud" : "Local"} ·{" "}
                  {(entry.durationMs / 1000).toFixed(1)} s · {outcomeText(entry.outcome)}
                </p>
                <button type="button" onClick={() => void copy(entry)}>
                  Copy
                </button>{" "}
                <button type="button" onClick={() => void remove(entry)}>
                  Delete
                </button>
              </li>
            );
          })}
        </ul>
      )}
    </div>
  );
}
