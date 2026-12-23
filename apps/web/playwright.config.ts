// Browser E2E tests for the web app. Chromium only: its fake media flags give
// getUserMedia a synthetic microphone without a permission dialog, so
// MediaRecorder produces real audio. The API is mocked in the tests with
// `page.route`, so apps/server doesn't need to run.
//
// Install the browser once with:
//   npm exec -w @openwispr/web -- playwright install chromium

import { defineConfig, devices } from "@playwright/test";

const PORT = 5173; // vite.config.ts uses strictPort, so this is where dev runs
const BASE_URL = `http://localhost:${PORT}`;

export default defineConfig({
  testDir: "./e2e",
  fullyParallel: true,
  reporter: "list",
  use: {
    baseURL: BASE_URL,
    trace: "retain-on-failure",
  },
  projects: [
    {
      name: "chromium",
      use: {
        ...devices["Desktop Chrome"],
        launchOptions: {
          args: ["--use-fake-device-for-media-stream", "--use-fake-ui-for-media-stream"],
        },
        permissions: ["microphone", "clipboard-read", "clipboard-write"],
      },
    },
  ],
  webServer: {
    command: "npm run dev",
    url: BASE_URL,
    reuseExistingServer: true,
    timeout: 60_000,
  },
});
