import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import ApiKeyField from "./components/ApiKeyField";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));

const invokeMock = vi.mocked(invoke);

const SECRET = "sk-test-0123456789abcdef";
const NO_STORE =
  "The system credential store (Windows Credential Manager) isn't available, so API keys can't be saved or read: no credential store is registered";

type Handler = (args: Record<string, unknown>) => unknown;

/** Fake credential store keyed by provider. */
let stored: Record<string, string>;
let handlers: Record<string, Handler>;

function calls(command: string) {
  return invokeMock.mock.calls.filter(([cmd]) => cmd === command).map(([, args]) => args);
}

beforeEach(() => {
  stored = {};
  handlers = {
    has_api_key: ({ provider }) => provider as string in stored,
    set_api_key: ({ provider, key }) => {
      stored[provider as string] = key as string;
    },
    delete_api_key: ({ provider }) => {
      delete stored[provider as string];
    },
  };
  invokeMock.mockReset();
  invokeMock.mockImplementation(async (command: string, args?: unknown) => {
    const handler = handlers[command];
    if (!handler) throw new Error(`unexpected command ${command}`);
    return handler((args ?? {}) as Record<string, unknown>);
  });
});

async function renderField() {
  const user = userEvent.setup();
  render(<ApiKeyField provider="openai" label="OpenAI" />);
  const status = screen.getByRole("status", { name: "OpenAI key status" });
  await waitFor(() => expect(status).not.toHaveTextContent("Checking"));
  return { user, status };
}

describe("ApiKeyField", () => {
  it("masks the key, clears it after saving and shows only that a key is set", async () => {
    const { user, status } = await renderField();
    expect(status).toHaveTextContent("Not set");
    expect(screen.queryByRole("button", { name: "Remove" })).not.toBeInTheDocument();

    const input = screen.getByLabelText("OpenAI key");
    expect(input).toHaveAttribute("type", "password");
    await user.type(input, SECRET);
    // Not even mirrored into the `value` attribute while typing.
    expect(document.body.innerHTML).not.toContain(SECRET);

    await user.click(screen.getByRole("button", { name: "Save" }));
    expect(calls("set_api_key")).toEqual([{ provider: "openai", key: SECRET }]);
    await waitFor(() => expect(status).toHaveTextContent("Key set"));

    const field = screen.getByLabelText("Replace the OpenAI key");
    expect(field).toHaveValue("");
    expect(screen.getByRole("button", { name: "Save" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Remove" })).toBeInTheDocument();
    expect(document.body.innerHTML).not.toContain(SECRET);
    expect(document.body.textContent).not.toContain(SECRET);
  });

  it("shows an existing key as set without its value and removes it", async () => {
    stored.openai = SECRET;
    const { user, status } = await renderField();
    expect(status).toHaveTextContent("Key set");
    expect(screen.getByLabelText("Replace the OpenAI key")).toHaveValue("");
    expect(document.body.innerHTML).not.toContain(SECRET);

    await user.click(screen.getByRole("button", { name: "Remove" }));
    expect(calls("delete_api_key")).toEqual([{ provider: "openai" }]);
    await waitFor(() => expect(status).toHaveTextContent("Not set"));
    expect(screen.queryByRole("button", { name: "Remove" })).not.toBeInTheDocument();
  });

  it("shows the credential store error when there is no store", async () => {
    handlers.has_api_key = () => {
      throw NO_STORE;
    };
    handlers.set_api_key = () => {
      throw NO_STORE;
    };
    const { user, status } = await renderField();
    expect(screen.getByRole("alert")).toHaveTextContent("Windows Credential Manager) isn't available");
    expect(status).toHaveTextContent("Unknown");

    await user.type(screen.getByLabelText("OpenAI key"), SECRET);
    await user.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(calls("set_api_key")).toHaveLength(1));
    expect(screen.getByRole("alert")).toHaveTextContent("no credential store is registered");
    expect(document.body.innerHTML).not.toContain(SECRET);
  });
});
