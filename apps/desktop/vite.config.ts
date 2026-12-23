import react from "@vitejs/plugin-react";
import { defineConfig } from "vitest/config";

export default defineConfig({
  plugins: [react()],
  // Keep Rust compiler output visible when run by `tauri dev`.
  clearScreen: false,
  server: {
    // Must match build.devUrl in src-tauri/tauri.conf.json; fail instead of picking another port.
    port: 1420,
    strictPort: true,
    watch: { ignored: ["**/src-tauri/**"] },
  },
  build: {
    rollupOptions: {
      // Vite resolves these against `root` (this directory). The overlay window is created from Rust.
      input: {
        main: "index.html",
        overlay: "overlay.html",
      },
    },
  },
  test: {
    environment: "jsdom",
    include: ["src/**/*.test.{ts,tsx}"],
    setupFiles: ["src/test/setup.ts"],
    passWithNoTests: true,
  },
});
