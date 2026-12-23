import { fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import App from "./App";

beforeEach(() => {
  localStorage.clear();
  sessionStorage.clear();
});

afterEach(() => {
  vi.unstubAllGlobals();
});

describe("App", () => {
  it("asks for the access token instead of recording when none is set", () => {
    const fetch = vi.fn();
    vi.stubGlobal("fetch", fetch);
    render(<App />);

    const button = screen.getByRole("button", { name: /hold to record/i });
    fireEvent.pointerDown(button, { button: 0, pointerId: 1 });
    fireEvent.pointerUp(button, { button: 0, pointerId: 1 });

    expect(screen.getAllByRole("alert").map((el) => el.textContent)).toContain(
      "Enter the server access token to start dictating.",
    );
    expect(document.activeElement).toBe(screen.getByLabelText(/server access token/i));
    expect(button).toHaveAttribute("data-state", "error");
    expect(fetch).not.toHaveBeenCalled();
  });

  it("stores the token in sessionStorage and clears the prompt", () => {
    render(<App />);
    fireEvent.pointerDown(screen.getByRole("button", { name: /hold to record/i }), { button: 0 });

    fireEvent.change(screen.getByLabelText(/server access token/i), { target: { value: " tok " } });
    fireEvent.click(screen.getByRole("button", { name: "Save token" }));

    expect(sessionStorage.getItem("openwispr.accessToken")).toBe("tok");
    expect(localStorage.getItem("openwispr.accessToken")).toBeNull();
    expect(screen.getByLabelText(/server access token/i)).toHaveValue("");
    expect(screen.getByRole("button", { name: /hold to record/i })).toHaveAttribute("data-state", "idle");
  });
});
