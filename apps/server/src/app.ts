// The Hono app, built from injected dependencies so tests can drive it with
// `app.request()`, a fake upstream `fetch`, a fake clock and a stub client
// key. `index.ts` wires the real ones.
//
// Order on `/api/*`: CORS (answers preflights, so they need no token), then
// for everything but health the rate limit (before auth, so token guessing
// is throttled too) and the bearer check.

import { Hono, type Context, type MiddlewareHandler } from "hono";
import { cors } from "hono/cors";
import { HTTPException } from "hono/http-exception";
import { bearerAuth } from "./auth";
import type { ServerConfig } from "./config";
import { rateLimit, rateLimitKey } from "./rateLimit";
import { cleanupRoute } from "./routes/cleanup";
import { healthRoute } from "./routes/health";
import { transcribeRoute } from "./routes/transcribe";

export interface AppDeps {
  config: ServerConfig;
  /** Upstream fetch for the provider clients. */
  fetch: typeof globalThis.fetch;
  /** Milliseconds since the epoch, for the rate limiter. */
  now: () => number;
  /** Identifies the caller for the rate limiter (socket address by default). */
  clientKey: (c: Context) => string;
}

const HEALTH_PATH = "/api/health";

/** Runs `middleware` on every route but the public health check. */
function exceptHealth(middleware: MiddlewareHandler): MiddlewareHandler {
  return (c, next) =>
    c.req.path.replace(/\/+$/, "") === HEALTH_PATH ? next() : middleware(c, next);
}

export function createApp(deps: AppDeps): Hono {
  const { config } = deps;
  const app = new Hono();

  app.use(
    "/api/*",
    cors({
      origin: [...config.allowedOrigins],
      allowMethods: ["GET", "POST", "OPTIONS"],
      allowHeaders: ["Authorization", "Content-Type"],
      maxAge: 600,
    }),
  );
  app.use(
    "/api/*",
    exceptHealth(
      rateLimit({
        limit: config.rateLimitPerMin,
        now: deps.now,
        key: rateLimitKey(deps.clientKey, config.trustProxy),
      }),
    ),
  );
  app.use("/api/*", exceptHealth(bearerAuth(config.accessToken)));

  app.route(HEALTH_PATH, healthRoute(config));
  app.route("/api/transcribe", transcribeRoute({ config, fetch: deps.fetch }));
  app.route("/api/cleanup", cleanupRoute({ config, fetch: deps.fetch }));

  app.notFound((c) => c.json({ error: "Not found" }, 404));
  // Never echo the error: it could quote an upstream body or a header.
  app.onError((err, c) => {
    if (err instanceof HTTPException) return err.getResponse();
    return c.json({ error: "Internal server error" }, 500);
  });

  return app;
}
