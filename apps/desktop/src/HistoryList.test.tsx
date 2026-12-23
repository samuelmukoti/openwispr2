import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import HistoryList from "./components/HistoryList";
import type { HistoryEntry } from "./api";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));

const invokeMock = vi.mocked(invoke);

const entry = (id: string, text: string, extra: Partial<HistoryEntry> = {}): HistoryEntry => ({
  id,
  timestamp: Date.UTC(2026, 11, 23, 9, 30),
  text,
  rawText: text.toLowerCase(),
  engine: "local",
  durationMs: 2400,
  outcome: { kind: "pasted" },
  ...extra,
});

type Handler = (args: Record<string, unknown>) => unknown;

/** Fake history file, newest first. */
let entries: HistoryEntry[];
let handlers: Record<string, Handler>;

function calls(command: string) {
  return invokeMock.mock.calls.filter(([cmd]) => cmd === command).map(([, args]) => args);
}

beforeEach(() => {
  entries = [
    entry("b", "Second dictation."),
    entry("a", "First dictation.", {
      engine: "cloud",
      outcome: { kind: "copiedOnly", reason: "the focused field is a password field" },
    }),
  ];
  handlers = {
    get_history: () => structuredClone(entries),
    copy_text: () => undefined,
    delete_history_entry: ({ id }) => {
      const before = entries.length;
      entries = entries.filter((e) => e.id !== id);
      return entries.length < before;
    },
    clear_history: () => {
      entries = [];
    },
  };
  invokeMock.mockReset();
  invokeMock.mockImplementation(async (command: string, args?: unknown) => {
    const handler = handlers[command];
    if (!handler) throw new Error(`unexpected command ${command}`);
    return handler((args ?? {}) as Record<string, unknown>);
  });
});

async function renderList(enabled = true) {
  const user = userEvent.setup();
  const onEnabledChange = vi.fn();
  render(<HistoryList enabled={enabled} onEnabledChange={onEnabledChange} />);
  await screen.findByRole("list", { name: "History" });
  return { user, onEnabledChange };
}

const item = (text: string) =>
  screen.getAllByRole("listitem").find((li) => li.textContent?.includes(text))!;

describe("HistoryList", () => {
  it("lists the entries newest first", async () => {
    await renderList();
    const items = screen.getAllByRole("listitem");
    expect(items).toHaveLength(2);
    expect(items[0]).toHaveTextContent("Second dictation.");
    expect(items[0]).toHaveTextContent("Local");
    expect(items[1]).toHaveTextContent("Cloud");
    expect(items[1]).toHaveTextContent("Copied only (the focused field is a password field)");
  });

  it("copies the final text with copy_text", async () => {
    const { user } = await renderList();
    await user.click(within(item("First dictation.")).getByRole("button", { name: "Copy" }));
    expect(calls("copy_text")).toEqual([{ text: "First dictation." }]);
    expect(await screen.findByRole("status")).toHaveTextContent("Copied");
  });

  it("deletes one entry with delete_history_entry", async () => {
    const { user } = await renderList();
    await user.click(within(item("Second dictation.")).getByRole("button", { name: "Delete" }));
    expect(calls("delete_history_entry")).toEqual([{ id: "b" }]);
    await waitFor(() => expect(screen.getAllByRole("listitem")).toHaveLength(1));
    expect(screen.queryByText("Second dictation.")).not.toBeInTheDocument();
    expect(screen.getByText("First dictation.")).toBeInTheDocument();
  });

  it("clears everything with clear_history after confirming", async () => {
    const { user } = await renderList();
    await user.click(screen.getByRole("button", { name: "Clear all" }));
    expect(calls("clear_history")).toHaveLength(0);
    await user.click(screen.getByRole("button", { name: "Cancel" }));
    expect(screen.getAllByRole("listitem")).toHaveLength(2);

    await user.click(screen.getByRole("button", { name: "Clear all" }));
    await user.click(screen.getByRole("button", { name: "Delete all" }));
    expect(calls("clear_history")).toHaveLength(1);
    expect(await screen.findByText("No dictations yet.")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Clear all" })).toBeDisabled();
  });

  it("reports a failed command and keeps the entries", async () => {
    handlers.delete_history_entry = () => {
      throw "Couldn't access the history file: permission denied";
    };
    const { user } = await renderList();
    await user.click(within(item("Second dictation.")).getByRole("button", { name: "Delete" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("permission denied");
    expect(screen.getAllByRole("listitem")).toHaveLength(2);
  });

  it("toggles history.enabled", async () => {
    const { user, onEnabledChange } = await renderList();
    const toggle = screen.getByRole("checkbox", { name: /Save dictation history/ });
    expect(toggle).toBeChecked();
    await user.click(toggle);
    expect(onEnabledChange).toHaveBeenCalledWith(false);
  });

  it("explains that existing entries stay while history is off", async () => {
    await renderList(false);
    expect(screen.getByRole("checkbox", { name: /Save dictation history/ })).not.toBeChecked();
    expect(screen.getByText(/New dictations aren't saved/)).toBeInTheDocument();
  });
});
