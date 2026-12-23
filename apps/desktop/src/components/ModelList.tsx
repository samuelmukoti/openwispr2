// Local Whisper model manager: lists the manifest models with their installed
// state, downloads (with `model://progress`), deletes, and selects the model
// used for local transcription. Prompts for `base.en` when nothing is installed.

import { useCallback, useEffect, useState } from "react";
import {
  deleteModel,
  downloadModel,
  errorMessage,
  listModels,
  onModelProgress,
  type ModelDto,
  type ModelProgress,
} from "../api";

/** The model offered on first run (desktop default). */
export const FIRST_RUN_MODEL = "base.en";

export interface ModelsState {
  /** `null` until the first load finishes. */
  models: ModelDto[] | null;
  progress: Record<string, ModelProgress>;
  /** Per-model errors, plus `""` for a list load failure. */
  errors: Record<string, string>;
  download: (id: string) => Promise<void>;
  remove: (id: string) => Promise<void>;
}

/** Model list state shared by the Transcription tab. */
export function useModels(): ModelsState {
  const [models, setModels] = useState<ModelDto[] | null>(null);
  const [progress, setProgress] = useState<Record<string, ModelProgress>>({});
  const [errors, setErrors] = useState<Record<string, string>>({});

  const setError = (id: string, message: string | null) =>
    setErrors(({ [id]: _old, ...rest }) => (message === null ? rest : { ...rest, [id]: message }));

  const replace = (dto: ModelDto) =>
    setModels((list) => list && list.map((model) => (model.id === dto.id ? dto : model)));

  const refresh = useCallback(async () => {
    try {
      setModels(await listModels());
      setError("", null);
    } catch (err) {
      setError("", errorMessage(err));
    }
  }, []);

  useEffect(() => {
    void refresh();
    let unlisten: (() => void) | undefined;
    let active = true;
    onModelProgress((update) => setProgress((all) => ({ ...all, [update.id]: update })))
      .then((fn) => {
        if (active) unlisten = fn;
        else fn();
      })
      .catch((err: unknown) => setError("", errorMessage(err)));
    return () => {
      active = false;
      unlisten?.();
    };
  }, [refresh]);

  const download = async (id: string) => {
    setError(id, null);
    setModels((list) => list && list.map((m) => (m.id === id ? { ...m, downloading: true } : m)));
    try {
      replace(await downloadModel(id));
    } catch (err) {
      // A failed or corrupted download is deleted by the backend.
      setError(id, errorMessage(err));
      await refresh();
    } finally {
      setProgress(({ [id]: _done, ...rest }) => rest);
    }
  };

  const remove = async (id: string) => {
    setError(id, null);
    try {
      replace(await deleteModel(id));
    } catch (err) {
      setError(id, errorMessage(err));
    }
  };

  return { models, progress, errors, download, remove };
}

export function formatSize(bytes: number): string {
  return bytes >= 1e9 ? `${(bytes / 1e9).toFixed(1)} GB` : `${Math.round(bytes / 1e6)} MB`;
}

function ProgressBar({ id, progress }: { id: string; progress: ModelProgress | undefined }) {
  const percent =
    progress && progress.total > 0 ? Math.floor((progress.downloaded / progress.total) * 100) : 0;
  return (
    <span className="progress">
      <progress
        aria-label={`Downloading ${id}`}
        value={progress?.downloaded ?? 0}
        max={progress?.total || 1}
      />{" "}
      {percent}%
    </span>
  );
}

interface Props {
  state: ModelsState;
  /** `stt.localModel`. */
  selectedId: string;
  onSelect: (id: string) => void;
}

export default function ModelList({ state, selectedId, onSelect }: Props) {
  const { models, progress, errors, download, remove } = state;
  const listError = errors[""];

  if (!models) {
    return listError ? <p role="alert">{listError}</p> : <p>Loading models…</p>;
  }

  const sorted = [...models].sort(
    (a, b) => Number(b.recommended) - Number(a.recommended) || a.sizeBytes - b.sizeBytes,
  );
  const firstRun = models.find((model) => model.id === FIRST_RUN_MODEL);
  const noneInstalled = !models.some((model) => model.installed);

  return (
    <div className="model-list">
      {listError && <p role="alert">{listError}</p>}
      {noneInstalled && firstRun && (
        <div className="first-run" role="region" aria-label="Download a model">
          <p>
            No speech model is installed yet. Download <strong>{firstRun.id}</strong> (
            {formatSize(firstRun.sizeBytes)}) to dictate offline.
          </p>
          {firstRun.downloading ? (
            <ProgressBar id={firstRun.id} progress={progress[firstRun.id]} />
          ) : (
            <button type="button" onClick={() => void download(firstRun.id)}>
              Download {firstRun.id}
            </button>
          )}
        </div>
      )}
      <ul aria-label="Models">
        {sorted.map((model) => {
          const selected = model.id === selectedId;
          const error = errors[model.id];
          return (
            <li key={model.id} aria-label={model.id}>
              <strong>{model.id}</strong> {formatSize(model.sizeBytes)} ·{" "}
              {model.englishOnly ? "English only" : "Multilingual"}
              {model.recommended && " · Recommended"} ·{" "}
              {model.installed ? "Installed" : "Not installed"}
              {selected && " · In use"}{" "}
              {model.downloading ? (
                <ProgressBar id={model.id} progress={progress[model.id]} />
              ) : model.installed ? (
                <>
                  {!selected && (
                    <button type="button" onClick={() => onSelect(model.id)}>
                      Use
                    </button>
                  )}
                  <button
                    type="button"
                    aria-label={`Delete ${model.id}`}
                    onClick={() => void remove(model.id)}
                  >
                    Delete
                  </button>
                </>
              ) : (
                <button
                  type="button"
                  aria-label={`Download ${model.id}`}
                  onClick={() => void download(model.id)}
                >
                  Download
                </button>
              )}
              {selected && !model.installed && !model.downloading && (
                <span className="warning"> The selected model isn't downloaded yet.</span>
              )}
              {error && (
                <p role="alert" className="error">
                  {error}
                </p>
              )}
            </li>
          );
        })}
      </ul>
    </div>
  );
}
