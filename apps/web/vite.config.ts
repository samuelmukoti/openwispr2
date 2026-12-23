import react from "@vitejs/plugin-react";
import { defineConfig } from "vitest/config";

export default defineConfig({
  plugins: [react()],
  server: {
    // The Playwright E2E config points at this port; fail instead of picking another one.
    port: 5173,
    strictPort: true,
    // apps/server listens on 8787 by default. Keeping the API same-origin avoids CORS in dev.
    proxy: {
      "/api": "http://localhost:8787",
    },
  },
  test: {
    environment: "jsdom",
    include: ["src/**/*.test.{ts,tsx}"],
    setupFiles: ["src/test/setup.ts"],
    passWithNoTests: true,
  },
});
