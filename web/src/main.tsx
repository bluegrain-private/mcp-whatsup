import React, { useEffect, useState, useRef } from "react";
import { createRoot } from "react-dom/client";
import QRCode from "qrcode";
import "./style.css";
type Source = { kind: "personal" | "group" | "channel"; id: string };
type Chat = { source: Source; display_name: string; history_gap: string };
type Account = {
  id: string;
  expected_phone: string;
  phone?: string;
  state: string;
};
type Message = {
  id: string;
  source: Source;
  sender: string;
  from_me: boolean;
  timestamp: string;
  text: string;
  kind: string;
  media_id?: string;
};
type Grant = {
  id: string;
  label: string;
  client_id: string;
  can_send: boolean;
  revoked_at?: string;
};
type Work = {
  id: string;
  state: string;
  kind?: string;
  result?: { download_path?: string; error?: string };
  recipient?: string;
};
type Page<T> = {
  items: T[];
  next_cursor?: string;
  truncated: boolean;
  history_gap?: string;
};
type WorkspaceAccess = {
  state: "not_started" | "trial" | "expired" | "paid";
  trial_started_at: string | null;
  trial_ends_at: string | null;
  paid_until: string | null;
  server_time: string;
  trial_days: number;
  card_required: boolean;
  checkout_available: boolean;
  billing_test_mode?: boolean;
  portal_available?: boolean;
  unit_amount_cents: number;
  currency: string;
  billing_interval: string;
  linked_accounts: number;
  monthly_subtotal_cents: number;
};
type Me = {
  owner_id: string;
  mcp_url: string;
  csrf: string;
  access: WorkspaceAccess;
};
let csrf = "";
async function api<T>(
  path: string,
  body?: unknown,
  method?: string,
): Promise<T> {
  const response = await fetch("/api/v1" + path, {
    method: method ?? (body ? "POST" : "GET"),
    headers: {
      ...(body ? { "Content-Type": "application/json" } : {}),
      "x-csrf-token": csrf,
    },
    body: body ? JSON.stringify(body) : undefined,
  });
  if (!response.ok) {
    let message = "Request failed";
    try {
      message = (await response.json()).error ?? message;
    } catch {}
    throw new Error(message);
  }
  return response.status === 204 ? (undefined as T) : response.json();
}
const tool = <T,>(name: string, args: unknown) =>
  api<T>("/tools/" + name, args);
