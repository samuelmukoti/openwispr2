// In-page `<textarea>` editor. Dictated text replaces the current selection
// (or goes in at the caret) followed by a trailing space, and the caret ends
// up after that space, ready for the next dictation.

import { type Ref, useImperativeHandle, useLayoutEffect, useRef } from "react";

export interface CaretInsertion {
  value: string;
  /** Caret offset after the inserted text and its trailing space. */
  caret: number;
}

/**
 * Inserts `text` plus a trailing space into `value`, replacing the
 * `selectionStart`..`selectionEnd` range. Offsets are clamped to the value
 * and may be given in either order. Empty `text` leaves `value` unchanged.
 */
export function insertAtCaret(
  value: string,
  selectionStart: number,
  selectionEnd: number,
  text: string,
): CaretInsertion {
  const clamp = (n: number) => Math.min(Math.max(0, Math.trunc(n) || 0), value.length);
  const start = Math.min(clamp(selectionStart), clamp(selectionEnd));
  const end = Math.max(clamp(selectionStart), clamp(selectionEnd));
  if (text === "") return { value, caret: end };
  const inserted = `${text} `;
  return { value: value.slice(0, start) + inserted + value.slice(end), caret: start + inserted.length };
}

export interface EditorHandle {
  /** Inserts at the textarea's caret or over its selection, then focuses it. */
  insertAtCaret(text: string): void;
}

export interface EditorProps {
  value: string;
  onChange: (value: string) => void;
  ref?: Ref<EditorHandle>;
}

export function Editor({ value, onChange, ref }: EditorProps) {
  const textarea = useRef<HTMLTextAreaElement>(null);
  const pendingCaret = useRef<number | null>(null);

  useImperativeHandle(
    ref,
    () => ({
      insertAtCaret(text: string) {
        const el = textarea.current;
        // The selection survives blur (e.g. pressing the record button).
        const start = el?.selectionStart ?? value.length;
        const end = el?.selectionEnd ?? value.length;
        const next = insertAtCaret(value, start, end, text);
        pendingCaret.current = next.caret;
        onChange(next.value);
      },
    }),
    [value, onChange],
  );

  useLayoutEffect(() => {
    const el = textarea.current;
    const caret = pendingCaret.current;
    if (!el || caret === null) return;
    pendingCaret.current = null;
    el.focus();
    el.setSelectionRange(caret, caret);
  }, [value]);

  return (
    <textarea
      ref={textarea}
      className="editor"
      aria-label="Editor"
      rows={10}
      value={value}
      onChange={(event) => onChange(event.target.value)}
      placeholder="Dictated text appears here, at the cursor."
    />
  );
}
