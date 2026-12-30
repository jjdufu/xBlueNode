import { expect, type Page, type Route, test } from "@playwright/test";

function makeTestJwt(): string {
  const encodeSeg = (obj: Record<string, unknown>): string =>
    btoa(JSON.stringify(obj))
      .replace(/\+/g, "-")
      .replace(/\//g, "_")
      .replace(/=+$/g, "");
  const nowSec = Math.floor(Date.now() / 1000);
  return `${encodeSeg({ alg: "EdDSA", typ: "JWT", kid: "k1" })}.${encodeSeg({
    iss: "axpoint",
    aud: "axpoint-api",
    sub: "00000000-0000-0000-0000-000000000000",
    tid: "default",
    dept: "default",
    roles: ["ADMIN"],
    typ: "access",
    iat: nowSec,
    exp: nowSec + 900,
    jti: "ui-audit-jti-1",
  })}.audit_sig`;
}

async function installUiAuditMocks(
  page: Page,
  options?: { failAlerts?: boolean; failGuard?: boolean }
): Promise<void> {
  await page.route("**/favicon.ico", (route: Route) =>
    route.fulfill({ status: 204, body: "" })
  );

  await page.route("**/api/**", async (route: Route) => {
    const url = new URL(route.request().url());
    const { pathname } = url;

    if (pathname === "/api/auth/refresh") {
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          access_token: makeTestJwt(),
          token_type: "Bearer",
          expires_in: 900,
        }),
      });
      return;
    }

    if (pathname === "/api/auth/me") {
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          id: "00000000-0000-0000-0000-000000000000",
          username: "ops_admin",
          display_name: "Ops Admin",
          dept_id: "default",
          clearance: "SECRET",
          roles: ["ADMIN"],
          permissions: [
            "ADMIN",
            "DATA_READ",
            "DATA_ADMIN",
            "DATA_SYNC",
            "VIEW_READ",
            "VIEW_EDIT",
            "VIEW_SHARE",
            "SCHEMA_READ",
            "SCHEMA_WRITE",
            "FLOW_READ",
            "FLOW_EDIT",
            "FLOW_RUN",
            "ALERT_READ",
            "ALERT_ACK",
            "ALERT_EDIT",
            "AGENT_RUN",
            "AGENT_EDIT",
            "GUARD_ADMIN",
            "AUDIT_READ",
            "OPS_ADMIN",
          ],
        }),
      });
      return;
    }

    if (
      options?.failAlerts &&
      (pathname.startsWith("/api/axflow/alerts") ||
        pathname.startsWith("/api/axflow/rules") ||
        pathname.startsWith("/api/axflow/notify-channels") ||
        pathname.startsWith("/api/axflow/silences"))
    ) {
      await route.fulfill({
        status: 500,
        contentType: "application/json",
        body: JSON.stringify({
          error_code: "INTERNAL",
          message: "Simulated alerts backend outage",
        }),
      });
      return;
    }

    if (options?.failGuard && pathname.startsWith("/api/axguard")) {
      await route.fulfill({
        status: 500,
        contentType: "application/json",
        body: JSON.stringify({
          error_code: "INTERNAL",
          message: "Simulated guard backend outage",
        }),
      });
      return;
    }

    if (pathname === "/api/xblueview/dashboards") {
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({ items: [] }),
      });
      return;
    }

    if (pathname === "/api/analytics/catalog") {
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({ datasets: [], semantic_views: [], live_sources: [] }),
      });
      return;
    }

    if (pathname === "/api/axflow/operators") {
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({ items: [] }),
      });
      return;
    }

    await route.fulfill({
      status: 200,
      contentType: "application/json",
      body: JSON.stringify({ items: [], nodes: [], links: [], node_types: [], edge_types: [] }),
    });
  });
}

test.describe("UI audit responsive, a11y, IME, and error-recovery checks", () => {
  test("390x844 mobile viewport uses drawer nav with focus restore and zero horizontal overflow", async ({
    page,
  }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await installUiAuditMocks(page);

    for (const routePath of ["/view", "/analytics", "/alerts"]) {
      await page.goto(routePath);
      await expect(page.getByTestId("mobile-nav-trigger")).toBeVisible();
      await expect(page.getByTestId("app-sidebar")).toBeHidden();

      const overflowPx = await page.evaluate(
        () => document.documentElement.scrollWidth - window.innerWidth
      );
      expect(overflowPx, `Horizontal overflow on ${routePath}`).toBeLessThanOrEqual(1);
    }

    // Open mobile drawer, verify dialog role & Escape close restores focus
    const trigger = page.getByTestId("mobile-nav-trigger");
    await trigger.focus();
    await trigger.click();
    const drawer = page.getByTestId("mobile-nav-drawer");
    await expect(drawer).toBeVisible();
    await page.keyboard.press("Escape");
    await expect(drawer).toBeHidden();
    await expect(trigger).toBeFocused();
  });

  test("768x1024 compact viewport stacks ResizableWorkspace without horizontal overflow", async ({
    page,
  }) => {
    await page.setViewportSize({ width: 768, height: 1024 });
    await installUiAuditMocks(page);

    await page.goto("/analytics");
    await expect(page.getByTestId("analytics-tabs")).toBeVisible();
    const compactWorkspace = page.locator('[data-compact-stack="true"]').first();
    await expect(compactWorkspace).toBeVisible();

    const overflowPx = await page.evaluate(
      () => document.documentElement.scrollWidth - window.innerWidth
    );
    expect(overflowPx).toBeLessThanOrEqual(1);
  });

  test("IME composing Enter on /query does not submit query prematurely", async ({
    page,
  }) => {
    await page.setViewportSize({ width: 1280, height: 800 });
    await installUiAuditMocks(page);

    let askRequests = 0;
    await page.route("**/api/analytics/ask**", async (route) => {
      askRequests += 1;
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({ answer: "ok", citations: [], hits: [], elapsed_ms: 1 }),
      });
    });

    await page.goto("/analytics?tab=ask");
    const input = page.getByTestId("axquery-input");
    await expect(input).toBeVisible();
    await input.fill("测试输入法");
    await input.dispatchEvent("keydown", {
      key: "Enter",
      isComposing: true,
      bubbles: true,
      cancelable: true,
    });
    await page.waitForTimeout(200);
    expect(askRequests).toBe(0);
  });

  test("initial load failures render retryable error banners on /alerts and /guard", async ({
    page,
  }) => {
    await page.setViewportSize({ width: 1280, height: 800 });
    await installUiAuditMocks(page, { failAlerts: true, failGuard: true });

    await page.goto("/alerts");
    await expect(page.getByTestId("axalerts-load-error-banner")).toBeVisible();

    await page.goto("/guard");
    await expect(page.getByTestId("axguard-load-error-banner")).toBeVisible();
  });
});
