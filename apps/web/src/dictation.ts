// Transcript → inserted text, as in the desktop and Android pipelines (spec
// *Cleanup with timeout + guard + fallback*):
//
// - `raw`: artifacts, whitespace and dictionary replacements only.
// - `rules`: also filler removal and capitalization.
// - `llm`: the rules text goes to the server's cleanup. Its output is used
//   only if the client-side guard (`accept`) allows it, with replacements
//   applied again since the LLM may have re-spelled a phrase. Any failure or
//   rejection falls back to the rules text with a notice; it never blocks
//   insertion.

import {
  type CleanupMode,
  type DictionarySettings,
  accept,
  applyReplacements,
  postprocess,
} from "@openwispr/core-ts";
import { NeedsToken } from "./api";

export interface FinishOptions {
  mode: CleanupMode;
  dictionary: DictionarySettings;
  /** `POST /api/cleanup`; only called in `llm` mode. */
  cleanup: (text: string, vocabulary: readonly string[]) => Promise<string>;
}

export interface Finished {
  text: string;
  /** Set when LLM cleanup was skipped in favour of the rules text. */
  notice?: string;
}

export async function finishTranscript(raw: string, { mode, dictionary, cleanup }: FinishOptions): Promise<Finished> {
  const { replacements, vocabulary } = dictionary;
  if (mode === "raw") return { text: postprocess(raw, { removeFillers: false, replacements }) };

  const rulesText = postprocess(raw, { removeFillers: true, replacements });
  if (mode === "rules" || rulesText.trim() === "") return { text: rulesText };

  let output: string;
  try {
    output = await cleanup(rulesText, vocabulary);
  } catch (err) {
    const reason = err instanceof NeedsToken ? "the access token was rejected" : errorText(err);
    return { text: rulesText, notice: `LLM cleanup failed (${reason}); used the rules text.` };
  }
  if (!accept(rulesText, output)) {
    return { text: rulesText, notice: "LLM cleanup output was rejected; used the rules text." };
  }
  return { text: applyReplacements(output.trim(), replacements) };
}

function errorText(err: unknown): string {
  return err instanceof Error && err.message !== "" ? err.message.replace(/\.$/, "") : "unknown error";
}
