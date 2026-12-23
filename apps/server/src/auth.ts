// Bearer access-token check for every `/api/*` route but health.
//
// Both sides are hashed to SHA-256 before `timingSafeEqual`, so the compare
// takes the same time whatever the token's length or content. The 401 body is
// the same for a missing, malformed or wrong token.

import { createHash, timingSafeEqual } from "node:crypto";
import type { MiddlewareHandler } from "hono";

const BEARER = /^Bearer[ \t]+(\S+)[ \t]*$/i;

function digest(value: string): Buffer {
  return createHash("sha256").update(value, "utf8").digest();
}

/** Rejects requests without `Authorization: Bearer <accessToken>` with a 401. */
export function bearerAuth(accessToken: string): MiddlewareHandler {
  const expected = digest(accessToken);
  return async (c, next) => {
    const presented = BEARER.exec(c.req.header("authorization") ?? "")?.[1];
    // Hash and compare even without a token, so a missing one costs the same.
    const same = timingSafeEqual(digest(presented ?? ""), expected);
    if (!same || presented === undefined) {
      c.header("WWW-Authenticate", 'Bearer realm="openwispr"');
      return c.json({ error: "Unauthorized" }, 401);
    }
    await next();
  };
}
