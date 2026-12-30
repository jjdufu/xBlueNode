import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  clearAccessToken,
  setAccessToken,
  setSessionAccessToken,
} from "./auth.ts";
import {
  ApiError,
  requestResponse,
  setUnauthorizedHandler,
} from "./client.ts";

interface ResolveContext {
  parentURL?: string;
}

type NextResolve = (specifier: string, context: ResolveContext) => unknown;

interface ResolveHook {
  resolve(specifier: string, context: ResolveContext, nextResolve: NextResolve): unknown;
}

async function loadAxhubApi(): Promise<typeof import("./axhub.ts").axhubApi> {
  const modSpecifier: string = "node:module";
  const nodeMod: unknown = await import(modSpecifier);
  if (
    typeof nodeMod === "object" &&
    nodeMod !== null &&
    "registerHooks" in nodeMod &&
    typeof nodeMod.registerHooks === "function"
  ) {
    const registerFn = nodeMod.registerHooks as (hooks: ResolveHook) => void;
    const apiBaseUrl = new URL("./", import.meta.url).href;
    registerFn({
      resolve(specifier, context, nextResolve) {
        const lastSlash = specifier.lastIndexOf("/");
        const tail = lastSlash >= 0 ? specifier.slice(lastSlash + 1) : specifier;
        if (
          (specifier.startsWith("./") || specifier.startsWith("../")) &&
          !tail.includes(".") &&
          typeof context.parentURL === "string" &&
          context.parentURL.startsWith(apiBaseUrl)
        ) {
          return nextResolve(`${specifier}.ts`, context);
        }
        return nextResolve(specifier, context);
      },
    });
  }
  const mod = await import("./axhub.ts");
  return mod.axhubApi;
}

