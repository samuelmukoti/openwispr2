import { act, createRef } from "react";
import { fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { Editor, type EditorHandle, insertAtCaret } from "./components/Editor";

describe("insertAtCaret", () => {
  it("inserts at the start", () => {
    expect(insertAtCaret("world", 0, 0, "Hello")).toEqual({ value: "Hello world", caret: 6 });
  });

  it("inserts in the middle", () => {
    expect(insertAtCaret("Hello world", 6, 6, "big")).toEqual({ value: "Hello big world", caret: 10 });
  });

  it("inserts at the end", () => {
    expect(insertAtCaret("Hello ", 6, 6, "world.")).toEqual({ value: "Hello world. ", caret: 13 });
  });

  it("inserts into an empty value", () => {
    expect(insertAtCaret("", 0, 0, "Hi.")).toEqual({ value: "Hi. ", caret: 4 });
  });

  it("replaces a selection", () => {
    // "cruel " selected
    expect(insertAtCaret("Hello cruel world", 6, 12, "kind")).toEqual({
      value: "Hello kind world",
      caret: 11,
    });
  });

  it("accepts a backwards selection and clamps out-of-range offsets", () => {
    expect(insertAtCaret("abc", 3, 1, "X")).toEqual({ value: "aX ", caret: 3 });
    expect(insertAtCaret("abc", -5, 99, "X")).toEqual({ value: "X ", caret: 2 });
  });

  it("leaves the value unchanged for empty text", () => {
    expect(insertAtCaret("abc", 1, 2, "")).toEqual({ value: "abc", caret: 2 });
  });
});

describe("Editor", () => {
  function setup(initial: string) {
    const ref = createRef<EditorHandle>();
    const onChange = vi.fn();
    const { rerender } = render(<Editor ref={ref} value={initial} onChange={onChange} />);
    const textarea = screen.getByRole("textbox", { name: "Editor" }) as HTMLTextAreaElement;
    return { ref, onChange, rerender, textarea };
  }

  it("inserts over the textarea's selection and moves the caret after the trailing space", () => {
    const { ref, onChange, rerender, textarea } = setup("Hello cruel world");
    textarea.setSelectionRange(6, 12);
    textarea.blur(); // the selection survives losing focus to the record button

    act(() => ref.current!.insertAtCaret("kind"));
    expect(onChange).toHaveBeenCalledWith("Hello kind world");

    rerender(<Editor ref={ref} value="Hello kind world" onChange={onChange} />);
    expect(textarea.value).toBe("Hello kind world");
    expect(textarea.selectionStart).toBe(11);
    expect(textarea.selectionEnd).toBe(11);
    expect(document.activeElement).toBe(textarea);
  });

  it("reports typed edits", () => {
    const { onChange, textarea } = setup("");
    fireEvent.change(textarea, { target: { value: "typed" } });
    expect(onChange).toHaveBeenCalledWith("typed");
  });
});
