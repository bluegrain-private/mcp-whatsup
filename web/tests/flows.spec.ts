import { test, expect } from "@playwright/test";
const id = "00000000-0000-4000-8000-000000000001";
const grant = "00000000-0000-4000-8000-000000000002";
const source = { kind: "personal", id: "+18095550456" };
function trialAccess(state = "trial") {
  return {
    state,
    trial_started_at: state === "not_started" ? null : new Date().toISOString(),
    trial_ends_at:
      state === "not_started"
        ? null
        : new Date(
            Date.now() + (state === "expired" ? -1 : 6) * 86400000,
          ).toISOString(),
    paid_until: null,
    server_time: new Date().toISOString(),
    trial_days: 7,
    card_required: false,
    checkout_available: false,
    unit_amount_cents: 1000,
    currency: "USD",
    billing_interval: "month",
    linked_accounts: state === "not_started" ? 0 : 1,
    monthly_subtotal_cents: state === "not_started" ? 0 : 1000,
  };
}

test("test checkout requires an explicit slot choice and never promises activation", async ({
  page,
}) => {
  await fixture(page, "expired");
  await page.route("**/api/v1/me", async (route) =>
    route.fulfill({
      json: {
        owner_id: id,
        csrf: "test-csrf",
        mcp_url: "https://whatsup.example/mcp",
        access: {
          ...trialAccess("expired"),
          checkout_available: true,
          billing_test_mode: true,
          portal_available: true,
        },
      },
    }),
  );
  await page.route("**/api/v1/billing", async (route) =>
    route.fulfill({
      json: {
        ...trialAccess("expired"),
        checkout_available: true,
        billing_test_mode: true,
        portal_available: true,
      },
    }),
  );
  let checkoutCalls = 0;
  await page.route("**/api/v1/billing/checkout", async (route) => {
    checkoutCalls++;
    expect(route.request().headers()["x-csrf-token"]).toBe("test-csrf");
    expect(route.request().postDataJSON()).toEqual({ quantity: 2 });
    await route.fulfill({
      status: 502,
      json: { error: "Test provider unavailable" },
    });
  });
  await page.goto("/billing");
  await expect(
    page.getByText(/completing checkout does not activate paid access/),
  ).toBeVisible();
  expect(checkoutCalls).toBe(0);
  await page.getByLabel("Account slots").selectOption("2");
  await page.getByRole("button", { name: "Open test checkout" }).click();
  await expect(page.getByRole("alert")).toHaveText("Test provider unavailable");
  await expect(
    page.getByRole("button", { name: "Open test checkout" }),
  ).toBeEnabled();
  expect(checkoutCalls).toBe(1);
});