function Logo() {
  return (
    <a className="brand" href="/" aria-label="Whatsup home">
      <span className="brand-icon">
        w<span>↗</span>
      </span>
      whatsup<span className="beta">BETA</span>
    </a>
  );
}
function Landing() {
  return (
    <>
      <header className="site-header">
        <Logo />
        <nav>
          <a href="#how">How it works</a>
          <a href="#access">Your control</a>
          <a href="#trial">Free trial</a>
          <a className="button small" href="/auth/login">
            Open Whatsup <span>↗</span>
          </a>
        </nav>
      </header>
      <main>
        <section className="hero">
          <div>
            <p className="eyebrow">
              <span className="dot" /> 7 DAYS FREE · YOUR OWN WORKSPACE
            </p>
            <h1>
              Your conversations.
              <br />
              <em>
                A little more
                <br />
                within reach.
              </em>
            </h1>
            <p className="lede">
              Bring your WhatsApp context to the AI tools you already use. Find
              the conversation, catch up on a group, or draft the next reply.
            </p>
            <a href="/auth/login" className="button">
              Try Whatsup free for 7 days <span>↗</span>
            </a>
            <p className="micro">
              No card required · Starts when your first number connects
            </p>
            <p className="micro">Google sign-in · Read access by default</p>
            <div className="clients">
              <span>Works with</span>
              <b>Codex</b>
              <b>Claude</b>
              <b>ChatGPT</b>
            </div>
          </div>
          <div
            className="hero-art"
            aria-label="Illustrative example of finding a conversation"
          >
            <div className="art-label">CONTEXT, WITHOUT THE SCROLL</div>
            <div className="thread">
              <div className="thread-head">
                <span className="avatar">a</span>
                <div>
                  <b>Your assistant</b>
                  <small>Connected through Whatsup</small>
                </div>
                <span>↗</span>
              </div>
              <div className="bubble prompt">
                What did we decide about the weekend trip?
              </div>
              <div className="bubble answer">
                <span className="tiny-label">WHATSAPP CONTEXT</span>
                <p>
                  The group settled on Saturday morning. You offered to book the
                  table.
                </p>
                <div className="source-pill">◌ Weekend plans · group chat</div>
              </div>
              <div className="illustration-note">Illustrative conversation</div>
            </div>
            <div className="permission-card">
              <span>✓</span>
              <div>
                <b>You're in control</b>
                <small>Read first. Enable sending when you're ready.</small>
              </div>
            </div>
            <div className="orbit">↗</div>
          </div>
        </section>
        <section className="steps" id="how">
          <div>
            <p className="eyebrow">THREE STEPS, ONE CONNECTION</p>
            <h2>
              From your phone
              <br />
              to your next prompt.
            </h2>
          </div>
          {[
            [
              "01",
              "Link your number",
              "Scan a QR in WhatsApp’s Linked devices. Your phone keeps working as usual.",
            ],
            [
              "02",
              "Let context arrive",
              "Available chats, groups, followed Channels, and new messages sync into your private workspace.",
            ],
            [
              "03",
              "Connect your agent",
              "Add one MCP endpoint to your client. Each connection begins with read access.",
            ],
          ].map(([n, title, text]) => (
            <article key={n}>
              <span className="step-number">{n}</span>
              <h3>{title}</h3>
              <p>{text}</p>
            </article>
          ))}
        </section>
        <section className="control" id="access">
          <div>
            <p className="eyebrow">BUILT AROUND YOUR CHOICE</p>
            <h2>
              Useful context.
              <br />
              Clear boundaries.
            </h2>
            <p>
              Linking grants whole-account access. We retain available history
              for up to 90 days, and clearly show gaps when WhatsApp can’t
              supply more.
            </p>
            <a href="/auth/login" className="text-link">
              Create your private workspace ↗
            </a>
          </div>
          <div className="rules">
            {[
              [
                "01",
                "Read access comes first",
                "Enable direct text or media sends for each connection separately.",
              ],
              [
                "02",
                "A connection you can revoke",
                "Turn off access from your console. Queued sends are cancelled.",
              ],
              [
                "03",
                "History with an expiry",
                "View-once content is skipped. Expired and deleted content is removed.",
              ],
            ].map(([n, t, d]) => (
              <article key={n}>
                <span>{n}</span>
                <div>
                  <h3>{t}</h3>
                  <p>{d}</p>
                </div>
              </article>
            ))}
          </div>
        </section>
        <section
          className="trial-offer"
          id="trial"
          aria-labelledby="trial-heading"
        >
          <div>
            <p className="eyebrow">A WEEK TO FIND YOUR FLOW</p>
            <h2 id="trial-heading">
              Your first seven days,
              <br />
              on us.
            </h2>
            <p>
              Try your private WhatsApp workspace with up to three linked
              numbers. Your week starts when your first number successfully
              connects.
            </p>
            <ul>
              <li>Available chats, groups, Channels and message search</li>
              <li>MCP access for your AI tools</li>
              <li>Read access first; sending stays your choice</li>
            </ul>
          </div>
          <article className="trial-price">
            <span className="status">7-day free trial</span>
            <p className="trial-zero">
              $0 <span>for your first week</span>
            </p>
            <a className="button" href="/auth/login">
              Try it free <span>↗</span>
            </a>
            <p>No card required. No automatic charge.</p>
            <p className="trial-paid">
              <strong>$10</strong> per linked WhatsApp account / month after
              your trial.
            </p>
            <p>
              When your trial ends, sync and workspace activity pause. You can
              still manage or delete your accounts. Subscribe only when you
              choose. Checkout is not open yet.
            </p>
          </article>
        </section>
        <section className="closing">
          <p className="eyebrow">LESS SEARCHING. MORE CONTEXT.</p>
          <h2>
            Pick up where
            <br />
            the conversation left off.
          </h2>
          <a href="/auth/login" className="button light">
            Start your free trial <span>↗</span>
          </a>
          <p>7 days free · No card required · Up to three linked numbers</p>
        </section>
      </main>
      <footer>
        <Logo />
        <span>Independent service. Not affiliated with WhatsApp or Meta.</span>
        <a href="/settings">Privacy & retention</a>
      </footer>
    </>
  );
}
function App() {
  const page = window.location.pathname.split("/")[1] || "landing";
  const [me, setMe] = useState<Me | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState("");
  const [accounts, setAccounts] = useState<Account[]>([]);
  const [account, setAccount] = useState("");
  const [grants, setGrants] = useState<Grant[]>([]);
  const [revision, setRevision] = useState(0);
  useEffect(() => {
    if (page === "landing") {
      setLoading(false);
      return;
    }
    api<Me>("/me")
      .then((m) => {
        csrf = m.csrf;
        setMe(m);
      })
      .catch((e) => setError(e.message))
      .finally(() => setLoading(false));
  }, [page]);
  useEffect(() => {
    if (!me) return;
    Promise.all([
      api<{ items: Account[] }>("/accounts"),
      api<{ items: Grant[] }>("/grants"),
    ])
      .then(([a, g]) => {
        setAccounts(a.items);
        setGrants(g.items);
        setAccount((old) =>
          a.items.some((a) => a.id === old) ? old : (a.items[0]?.id ?? ""),
        );
      })
      .catch((e) => setError(e.message));
  }, [me, revision]);
  useEffect(() => {
    if (!me) return;
    let live = true;
    const update = () =>
      api<WorkspaceAccess>("/billing")
        .then((access) => {
          if (live) setMe((old) => (old ? { ...old, access } : old));
        })
        .catch((e) => {
          if (live) setError(e.message);
        });
    void update();
    const timer = window.setInterval(update, 30000);
    window.addEventListener("focus", update);
    return () => {
      live = false;
      window.clearInterval(timer);
      window.removeEventListener("focus", update);
    };
  }, [!!me, revision]);
  if (page === "landing") return <Landing />;
  if (loading)
    return (
      <div className="login">
        <Logo />
        <p>Opening your workspace…</p>
      </div>
    );
  if (!me)
    return (
      <div className="login">
        <Logo />
        <h1>Your private workspace.</h1>
        <p>Sign in with Google to link a number and manage your connections.</p>
        <a className="button" href="/auth/login">
          Continue with Google ↗
        </a>
        {error && <p role="alert">{error}</p>}
      </div>
    );
  const refresh = () => setRevision((v) => v + 1);
  const selected = accounts.find((a) => a.id === account);
  return (
    <div className="app">
      <aside>
        <Logo />
        <div className="workspace-label">PRIVATE WORKSPACE</div>
        <nav>
          {[
            ["console", "◫", "Overview"],
            ["onboarding", "＋", "Link a number"],
            ["connections", "⌘", "Connections"],
            ["billing", "$", "Trial & billing"],
            ["settings", "⚙", "Settings"],
          ].map(([p, icon, label]) => (
            <a className={page === p ? "active" : ""} key={p} href={"/" + p}>
              <span>{icon}</span>
              {label}
            </a>
          ))}
        </nav>
        <div className="sidebar-foot">
          <span className="dot" />{" "}
          {me.access.state === "expired"
            ? "Trial ended"
            : me.access.state === "paid"
              ? "Paid access"
              : "7-day free trial"}
          <br />
          <small>Available history · 90 days</small>
        </div>
      </aside>
      <div className="app-main">
        <header className="app-header">
          <span>WhatsApp / {page === "console" ? "Overview" : page}</span>
          <span className="private-badge">◌ Only you</span>
        </header>
        {error && (
          <div className="notice error" role="alert">
            {error}
            <button onClick={() => setError("")}>Dismiss</button>
          </div>
        )}
        <main className="workspace">
          {page !== "billing" && <TrialNotice access={me.access} />}
          {page === "billing" ||
          (me.access.state === "expired" &&
            !["settings", "connections"].includes(page)) ? (
            <TrialBilling access={me.access} />
          ) : page === "onboarding" ? (
            <Onboarding
              onLinked={(id) => {
                setAccount(id);
                refresh();
              }}
              account={account}
            />
          ) : page === "connections" ? (
            <Connections
              grants={grants}
              url={me.mcp_url}
              refresh={refresh}
              onError={setError}
              expired={me.access.state === "expired"}
            />
          ) : page === "settings" ? (
            <Settings
              accounts={accounts}
              refresh={refresh}
              onError={setError}
            />
          ) : (
            <>
              <div className="page-title">
                <div>
                  <p className="eyebrow">YOUR WHATSAPP, CONNECTED</p>
                  <h1>Good to have context.</h1>
                  <p>Keep your conversations and agent connections in view.</p>
                </div>
                <a className="button small" href="/onboarding">
                  Link a number ＋
                </a>
              </div>
              <div className="stats">
                <article>
                  <small>Linked numbers</small>
                  <strong>
                    {accounts.length}
                    <span> / 3</span>
                  </strong>
                </article>
                <article>
                  <small>Active connections</small>
                  <strong>
                    {
                      grants.filter(
                        (g) => !g.revoked_at && g.client_id !== "__console__",
                      ).length
                    }
                  </strong>
                </article>
                <article>
                  <small>History retention</small>
                  <strong>
                    90<span> days</span>
                  </strong>
                </article>
              </div>
              {accounts.length ? (
                <>
                  <div className="account-bar">
                    <label>
                      Linked number
                      <select
                        aria-label="Linked number"
                        value={account}
                        onChange={(e) => setAccount(e.target.value)}
                      >
                        {accounts.map((a) => (
                          <option key={a.id} value={a.id}>
                            {a.phone ?? a.expected_phone}
                          </option>
                        ))}
                      </select>
                    </label>
                    <span
                      className={
                        "status " +
                        (selected?.state === "connected" ? "online" : "")
                      }
                    >
                      {selected?.state?.replaceAll("_", " ")}
                    </span>
                    <button
                      onClick={() =>
                        api("/accounts/" + account + "/reconnect", {})
                          .then(refresh)
                          .catch((e) => setError(e.message))
                      }
                    >
                      Reconnect ↻
                    </button>
                  </div>
                  {selected?.state !== "connected" && (
                    <Pairing account={account} onConnected={refresh} />
                  )}
                  <Console
                    key={account}
                    account={account}
                    canSend={grants.some(
                      (g) =>
                        g.client_id === "__console__" &&
                        g.can_send &&
                        !g.revoked_at,
                    )}
                    onError={setError}
                  />
                </>
              ) : (
                <div className="empty">
                  <span>↗</span>
                  <h2>A quieter way to find context.</h2>
                  <p>
                    Link your first WhatsApp number to start syncing available
                    conversations.
                  </p>
                  <a href="/onboarding" className="button">
                    Link your number ↗
                  </a>
                </div>
              )}
            </>
          )}
        </main>
      </div>
    </div>
  );
}
function trialDate(value: string | null): string {
  return value
    ? new Date(value).toLocaleString(undefined, {
        dateStyle: "medium",
        timeStyle: "short",
      })
    : "Not started";
}
function TrialNotice({ access }: { access: WorkspaceAccess }) {
  const message =
    access.state === "expired"
      ? "Your trial has ended. Sync and workspace activity are paused."
      : access.state === "paid"
        ? "Your workspace has paid access."
        : access.state === "trial"
          ? `Your free trial ends ${trialDate(access.trial_ends_at)}.`
          : "Your 7-day free trial starts when your first WhatsApp number successfully connects.";
  return (
    <div
      className={"trial-notice " + (access.state === "expired" ? "ended" : "")}
      role="status"
    >
      <span>{message}</span>
      <a href="/billing">Trial & billing ↗</a>
    </div>
  );
}
function TrialBilling({ access }: { access: WorkspaceAccess }) {
  const [quantity, setQuantity] = useState(Math.max(1, access.linked_accounts));
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  async function openBilling(path: string) {
    setBusy(true);
    setError("");
    try {
      const result = await api<{ url: string; test_mode: boolean }>(
        path,
        path.endsWith("checkout") ? { quantity } : {},
      );
      const url = new URL(result.url);
      const expectedHost = path.endsWith("checkout")
        ? "checkout.stripe.com"
        : "billing.stripe.com";
      if (
        !result.test_mode ||
        url.protocol !== "https:" ||
        url.hostname !== expectedHost ||
        url.username ||
        url.password ||
        url.port
      ) {
        throw new Error("The billing provider returned an invalid redirect.");
      }
      window.location.assign(url.href);
    } catch (e) {
      setError(e instanceof Error ? e.message : "Billing is unavailable.");
      setBusy(false);
    }
  }
  const money = (cents: number) =>
    new Intl.NumberFormat(undefined, {
      style: "currency",
      currency: access.currency,
    }).format(cents / 100);
  return (
    <>
      <p className="eyebrow">YOUR WORKSPACE, YOUR CHOICE</p>
      <h1>
        {access.state === "expired"
          ? "Your trial has ended."
          : access.state === "not_started"
            ? "Your free week is ready."
            : access.state === "paid"
              ? "Your workspace plan."
              : "Make the most of your free week."}
      </h1>
      <p className="page-intro">
        No card required for your trial. You will never be charged automatically
        for trying Whatsup.
      </p>
      <div className="billing-grid">
        <section className="panel">
          <h2>
            {access.state === "paid" ? "Paid access" : "7-day free trial"}
          </h2>
          <dl className="billing-dates">
            <div>
              <dt>Status</dt>
              <dd>
                {
                  {
                    not_started: "Ready to start",
                    trial: "Trial active",
                    expired: "Trial ended",
                    paid: "Paid access active",
                  }[access.state]
                }
              </dd>
            </div>
            <div>
              <dt>Trial started</dt>
              <dd>{trialDate(access.trial_started_at)}</dd>
            </div>
            <div>
              <dt>Trial ends</dt>
              <dd>{trialDate(access.trial_ends_at)}</dd>
            </div>
            {access.paid_until && (
              <div>
                <dt>Paid through</dt>
                <dd>{trialDate(access.paid_until)}</dd>
              </div>
            )}
          </dl>
          {access.state === "not_started" && (
            <>
              <p>
                Pair your first number to begin seven full days. Signing in or
                requesting a QR code does not start the clock.
              </p>
              <a className="button small" href="/onboarding">
                Link your first number ↗
              </a>
            </>
          )}
          {access.state === "trial" && (
            <a className="button small" href="/console">
              Open your workspace ↗
            </a>
          )}
          {access.state === "expired" && (
            <p>
              Sync, message access, new jobs and sends are paused. Unsent queued
              messages are cancelled. Existing unknown sends still need
              reconciliation; do not repeat them with a new key.
            </p>
          )}
        </section>
        <section className="panel">
          <h2>After your trial</h2>
          <p className="plan-price">
            {money(access.unit_amount_cents)}{" "}
            <span>per linked account / month</span>
          </p>
          <p>
            {access.linked_accounts} linked{" "}
            {access.linked_accounts === 1 ? "account" : "accounts"} ·{" "}
            {money(access.monthly_subtotal_cents)}/month before applicable tax
            if you subscribe.
          </p>
          <p>You are not being billed during your free trial.</p>

          {access.billing_test_mode ? (
            <>
              <p role="status">
                Test payments only. No real charges are made and completing
                checkout does not activate paid access.
              </p>
              {access.checkout_available && (
                <>
                  <label htmlFor="billing-slots">Account slots</label>
                  <select
                    id="billing-slots"
                    value={quantity}
                    disabled={busy}
                    onChange={(e) => setQuantity(Number(e.target.value))}
                  >
                    {[1, 2, 3]
                      .filter((n) => n >= access.linked_accounts)
                      .map((n) => (
                        <option key={n} value={n}>
                          {n} {n === 1 ? "account" : "accounts"} ·{" "}
                          {money(n * access.unit_amount_cents)}/month
                        </option>
                      ))}
                  </select>
                  <p>
                    Monthly subscription in test mode, before applicable tax.
                    Cancellation takes effect at period end. Use Stripe test
                    payment details only.
                  </p>
                  <button
                    className="button small"
                    disabled={busy}
                    onClick={() => openBilling("/billing/checkout")}
                  >
                    Open test checkout ↗
                  </button>
                </>
              )}
              {access.portal_available && (
                <button
                  className="button small"
                  disabled={busy}
                  onClick={() => openBilling("/billing/portal")}
                >
                  Open test billing portal ↗
                </button>
              )}
              {error && <p role="alert">{error}</p>}
            </>
          ) : (
            <p>
              Paid access is $10 per linked WhatsApp account each month. Online
              checkout is not open yet. No payment details are collected here.
            </p>
          )}
          <p>
            Your trial is shared across all numbers in your workspace. Unlinking
            or reconnecting a number does not restart it.
          </p>
          <p>
            Retained data follows the existing expiry rules: up to 90 days from
            each message’s timestamp, or sooner for disappearing and deleted
            messages.
          </p>
          <a className="text-link" href="/settings">
            Manage or delete your accounts ↗
          </a>
        </section>
      </div>
    </>
  );
}
function Onboarding({
  onLinked,
  account,
}: {
  onLinked: (id: string) => void;
  account: string;
}) {
  const [phone, setPhone] = useState("");
  const [consent, setConsent] = useState(false);
  const [code, setCode] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  return (
    <>
      <p className="eyebrow">01 / LINK YOUR NUMBER</p>
      <h1>A connection that’s yours.</h1>
      <p className="page-intro">
        Use WhatsApp Messenger or Business. You’ll link Whatsup as another
        device. Your free week starts only after the first successful
        connection.
      </p>
      <div className="onboard-grid">
        <form
          className="panel"
          onSubmit={(e) => {
            e.preventDefault();
            setBusy(true);
            setError("");
            api<{ account_id: string }>("/accounts", {
              expected_phone: phone,
              whole_account_consent: consent,
              pair_code: code,
            })
              .then((r) => onLinked(r.account_id))
              .catch((e) => setError(e.message))
              .finally(() => setBusy(false));
          }}
        >
          <h2>Start with your number</h2>
          <label>
            Phone number, including country code
            <input
              type="tel"
              placeholder="+18095550123"
              value={phone}
              onChange={(e) => setPhone(e.target.value)}
              required
              pattern="\+[1-9][0-9]{6,14}"
            />
          </label>
          <div className="notice">
            <b>Whole-account access</b>
            <p>
              Whatsup can receive available direct chats, groups, followed
              Channels, contacts, and media references for this number. History
              is retained for up to 90 days. Completeness depends on your phone
              and WhatsApp.
            </p>
          </div>
          <label className="check">
            <input
              type="checkbox"
              checked={consent}
              onChange={(e) => setConsent(e.target.checked)}
              required
            />
            I understand and allow whole-account synchronization.
          </label>
          <label className="check">
            <input
              type="checkbox"
              checked={code}
              onChange={(e) => setCode(e.target.checked)}
            />
            Use a pairing code instead of QR.
          </label>
          {error && (
            <p role="alert" className="error-text">
              {error}
            </p>
          )}
          <button className="button" disabled={!consent || busy}>
            {busy ? "Creating connection…" : "Continue to pairing ↗"}
          </button>
        </form>
        <div>
          {account ? (
            <Pairing account={account} onConnected={() => {}} />
          ) : (
            <div className="panel pairing-placeholder">
              <span>◌</span>
              <h3>Your pairing code appears here</h3>
              <p>
                On your phone, open WhatsApp → Settings → Linked devices → Link
                a device.
              </p>
            </div>
          )}
          <div className="onboard-note">
            <b>Next: connect your agent</b>
            <p>
              Once your number is connected, add the MCP endpoint from
              Connections. Every agent starts with read access.
            </p>
            <a className="text-link" href="/connections">
              Go to Connections ↗
            </a>
          </div>
        </div>
      </div>
    </>
  );
}
function Pairing({
  account,
  onConnected,
}: {
  account: string;
  onConnected: () => void;
}) {
  const [status, setStatus] = useState<{
    state: string;
    status: {
      qr?: string;
      pair_code?: string;
      expires_at?: number;
      history_gap?: string;
    };
  } | null>(null);
  const [qr, setQr] = useState("");
  const [now, setNow] = useState(Date.now());
  useEffect(() => {
    setStatus(null);
    setQr("");
    if (!account) return;
    const stream = new EventSource("/api/v1/accounts/" + account + "/events");
    stream.addEventListener("status", (e) => {
      const value = JSON.parse(e.data);
      setStatus(value);
      if (value.state === "connected") onConnected();
    });
    stream.onerror = () =>
      setStatus(
        (s) =>
          s ?? {
            state: "Waiting for status. Reload if this continues.",
            status: {},
          },
      );
    const timer = setInterval(() => setNow(Date.now()), 1000);
    return () => {
      stream.close();
      clearInterval(timer);
    };
  }, [account]);
  const code = status?.status.qr;
  useEffect(() => {
    let live = true;
    setQr("");
    if (code)
      QRCode.toDataURL(code, {
        width: 256,
        margin: 2,
        color: { dark: "#073e35", light: "#ffffff" },
      }).then((q) => {
        if (live) setQr(q);
      });
    return () => {
      live = false;
    };
  }, [code]);
  const remaining = Math.max(
    0,
    (status?.status.expires_at ?? 0) - Math.floor(now / 1000),
  );
  return (
    <div className="panel pairing">
      <div className="panel-heading">
        <h2>Connection status</h2>
        <span className="status">
          {status?.state?.replaceAll("_", " ") ?? "Waiting for worker"}
        </span>
      </div>
      {qr && remaining > 0 && (
        <>
          <img
            src={qr}
            width="256"
            height="256"
            alt="WhatsApp linked-device pairing QR"
          />
          <p>
            Scan in WhatsApp → Linked devices.
            <br />
            Expires in {remaining}s
          </p>
        </>
      )}
      {status?.status.pair_code && remaining > 0 && (
        <>
          <code className="pair-code">{status.status.pair_code}</code>
          <p>Enter on your phone. Expires in {remaining}s</p>
        </>
      )}
      {!qr && !status?.status.pair_code && (
        <p>
          {status?.state === "connected"
            ? "Connected. Available history will arrive as WhatsApp supplies it."
            : "The worker will request a fresh pairing code. Keep your phone nearby."}
        </p>
      )}
      {!!status?.status.expires_at && remaining === 0 && (
        <p>Pairing code expired. Waiting for a fresh code.</p>
      )}
      {status?.status.history_gap && (
        <p className="notice">{status.status.history_gap}</p>
      )}
    </div>
  );
}
function Console({
  account,
  canSend,
  onError,
}: {
  account: string;
  canSend: boolean;
  onError: (e: string) => void;
}) {
  const [chats, setChats] = useState<Chat[]>([]);
  const [source, setSource] = useState<Source | null>(null);
  const [messages, setMessages] = useState<Message[]>([]);
  const [query, setQuery] = useState("");
  const [cursor, setCursor] = useState<string>();
  const [chatCursor, setChatCursor] = useState<string>();
  const [busy, setBusy] = useState(false);
  const [work, setWork] = useState<Work[]>([]);
  const [gap, setGap] = useState("");
  const [text, setText] = useState("");
  const [media, setMedia] = useState("");
  const [sendPending, setSendPending] = useState(false);
  const sendInFlight = useRef(false);
  const sendIntent = useRef<{ fingerprint: string; key: string } | null>(null);
  const loadSequence = useRef(0);
  useEffect(() => {
    let live = true;
    tool<Page<Chat>>("wa_list_chats", { account_id: account })
      .then((r) => {
        if (live) {
          setChats(r.items);
          setChatCursor(r.next_cursor);
        }
      })
      .catch((e) => onError(e.message));
    const refresh = () =>
      Promise.all([
        api<Page<Work>>("/accounts/" + account + "/jobs"),
        api<Page<Work>>("/accounts/" + account + "/outbox"),
      ])
        .then(([j, o]) => {
          if (live) setWork([...j.items, ...o.items].slice(0, 20));
        })
        .catch((e) => onError(e.message));
    refresh();
    const interval = setInterval(refresh, 15000);
    return () => {
      live = false;
      clearInterval(interval);
    };
  }, [account]);
  const load = async (next?: string) => {
    const sequence = ++loadSequence.current;
    setBusy(true);
    try {
      const r = await tool<Page<Message>>(
        query ? "wa_search_messages" : "wa_get_messages",
        {
          account_id: account,
          ...(source ? { source } : {}),
          ...(query ? { query } : {}),
          ...(next ? { cursor: next } : {}),
        },
      );
      if (sequence !== loadSequence.current) return;
      setMessages((old) => (next ? [...old, ...r.items] : r.items));
      setCursor(r.next_cursor);
      setGap(r.history_gap ?? "");
    } catch (e) {
      onError((e as Error).message);
    } finally {
      if (sequence === loadSequence.current) setBusy(false);
    }
  };
  useEffect(() => {
    setText("");
    setMedia("");
    sendIntent.current = null;
    setMessages([]);
    setCursor(undefined);
    if (source) void load();
  }, [source]);
  const queue = async (name: string, args: unknown) => {
    try {
      const r = await tool<{
        job_id?: string;
        operation_id?: string;
        state?: string;
        download_path?: string;
      }>(name, args);
      if (r.download_path) {
        window.location.assign(r.download_path);
      } else {
        setWork((old) => [
          {
            id: r.job_id ?? r.operation_id ?? "",
            state: r.state ?? "queued",
            kind: name,
          },
          ...old,
        ]);
      }
    } catch (e) {
      onError((e as Error).message);
    }
  };
  const send = async () => {
    if (sendInFlight.current || !source || !canSend) return;
    const payload = {
      account_id: account,
      source,
      ...(media ? { media_id: media, caption: text } : { text }),
    };
    const fingerprint = JSON.stringify(payload);
    if (sendIntent.current?.fingerprint !== fingerprint)
      sendIntent.current = { fingerprint, key: crypto.randomUUID() };
    sendInFlight.current = true;
    setSendPending(true);
    try {
      const result = await tool<{ operation_id: string; state: string }>(
        media ? "wa_send_media" : "wa_send_text",
        { ...payload, idempotency_key: sendIntent.current.key },
      );
      setWork((old) => [
        { id: result.operation_id, state: result.state, kind: "Direct send" },
        ...old.filter((w) => w.id !== result.operation_id),
      ]);
      setText("");
      setMedia("");
      sendIntent.current = null;
    } catch (e) {
      onError(
        (e as Error).message +
          ". Check Jobs & outbox. Retrying this unchanged message uses the same send key.",
      );
    } finally {
      sendInFlight.current = false;
      setSendPending(false);
    }
  };
  return (
    <>
      <div className="conversations">
        <section className="chat-list panel">
          <div className="panel-heading">
            <h2>Conversations</h2>
            <span>
              {chats.length}
              {chatCursor ? "+" : ""}
            </span>
          </div>
          <p className="caption">Personal · Groups · Channels</p>
          {chats.length ? (
            chats.map((c) => (
              <button
                className={
                  "chat " + (source?.id === c.source.id ? "selected" : "")
                }
                key={c.source.kind + c.source.id}
                onClick={() => setSource(c.source)}
              >
                <span className="avatar">
                  {(c.display_name || c.source.id).slice(0, 1).toUpperCase()}
                </span>
                <span>
                  <b>{c.display_name || c.source.id}</b>
                  <small>
                    {c.source.kind} · {c.source.id}
                  </small>
                </span>
                <span>›</span>
              </button>
            ))
          ) : (
            <div className="empty compact">
              <p>
                Conversations appear when WhatsApp provides account metadata or
                history.
              </p>
              <button
                onClick={() =>
                  tool<Page<Chat>>("wa_list_chats", { account_id: account })
                    .then((r) => {
                      setChats(r.items);
                      setChatCursor(r.next_cursor);
                    })
                    .catch((e) => onError(e.message))
                }
              >
                Refresh conversations ↻
              </button>
            </div>
          )}
          {chatCursor && (
            <button
              onClick={() =>
                tool<Page<Chat>>("wa_list_chats", {
                  account_id: account,
                  cursor: chatCursor,
                })
                  .then((r) => {
                    setChats((c) => [...c, ...r.items]);
                    setChatCursor(r.next_cursor);
                  })
                  .catch((e) => onError(e.message))
              }
            >
              More conversations
            </button>
          )}
        </section>
        <section className="message-panel panel">
          <form
            className="search"
            onSubmit={(e) => {
              e.preventDefault();
              void load();
            }}
          >
            <span>⌕</span>
            <input
              aria-label="Search messages"
              placeholder="Search your available history…"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
            />
            <button disabled={busy || (!source && !query)}>Search ↗</button>
          </form>
          {source && (
            <div className="source-heading">
              <div>
                <b>{source.id}</b>
                <small>{source.kind}</small>
              </div>
              <button
                onClick={() =>
                  queue("wa_load_history", { account_id: account, source })
                }
              >
                Load older history
              </button>
              <button
                onClick={() =>
                  queue("wa_get_avatar", { account_id: account, source })
                }
              >
                Get avatar
              </button>
            </div>
          )}
          <div className="messages">
            {busy && <p>Loading messages…</p>}
            {!messages.length && !busy && (
              <div className="empty compact">
                <span>◌</span>
                <h3>
                  {source
                    ? "No retained messages yet"
                    : "Find the thread you need."}
                </h3>
                <p>
                  {source
                    ? "Available messages will appear here as sync arrives."
                    : "Choose a conversation or search across this number."}
                </p>
              </div>
            )}
            {messages.map((m) => (
              <article
                className={"message " + (m.from_me ? "own" : "")}
                key={m.id}
              >
                <div>
                  <b>{m.from_me ? "You" : m.sender}</b>
                  <time>{new Date(m.timestamp).toLocaleString()}</time>
                </div>
                {!source && <small>{m.source.id}</small>}
                <p>{m.text || "[" + m.kind + "]"}</p>
                {m.media_id && (
                  <button
                    onClick={() =>
                      queue("wa_download_media", {
                        account_id: account,
                        media_id: m.media_id,
                      })
                    }
                  >
                    Download {m.kind} ↓
                  </button>
                )}
              </article>
            ))}
            {cursor && (
              <button disabled={busy} onClick={() => load(cursor)}>
                Load next page
              </button>
            )}
          </div>
          {gap && <p className="gap">◌ {gap}</p>}
          {source?.kind === "personal" && (
            <form
              className="composer"
              onSubmit={(e) => {
                e.preventDefault();
                void send();
              }}
            >
              <label>
                Direct message
                <textarea
                  aria-label="Direct message"
                  value={text}
                  onChange={(e) => setText(e.target.value)}
                  disabled={!canSend || sendPending}
                  placeholder={
                    canSend
                      ? "Write a message to this number…"
                      : "Enable sending for Web console in Connections."
                  }
                />
              </label>
              <div>
                <label className="file-button">
                  Attach media
                  <input
                    type="file"
                    disabled={!canSend || sendPending}
                    onChange={async (e) => {
                      const file = e.target.files?.[0];
                      if (!file) return;
                      try {
                        if (file.size > 33554432)
                          throw new Error("Maximum media size is 32 MiB");
                        const kind = file.type.startsWith("image/")
                          ? "image"
                          : file.type.startsWith("video/")
                            ? "video"
                            : file.type.startsWith("audio/")
                              ? "audio"
                              : "document";
                        const params = new URLSearchParams({
                          kind,
                          mime: file.type || "application/octet-stream",
                          filename: file.name,
                        });
                        const response = await fetch(
                          "/api/v1/accounts/" + account + "/media?" + params,
                          {
                            method: "POST",
                            headers: { "x-csrf-token": csrf },
                            body: file,
                          },
                        );
                        if (!response.ok) throw new Error("Upload failed");
                        setMedia((await response.json()).media_id);
                      } catch (e) {
                        onError((e as Error).message);
                      }
                    }}
                  />
                </label>
                <small>{media ? "Attachment ready" : "Maximum 32 MiB"}</small>
                <button
                  className="button small"
                  disabled={!canSend || sendPending || (!text.trim() && !media)}
                >
                  Send {media ? "media" : "text"} ↗
                </button>
              </div>
            </form>
          )}
        </section>
      </div>
      <section className="panel work">
        <div className="panel-heading">
          <h2>Jobs & outbox</h2>
          <span>Recent activity</span>
        </div>
        {work.length ? (
          <div className="work-list">
            {work.map((w) => (
              <div key={w.id}>
                <span>{w.kind?.replace("wa_", "") ?? "Direct send"}</span>
                <code>{w.id.slice(0, 8)}</code>
                <span className="status">{w.state}</span>
                {w.result?.download_path && (
                  <a href={w.result.download_path}>Download ↓</a>
                )}
                {w.result?.error && <small>{w.result.error}</small>}
              </div>
            ))}
          </div>
        ) : (
          <p className="caption">
            History requests, media downloads, and send outcomes appear here.
          </p>
        )}
        <p className="caption">
          Server acknowledgement is separate from delivered/read. Unknown sends
          need reconciliation; don’t repeat them with a new key.
        </p>
      </section>
    </>
  );
}
function Connections({
  grants,
  url,
  refresh,
  onError,
  expired,
}: {
  grants: Grant[];
  url: string;
  refresh: () => void;
  onError: (e: string) => void;
  expired: boolean;
}) {
  const [key, setKey] = useState("");
  const [label, setLabel] = useState("");
  const [client, setClient] = useState("Codex");
  const [copy, setCopy] = useState(false);
  const command =
    client === "Codex"
      ? `codex mcp add whatsup --url ${url}\ncodex mcp login whatsup`
      : client === "Claude Code"
        ? `claude mcp add --transport http whatsup ${url}`
        : url;
  return (
    <>
      <p className="eyebrow">CONTEXT FOR YOUR TOOLS</p>
      <h1>One endpoint. Your choice.</h1>
      <p className="page-intro">
        Authorize a client, then manage its access here. New connections are
        read-only.
      </p>
      <div className="panel setup">
        <div className="tabs">
          {[
            "Codex",
            "Claude Code",
            "Claude web / desktop",
            "ChatGPT Cloud",
          ].map((c) => (
            <button
              className={client === c ? "active" : ""}
              onClick={() => setClient(c)}
              key={c}
            >
              {c}
            </button>
          ))}
        </div>
        <h2>Connect {client}</h2>
        <p>
          {client === "Codex"
            ? "Run the commands below. Your CLI and app share MCP configuration on the same host."
            : client === "Claude Code"
              ? "Add the remote server, then open /mcp in Claude Code to authorize."
              : client === "ChatGPT Cloud"
                ? "Use your workspace’s private MCP plugin setup, with Streamable HTTP and this server URL. Workspace availability and OAuth registration must be verified before release."
                : "Add a custom connector in Claude settings with this URL, then authorize your Google account."}
        </p>
        <div className="code-block">
          <pre>{command}</pre>
          <button
            onClick={() =>
              navigator.clipboard
                .writeText(command)
                .then(() => setCopy(true))
                .catch(() =>
                  onError("Copy unavailable; select the command manually."),
                )
            }
          >
            {copy ? "Copied ✓" : "Copy"}
          </button>
        </div>
        <p className="caption">
          Read scope: wa:read · Sending additionally requires wa:send and the
          toggle below.
        </p>
      </div>
      <section className="panel">
        <div className="panel-heading">
          <h2>Authorized connections</h2>
          <span>{grants.filter((g) => !g.revoked_at).length} active</span>
        </div>
        {grants.map((g) => (
          <div className="grant" key={g.id}>
            <span className="avatar">
              {g.client_id === "__console__" ? "w" : "↗"}
            </span>
            <div>
              <b>{g.label}</b>
              <small>
                {g.revoked_at
                  ? "Revoked"
                  : g.client_id === "__console__"
                    ? "Your browser workspace"
                    : "Read access"}
              </small>
            </div>
            <label className="check">
              <input
                type="checkbox"
                checked={g.can_send && !g.revoked_at}
                disabled={!!g.revoked_at || (expired && !g.can_send)}
                onChange={(e) =>
                  api(
                    "/grants/" + g.id,
                    { can_send: e.target.checked },
                    "PATCH",
                  )
                    .then(refresh)
                    .catch((e) => onError(e.message))
                }
              />
              Allow sending
            </label>
            {g.client_id !== "__console__" && !g.revoked_at && (
              <button
                className="danger"
                onClick={() =>
                  api("/grants/" + g.id, undefined, "DELETE")
                    .then(refresh)
                    .catch((e) => onError(e.message))
                }
              >
                Revoke
              </button>
            )}
          </div>
        ))}
      </section>
      <form
        className="panel key-form"
        onSubmit={(e) => {
          e.preventDefault();
          api<{ key: string }>("/keys", { label })
            .then((r) => {
              setKey(r.key);
              setLabel("");
              refresh();
            })
            .catch((e) => onError(e.message));
        }}
      >
        <h2>Personal API keys</h2>
        <p>For REST scripts. Keys start read-only and can be revoked above.</p>
        <label>
          Key label
          <input
            value={label}
            maxLength={100}
            required
            onChange={(e) => setLabel(e.target.value)}
            placeholder="My reporting script"
          />
        </label>
        <button className="button small">Create key ↗</button>
        {key && (
          <div className="notice">
            <b>Copy this key now. It’s shown once.</b>
            <code className="secret">{key}</code>
            <button type="button" onClick={() => setKey("")}>
              I saved it · dismiss
            </button>
          </div>
        )}
      </form>
    </>
  );
}
function Settings({
  accounts,
  refresh,
  onError,
}: {
  accounts: Account[];
  refresh: () => void;
  onError: (e: string) => void;
}) {
  return (
    <>
      <p className="eyebrow">YOUR WORKSPACE</p>
      <h1>Keep control close.</h1>
      <section className="panel">
        <h2>History & retention</h2>
        <p>
          Available messages and attachments stay for up to 90 days from their
          message timestamp. Disappearing-message expiry can shorten that
          window. View-once content is skipped, and incoming deletions remove
          retained content.
        </p>
        <p>
          WhatsApp supplies history on its own terms. Gaps are explicit;
          connecting doesn’t guarantee a complete archive. Protocol credentials
          live separately in protected storage so sessions can reconnect.
        </p>
      </section>
      <section className="panel">
        <h2>Linked numbers</h2>
        {accounts.map((a) => (
          <div className="grant" key={a.id}>
            <div>
              <b>{a.phone ?? a.expected_phone}</b>
              <small>{a.state}</small>
            </div>
            <button
              className="danger"
              onClick={() => {
                if (
                  window.confirm(
                    "Unlink this number and delete its retained messages, media, and protocol credentials?",
                  )
                )
                  api("/accounts/" + a.id, undefined, "DELETE")
                    .then(refresh)
                    .catch((e) => onError(e.message));
              }}
            >
              Unlink & delete
            </button>
          </div>
        ))}
        {!accounts.length && <p>No numbers linked.</p>}
      </section>
      <section className="panel">
        <h2>Leave your workspace</h2>
        <p>
          Sign out of this browser, or revoke all connections and request
          removal of every linked number and its retained data.
        </p>
        <div className="actions">
          <button
            onClick={() =>
              api("/logout", {})
                .then(() => window.location.assign("/"))
                .catch((e) => onError(e.message))
            }
          >
            Sign out
          </button>
          <button
            className="danger"
            onClick={() => {
              if (
                window.confirm(
                  "Delete all linked accounts and revoke all connections? This cannot be undone.",
                )
              )
                api("/workspace", undefined, "DELETE")
                  .then(() => window.location.assign("/"))
                  .catch((e) => onError(e.message));
            }}
          >
            Delete workspace data
          </button>
        </div>
      </section>
    </>
  );
}

createRoot(document.getElementById("root")!).render(
  <React.StrictMode>
    <App />
  </React.StrictMode>,
);
