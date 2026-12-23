// End-to-end dictation in a real Chromium: the fake media device (see
// playwright.config.ts) feeds MediaRecorder, and the two server endpoints are
// mocked with `page.route`, so no apps/server or OpenAI key is needed.

import { type Page, type Request, expect, test } from "@playwright/test";

const TOKEN = "e2e-test-token";
const ACCESS_TOKEN_KEY = "openwispr.accessToken"; // STORAGE_KEYS.accessToken in src/storage.ts
// Rules mode (the default) leaves this unchanged: no fillers, normal spacing.
const TRANSCRIPT = "Dictated from the fake microphone.";

interface ApiMock {
  /** Every request the page sent to `/api/*`, mocked or not. */
  requests: Request[];
}

/** Answers `/api/transcribe` and `/api/cleanup` like apps/server would. */
async function mockApi(page: Page): Promise<ApiMock> {
  const requests: Request[] = [];
  page.on("request", (request) => {
    if (new URL(request.url()).pathname.startsWith("/api/")) requests.push(request);
  });
  await page.route("**/api/transcribe", (route) => route.fulfill({ json: { text: TRANSCRIPT } }));
  await page.route("**/api/cleanup", (route) => {
    // Echo the input back, as a cleanup with nothing to fix would.
    const body: unknown = route.request().postDataJSON();
    const text = typeof body === "object" && body !== null ? (body as { text?: unknown }).text : undefined;
    return route.fulfill({ json: { text: typeof text === "string" ? text : "" } });
  });
  return { requests };
}

let consoleErrors: string[] = [];

test.beforeEach(async ({ page }) => {
  consoleErrors = [];
  page.on("console", (message) => {
    if (message.type() === "error") consoleErrors.push(message.text());
  });
  page.on("pageerror", (error) => consoleErrors.push(error.message));
});

test.afterEach(() => {
  expect(consoleErrors, "console errors").toEqual([]);
});

/** The record button; its label changes with the state, so find it by class. */
const recordButton = (page: Page) => page.locator("button.record-button");

/** Holds the record button with the mouse for `ms`, then releases it. */
async function holdRecord(page: Page, ms: number) {
  const button = recordButton(page);
  await button.hover();
  await page.mouse.down();
  await expect(button).toHaveAttribute("data-state", "recording");
  await page.waitForTimeout(ms);
  await page.mouse.up();
}

test("dictates into the editor at the caret, records history and copies", async ({ page }) => {
  const api = await mockApi(page);
  // sessionStorage is per origin, so set it from a script that runs before the app.
  await page.addInitScript(
    ([key, token]) => window.sessionStorage.setItem(key, token),
    [ACCESS_TOKEN_KEY, TOKEN] as const,
  );
  await page.goto("/");

  const editor = page.getByRole("textbox", { name: "Editor" });
  await editor.click();
  await editor.fill("Before after");
  // Caret between "Before " and "after".
  await editor.evaluate((el: HTMLTextAreaElement) => el.setSelectionRange(7, 7));

  await holdRecord(page, 1_500);

  await expect(editor).toHaveValue(`Before ${TRANSCRIPT} after`);
  await expect(recordButton(page)).toHaveAttribute("data-state", "idle");
  // The caret ends up after the inserted text and its trailing space.
  const caret = `Before ${TRANSCRIPT} `.length;
  expect(await editor.evaluate((el: HTMLTextAreaElement) => [el.selectionStart, el.selectionEnd])).toEqual([
    caret,
    caret,
  ]);

  // One upload with the token and a recorded file; rules mode makes no cleanup call.
  const paths = api.requests.map((request) => new URL(request.url()).pathname);
  expect(paths).toEqual(["/api/transcribe"]);
  const upload = api.requests[0]!;
  expect(upload.method()).toBe("POST");
  expect(await upload.headerValue("authorization")).toBe(`Bearer ${TOKEN}`);
  expect(upload.postDataBuffer()?.toString("latin1")).toMatch(/filename="audio\.webm"/);

  const entries = page.getByRole("list", { name: "History entries" }).getByRole("listitem");
  await expect(entries).toHaveCount(1);
  await expect(entries.first()).toContainText(TRANSCRIPT);

  await entries.first().getByRole("button", { name: "Copy" }).click();
  await expect(page.getByRole("status")).toHaveText("Copied to the clipboard.");
  expect(await page.evaluate(() => navigator.clipboard.readText())).toBe(TRANSCRIPT);

  // The main Copy button copies the whole editor.
  await page.locator(".app__controls").getByRole("button", { name: "Copy" }).click();
  await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toBe(`Before ${TRANSCRIPT} after`);
});

test("without a token, asks for one and sends nothing", async ({ page }) => {
  const api = await mockApi(page);
  await page.goto("/");

  await page.getByRole("textbox", { name: "Editor" }).click();
  const button = recordButton(page);
  await button.hover();
  await page.mouse.down();
  // The press is refused right away: no "recording" state, the token prompt instead.
  await expect(button).toHaveAttribute("data-state", "error");
  await page.waitForTimeout(500);
  await page.mouse.up();

  const tokenForm = page.getByRole("form", { name: "Access token" });
  await expect(tokenForm.getByRole("alert")).toHaveText("Enter the server access token to start dictating.");
  await expect(page.getByLabel(/server access token/i)).toBeFocused();
  await expect(button).toHaveAttribute("data-state", "error");

  expect(api.requests).toEqual([]);
  await expect(page.getByRole("textbox", { name: "Editor" })).toHaveValue("");
});