test("test billing portal rejects an unexpected redirect and checkout return stays expired", async ({
  page,
}) => {
  await fixture(page, "expired");
  await page.route("**/api/v1/me", async (route) =>
    route.fulfill({
      json: {
        owner_id: id,
        csrf: "test-csrf",
        mcp_url: "https://whatsup.example/mcp",
        access: {
          ...trialAccess("expired"),
          billing_test_mode: true,
          portal_available: true,
        },
      },
    }),
  );
  await page.route("**/api/v1/billing", async (route) =>
    route.fulfill({
      json: {
        ...trialAccess("expired"),
        billing_test_mode: true,
        portal_available: true,
      },
    }),
  );
  await page.route("**/api/v1/billing/portal", async (route) =>
    route.fulfill({
      json: { url: "https://attacker.example/", test_mode: true },
    }),
  );
  await page.goto("/billing?checkout=returned");
  await expect(
    page.getByRole("heading", { name: "Your trial has ended." }),
  ).toBeVisible();
  await page.getByRole("button", { name: "Open test billing portal" }).click();
  await expect(page.getByRole("alert")).toHaveText(
    "The billing provider returned an invalid redirect.",
  );
  expect(new URL(page.url()).hostname).toBe("127.0.0.1");
});
async function fixture(
  page: import("@playwright/test").Page,
  accessState = "trial",
) {
  let sending = false;
  let revoked = false;
  await page.route("**/api/v1/**", async (route) => {
    const r = route.request();
    const url = new URL(r.url());
    const path = url.pathname.replace("/api/v1", "");
    let data: unknown = {};
    if (path === "/me")
      data = {
        owner_id: id,
        csrf: "test-csrf",
        mcp_url: "https://whatsup.example/mcp",
        access: trialAccess(accessState),
      };
    else if (path === "/billing") data = trialAccess(accessState);
    else if (path === "/accounts" && r.method() === "GET")
      data = {
        items: [{ id, expected_phone: "+18095550123", state: "connected" }],
      };
    else if (path === "/accounts" && r.method() === "POST") {
      expect(r.postDataJSON().whole_account_consent).toBe(true);
      data = { account_id: id };
    } else if (path === "/grants")
      data = {
        items: [
          {
            id: grant,
            label: "My agent",
            client_id: "test-client",
            can_send: sending,
            revoked_at: revoked ? "2026-10-17" : null,
          },
        ],
      };
    else if (path === "/grants/" + grant && r.method() === "PATCH") {
      sending = r.postDataJSON().can_send;
      expect(r.headers()["x-csrf-token"]).toBe("test-csrf");
      data = { can_send: sending };
    } else if (path === "/grants/" + grant && r.method() === "DELETE") {
      revoked = true;
      data = { revoked: true };
    } else if (path.includes("/events")) {
      await route.fulfill({
        status: 200,
        contentType: "text/event-stream",
        body:
          "event: status\ndata: " +
          JSON.stringify({
            state: "pairing",
            status: {
              pair_code: "1234-5678",
              expires_at: Math.floor(Date.now() / 1000) + 60,
            },
          }) +
          "\n\n",
      });
      return;
    } else if (path === "/tools/wa_list_chats")
      data = { items: [{ source, display_name: "Weekend plans" }] };
    else if (
      path === "/tools/wa_get_messages" ||
      path === "/tools/wa_search_messages"
    ) {
      data = {
        items: [
          {
            id: "msg",
            source,
            sender: "Sam",
            text: r.postDataJSON().query
              ? "Matching invoice"
              : "See you Saturday",
            timestamp: new Date().toISOString(),
            from_me: false,
            kind: "text",
          },
        ],
        history_gap: "Only available history",
      };
    } else if (path.endsWith("/jobs") || path.endsWith("/outbox"))
      data = { items: [] };
    await route.fulfill({
      status: 200,
      contentType: "application/json",
      body: JSON.stringify(data),
    });
  });
}
test("landing offers a clear link flow and fits mobile", async ({ page }) => {
  await page.goto("/");
  await expect(
    page.getByRole("heading", { name: /Your conversations/ }),
  ).toBeVisible();
  await expect(
    page.getByRole("link", { name: "Try Whatsup free for 7 days" }),
  ).toHaveAttribute("href", "/auth/login");
  await page.screenshot({ path: "test-results/landing.png", fullPage: true });
  await page.setViewportSize({ width: 390, height: 844 });
  await expect(
    page.getByRole("heading", { name: /Your conversations/ }),
  ).toBeVisible();
  expect(
    await page.evaluate(() => document.documentElement.scrollWidth),
  ).toBeLessThanOrEqual(390);
});
test("onboarding requires whole-account consent and shows expiring code", async ({
  page,
}) => {
  await fixture(page);
  await page.goto("/onboarding");
  const submit = page.getByRole("button", { name: "Continue to pairing" });
  await expect(submit).toBeDisabled();
  await page
    .getByLabel("Phone number, including country code")
    .fill("+18095550123");
  await page
    .getByLabel("I understand and allow whole-account synchronization.")
    .check();
  await submit.click();
  await expect(page.getByText("1234-5678")).toBeVisible();
  await expect(page.getByText(/Enter on your phone. Expires in/)).toBeVisible();
});
test("console reads a selected thread and searches available history", async ({
  page,
}) => {
  await fixture(page);
  await page.goto("/console");
  await page.getByRole("button", { name: /Weekend plans/ }).click();
  await expect(page.getByText("See you Saturday")).toBeVisible();
  await page.getByRole("textbox", { name: "Search messages" }).fill("invoice");
  await page.getByRole("button", { name: "Search", exact: false }).click();
  await expect(page.getByText("Matching invoice")).toBeVisible();
  await expect(
    page.getByRole("textbox", { name: "Direct message" }),
  ).toBeDisabled();
  await expect(
    page.getByText("Only available history", { exact: false }),
  ).toBeVisible();
});
test("connection starts read-only, sending is opt-in, and revocation updates UI", async ({
  page,
}) => {
  await fixture(page);
  await page.goto("/connections");
  const send = page.getByLabel("Allow sending");
  await expect(send).not.toBeChecked();
  await send.click();
  await expect(send).toBeChecked();
  await page.getByRole("button", { name: "Revoke", exact: true }).click();
  await expect(page.getByText("Revoked", { exact: true })).toBeVisible();
  await expect(send).toBeDisabled();
  await expect(send).not.toBeChecked();
});

