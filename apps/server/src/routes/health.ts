// `GET /api/health`: liveness plus whether `/api/cleanup` is usable. Public
// (no bearer token), so it reports nothing beyond these two booleans.

import { Hono } from "hono";
import { cleanupAvailable, type ServerConfig } from "../config";

/** `GET /api/health` response. */
export interface HealthResponse {
  ok: true;
  cleanup: boolean;
}

export function healthRoute(config: ServerConfig): Hono {
  const route = new Hono();
  const body: HealthResponse = { ok: true, cleanup: cleanupAvailable(config) };
  route.get("/", (c) => c.json(body));
  return route;
}