function makeJwtWithExp(expSeconds: number): string {
  const encodeSeg = (obj: Record<string, unknown>): string =>
    btoa(JSON.stringify(obj))
      .replace(/\+/g, "-")
      .replace(/\//g, "_")
      .replace(/=+$/g, "");
  return `${encodeSeg({ alg: "EdDSA", typ: "JWT" })}.${encodeSeg({
    sub: "u_test",
    exp: expSeconds,
  })}.sig_stub`;
}

function getHeaderValue(headers: HeadersInit | undefined, name: string): string | null {
  if (!headers) {
    return null;
  }
  return new Headers(headers).get(name);
}

async function withCleanClient(fn: () => Promise<void>): Promise<void> {
  const originalFetch = globalThis.fetch;
  clearAccessToken();
  setUnauthorizedHandler(null);
  try {
    await fn();
  } finally {
    globalThis.fetch = originalFetch;
    clearAccessToken();
    setUnauthorizedHandler(null);
  }
}

describe("Audit remediation API client contracts", () => {
  it("#16 listCredentials propagates ApiError on non-OK HTTP responses instead of returning []", async () => {
    await withCleanClient(async () => {
      const axhubApi = await loadAxhubApi();
      setAccessToken("axp_12345678_0123456789abcdef0123456789abcdef");
      globalThis.fetch = async () =>
        new Response(
          JSON.stringify({
            error_code: "UPSTREAM_DB",
            message: "connection pool exhausted",
            trace_id: "tr-cred-500",
          }),
          { status: 500, headers: { "Content-Type": "application/json" } }
        );

      let caught: unknown = null;
      try {
        await axhubApi.listCredentials();
      } catch (err) {
        caught = err;
      }
      assert.ok(caught instanceof ApiError);
      assert.equal(caught.status, 500);
      assert.equal(caught.errorCode, "UPSTREAM_DB");
      assert.equal(caught.message, "connection pool exhausted");
      assert.equal(caught.traceId, "tr-cred-500");
    });
  });

  it("#16 listCredentials propagates network rejection and deduplicates valid items on 200", async () => {
    await withCleanClient(async () => {
      const axhubApi = await loadAxhubApi();
      setAccessToken("axp_12345678_0123456789abcdef0123456789abcdef");
      globalThis.fetch = async () => {
        throw new TypeError("network down");
      };

      let caught: unknown = null;
      try {
        await axhubApi.listCredentials();
      } catch (err) {
        caught = err;
      }
      assert.ok(caught instanceof TypeError);
      assert.equal(caught.message, "network down");

      globalThis.fetch = async () =>
        new Response(
          JSON.stringify({
            items: [
              {
                id: "c1",
                name: "Primary PG",
                connector_type: "POSTGRES",
                credential_id: "cred-1",
                secret_fields_set: ["password"],
                updated_at: "2026-12-17T00:00:00Z",
              },
              {
                id: "c2",
                name: "Duplicate Cred",
                connector_type: "POSTGRES",
                credential_id: "cred-1",
                secret_fields_set: ["password"],
                updated_at: "2026-12-17T00:00:00Z",
              },
            ],
            next_cursor: null,
          }),
          { status: 200, headers: { "Content-Type": "application/json" } }
        );

      const creds = await axhubApi.listCredentials();
      assert.equal(creds.length, 1);
      assert.equal(creds[0]?.id, "cred-1");
    });
  });

  it("#18 requestResponse attaches bearer token and deduplicates concurrent 401 refresh", async () => {
    await withCleanClient(async () => {
      const initialJwt = makeJwtWithExp(1_900_000_100);
      const refreshedJwt = makeJwtWithExp(1_900_001_900);
      setSessionAccessToken(initialJwt);

      const observedAuthHeaders: Array<{ url: string; auth: string | null }> = [];
      let refreshCalls = 0;

      globalThis.fetch = async (input: RequestInfo | URL, init?: RequestInit) => {
        const url = typeof input === "string" ? input : input.toString();
        if (url === "/api/auth/refresh") {
          refreshCalls += 1;
          await new Promise((resolve) => setTimeout(resolve, 15));
          return new Response(
            JSON.stringify({
              access_token: refreshedJwt,
              token_type: "Bearer",
              expires_in: 900,
            }),
            { status: 200, headers: { "Content-Type": "application/json" } }
          );
        }

        const auth = getHeaderValue(init?.headers, "Authorization");
        observedAuthHeaders.push({ url, auth });
        if (auth === `Bearer ${initialJwt}`) {
          return new Response(
            JSON.stringify({
              error_code: "TOKEN_EXPIRED",
              message: "expired",
              trace_id: "tr-401",
            }),
            { status: 401, headers: { "Content-Type": "application/json" } }
          );
        }
        if (auth === `Bearer ${refreshedJwt}`) {
          return new Response(JSON.stringify({ ok: true, url }), {
            status: 200,
            headers: { "Content-Type": "application/json" },
          });
        }
        return new Response("unauthorized", { status: 401 });
      };

      const [r1, r2] = await Promise.all([
        requestResponse("/api/axhub/datasets"),
        requestResponse("/api/axguard/me"),
      ]);

      assert.equal(r1.status, 200);
      assert.equal(r2.status, 200);
      assert.equal(refreshCalls, 1);
      assert.equal(
        observedAuthHeaders.filter((h) => h.auth === `Bearer ${initialJwt}`).length,
        2
      );
      assert.equal(
        observedAuthHeaders.filter((h) => h.auth === `Bearer ${refreshedJwt}`).length,
        2
      );
    });
  });

  it("#18 requestResponse throws structured ApiError on non-OK and triggers unauthorized handler on persistent 401", async () => {
    await withCleanClient(async () => {
      const expiredJwt = makeJwtWithExp(1_900_000_100);
      setSessionAccessToken(expiredJwt);

      const originalWindow = globalThis.window;
      let unauthorizedCalls = 0;
      setUnauthorizedHandler(() => {
        unauthorizedCalls += 1;
      });

      if (typeof originalWindow === "undefined") {
        Object.defineProperty(globalThis, "window", {
          value: {
            location: {
              pathname: "/axhub",
              replace: () => undefined,
            },
          },
          configurable: true,
        });
      }

      try {
        globalThis.fetch = async (input: RequestInfo | URL) => {
          const url = typeof input === "string" ? input : input.toString();
          if (url === "/api/auth/refresh") {
            return new Response(
              JSON.stringify({
                error_code: "TOKEN_INVALID",
                message: "refresh revoked",
                trace_id: "tr-ref-401",
              }),
              { status: 401, headers: { "Content-Type": "application/json" } }
            );
          }
          return new Response(
            JSON.stringify({
              error_code: "TOKEN_INVALID",
              message: "session expired",
              trace_id: "tr-api-401",
            }),
            { status: 401, headers: { "Content-Type": "application/json" } }
          );
        };

        let caught: unknown = null;
        try {
          await requestResponse("/api/axhub/datasets");
        } catch (err) {
          caught = err;
        }
        assert.ok(caught instanceof ApiError);
        assert.equal(caught.status, 401);
        assert.equal(caught.errorCode, "TOKEN_INVALID");
        assert.equal(caught.traceId, "tr-api-401");
        assert.equal(unauthorizedCalls, 1);
      } finally {
        if (typeof originalWindow === "undefined") {
          Reflect.deleteProperty(globalThis, "window");
        }
      }
    });
  });
});
