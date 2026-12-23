// Entry point: load the config from the environment, wire the real
// dependencies and listen on PORT.

import { serve } from "@hono/node-server";
import { getConnInfo } from "@hono/node-server/conninfo";
import { createApp } from "./app";
import { ConfigError, loadConfig, type ServerConfig } from "./config";

function readConfig(): ServerConfig {
  try {
    return loadConfig(process.env);
  } catch (err) {
    if (!(err instanceof ConfigError)) throw err;
    console.error(`openwispr server: ${err.message} See apps/server/.env.example.`);
    process.exit(1);
  }
}

const config = readConfig();

const app = createApp({
  config,
  // Resolved per call, like core-ts, so the global stays the source of truth.
  fetch: (input, init) => globalThis.fetch(input, init),
  now: Date.now,
  clientKey: (c) => getConnInfo(c).remote.address ?? "unknown",
});

const server = serve({ fetch: app.fetch, port: config.port }, (info) => {
  const cleanup = config.cleanup === null ? "off" : config.cleanup.provider;
  console.info(`openwispr server listening on http://localhost:${info.port} (cleanup: ${cleanup})`);
});

server.once("error", (err: NodeJS.ErrnoException) => {
  const reason = err.code === "EADDRINUSE" ? `port ${config.port} is already in use` : err.message;
  console.error(`openwispr server: can't listen: ${reason}.`);
  process.exit(1);
});

function shutdown(): void {
  server.close((err) => {
    if (err) console.error(`openwispr server: ${err.message}`);
    process.exit(err ? 1 : 0);
  });
}

process.once("SIGINT", shutdown);
process.once("SIGTERM", shutdown);
