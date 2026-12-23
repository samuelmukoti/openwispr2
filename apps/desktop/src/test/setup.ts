// Vitest setup: jest-dom matchers, and unmount rendered trees between tests
// (Testing Library only does that automatically when test globals are on).
import "@testing-library/jest-dom/vitest";
import { cleanup } from "@testing-library/react";
import { afterEach } from "vitest";

afterEach(() => {
  cleanup();
});
