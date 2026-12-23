// The Hono app, built from injected dependencies so tests can drive it with
// `app.request()`, a fake upstream `fetch`, a fake clock and a stub client
// key. `index.ts` wires the real ones.

import { Hono, type Context } from "hono";
import { HTTPException } from "hono/http-exception";
import type { ServerConfig } from "./config";
import { healthRoute } from "./routes/health";

export interface AppDeps {
  config: ServerConfig;
  /** Upstream fetch for the provider clients. */
  fetch: typeof globalThis.fetch;
  /** Milliseconds since the epoch, for the rate limiter. */
  now: () => number;
  /** Identifies the caller for the rate limiter (socket address by default). */
  clientKey: (c: Context) => string;
}

export function createApp(deps: AppDeps): Hono {
  const app = new Hono();

  app.route("/api/health", healthRoute(deps.config));

  app.notFound((c) => c.json({ error: "Not found" }, 404));
  // Never echo the error: it could quote an upstream body or a header.
  app.onError((err, c) => {
    if (err instanceof HTTPException) return err.getResponse();
    return c.json({ error: "Internal server error" }, 500);
  });

  return app;
}
