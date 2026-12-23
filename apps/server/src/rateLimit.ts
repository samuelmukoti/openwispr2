// Per-client fixed-window rate limit, in memory (one process, no shared
// store). A client gets `limit` requests per `windowMs`; the next one is
// answered 429 with `Retry-After` until its window ends.
//
// The client key is the injected `clientKey(c)` (the socket address in
// production). `X-Forwarded-For` is only read with `trustProxy`, since any
// client can send it.

import type { Context, MiddlewareHandler } from "hono";

export const RATE_LIMIT_WINDOW_MS = 60_000;

export interface RateLimitOptions {
  /** Requests allowed per window and client. */
  limit: number;
  windowMs?: number;
  /** Milliseconds since the epoch. */
  now: () => number;
  /** Identifies the caller. */
  key: (c: Context) => string;
}

interface Window {
  start: number;
  count: number;
}

/**
 * The rate-limit key: the last `X-Forwarded-For` hop when `trustProxy` (the
 * address our proxy saw; earlier hops are client-supplied), else
 * `clientKey(c)`.
 */
export function rateLimitKey(
  clientKey: (c: Context) => string,
  trustProxy: boolean,
): (c: Context) => string {
  if (!trustProxy) return clientKey;
  return (c) => {
    const hops = (c.req.header("x-forwarded-for") ?? "")
      .split(",")
      .map((hop) => hop.trim())
      .filter((hop) => hop.length > 0);
    return hops.at(-1) ?? clientKey(c);
  };
}

export function rateLimit(options: RateLimitOptions): MiddlewareHandler {
  const { limit, now, key } = options;
  const windowMs = options.windowMs ?? RATE_LIMIT_WINDOW_MS;
  const windows = new Map<string, Window>();
  let lastSweep = Number.NEGATIVE_INFINITY;

  return async (c, next) => {
    const at = now();
    // Drop finished windows once per window, so idle clients don't pile up.
    if (at - lastSweep >= windowMs) {
      for (const [k, w] of windows) if (at - w.start >= windowMs) windows.delete(k);
      lastSweep = at;
    }

    const k = key(c);
    let w = windows.get(k);
    if (w === undefined || at - w.start >= windowMs || at < w.start) {
      w = { start: at, count: 0 };
      windows.set(k, w);
    }
    if (w.count >= limit) {
      const retryAfter = Math.max(1, Math.ceil((w.start + windowMs - at) / 1000));
      c.header("Retry-After", String(retryAfter));
      return c.json({ error: "Too many requests. Try again later." }, 429);
    }
    w.count += 1;
    await next();
  };
}