test("an unchanged send reuses its key after a lost response", async ({
  page,
}) => {
  await fixture(page);
  await page.route("**/api/v1/grants", (route) =>
    route.fulfill({
      contentType: "application/json",
      body: JSON.stringify({
        items: [
          {
            id: grant,
            label: "Web console",
            client_id: "__console__",
            can_send: true,
          },
        ],
      }),
    }),
  );
  const keys: string[] = [];
  await page.route("**/api/v1/tools/wa_send_text", async (route) => {
    keys.push(route.request().postDataJSON().idempotency_key);
    if (keys.length === 1) {
      await route.abort("failed");
    } else {
      await route.fulfill({
        contentType: "application/json",
        body: JSON.stringify({
          operation_id: "send-operation",
          state: "unknown",
        }),
      });
    }
  });
  await page.goto("/console");
  await page.getByRole("button", { name: /Weekend plans/ }).click();
  const draft = page.getByRole("textbox", { name: "Direct message" });
  await draft.fill("A single intended message");
  await page.getByRole("button", { name: "Send text" }).click();
  await expect(page.getByRole("alert")).toContainText("same send key");
  await expect(draft).toHaveValue("A single intended message");
  await page.getByRole("button", { name: "Send text" }).click();
  await expect(draft).toHaveValue("");
  expect(keys).toHaveLength(2);
  expect(keys[0]).toBe(keys[1]);
  await expect(page.getByText("unknown", { exact: true })).toBeVisible();
});

test("trial offer states the start, duration and no automatic charge", async ({
  page,
}) => {
  await page.goto("/#trial");
  await expect(
    page.getByRole("heading", { name: /Your first seven days/ }),
  ).toBeVisible();
  await expect(
    page.getByText("No card required. No automatic charge.", { exact: true }),
  ).toBeVisible();
  await expect(
    page.getByText(
      /Your week starts when your first number successfully connects/,
    ),
  ).toBeVisible();
  await expect(page.locator(".trial-paid")).toContainText("$10");
  await page.setViewportSize({ width: 390, height: 844 });
  expect(
    await page.evaluate(() => document.documentElement.scrollWidth),
  ).toBeLessThanOrEqual(390);
});
test("new workspace shows a ready trial and active workspace shows its deadline", async ({
  page,
}) => {
  await fixture(page, "not_started");
  await page.goto("/billing");
  await expect(
    page.getByRole("heading", { name: "Your free week is ready." }),
  ).toBeVisible();
  await expect(
    page.getByText(
      "Signing in or requesting a QR code does not start the clock.",
      { exact: false },
    ),
  ).toBeVisible();
  await expect(
    page.getByRole("link", { name: "Link your first number" }),
  ).toHaveAttribute("href", "/onboarding");
  await expect(
    page.getByRole("heading", { name: "After your trial" }),
  ).toBeVisible();
  await expect(page.locator(".plan-price")).toContainText("$10.00");
  await expect(page.getByText("Checkout", { exact: true })).toHaveCount(0);
  await page.route("**/api/v1/billing", (route) =>
    route.fulfill({
      contentType: "application/json",
      body: JSON.stringify(trialAccess()),
    }),
  );
  await page.reload();
  await expect(page.getByText("Trial active", { exact: true })).toBeVisible();
  await expect(page.getByText("Not started", { exact: true })).toHaveCount(0);
});
test("expired trial shows paused activity and preserves settings and connection revocation", async ({
  page,
}) => {
  await fixture(page, "expired");
  await page.goto("/console");
  await expect(
    page.getByRole("heading", { name: "Your trial has ended." }),
  ).toBeVisible();
  await expect(
    page.getByText(/Unsent queued messages are cancelled/),
  ).toBeVisible();
  await expect(
    page.getByRole("textbox", { name: "Direct message" }),
  ).toHaveCount(0);
  await page.getByRole("link", { name: /Settings/ }).click();
  await expect(
    page.getByRole("button", { name: "Unlink & delete" }),
  ).toBeVisible();
  await page.getByRole("link", { name: /Connections/ }).click();
  await expect(page.getByLabel("Allow sending")).toBeDisabled();
  await expect(
    page.getByRole("button", { name: "Revoke", exact: true }),
  ).toBeEnabled();
});
