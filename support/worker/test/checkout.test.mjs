// The Worker over a stand-in for Stripe: what a hosted Checkout session is asked for, what released apps still
// get, and that only Stripe's payments make seals.
import assert from "node:assert/strict";
import { registerHooks } from "node:module";
import test from "node:test";

// Wrangler bundles offered.json as a module; Node asks for its type.
registerHooks({ load: (url, context, next) => next(url, url.endsWith(".json") ? { ...context, importAttributes: { type: "json" } } : context) });
const { default: worker } = await import("../src/index.ts");

const ORIGIN = "https://support.example";
let asked = [];
let payments = [];
globalThis.fetch = async (url, { method, body }) => {
  const path = new URL(url).pathname.replace("/v1/", "");
  const form = Object.fromEntries(body ?? []);
  asked.push({ method, path, form });
  const answers = {
    "customers": () => customer = { id: "cus_1", metadata: { nori_key: form["metadata[nori_key]"] } },
    "customers/cus_1": () => customer,
    "products/nori-monthly-tip": () => ({ id: "nori-monthly-tip" }),
    "checkout/sessions": () => ({ url: "https://checkout.stripe.com/c/1" }),
    "payment_intents": () => (method === "POST" ? { client_secret: "pi_secret" } : { data: payments }),
    "subscriptions": () => (method === "POST" ? { latest_invoice: { confirmation_secret: { client_secret: "sub_secret" } } } : { data: [] }),
  };
  return Response.json(answers[path]());
};
let customer;

const post = async (path, body, env = {}) => (await worker.fetch(new Request(ORIGIN + path, { method: "POST", body: JSON.stringify(body) }), { STRIPE_SECRET: "sk_test_x", ...env })).json();
const start = async (more, env) => {
  asked = [];
  const answer = await post("/start", { currency: "eur", amount: 500, monthly: false, login: null, in: "browser", season: "winter", ...more }, env);
  return { answer, session: asked.find((a) => a.path === "checkout/sessions")?.form };
};

test("a payment is described as an optional tip, monthly without the submit type Stripe refuses", async () => {
  const once = (await start({})).session;
  assert.equal(once.submit_type, "pay");
  assert.equal(once["line_items[0][price_data][product_data][name]"], "Voluntary tip for nori");
  const monthly = (await start({ monthly: true })).session;
  assert.equal(monthly.submit_type, undefined);
  for (const s of [once, monthly]) {
    assert.match(s["custom_text[submit][message]"], /optional/);
    assert.equal(s["adaptive_pricing[enabled]"], "false", "charged in the currency chosen in nori");
  }
});

test("the payment method configuration goes to Checkout alone, and only where it is set", async () => {
  const env = { PAYMENT_METHOD_CONFIGURATION: "pmc_1" };
  for (const monthly of [false, true]) {
    assert.equal((await start({ monthly }, env)).session.payment_method_configuration, "pmc_1");
    assert.equal((await start({ monthly }, { PAYMENT_METHOD_CONFIGURATION: "" })).session.payment_method_configuration, undefined);
    // Released Android apps pay in their own sheet, which must not get Google Pay from it.
    const { answer, session } = await start({ monthly, in: "app" }, env);
    assert.equal(answer.secret, monthly ? "sub_secret" : "pi_secret");
    assert.equal(session, undefined);
    assert.ok(!JSON.stringify(asked).includes("pmc_1"));
  }
});

const page = async (url) => (await worker.fetch(new Request(url), {})).text();

test("only nori's Android apps get an intent, and only success tries to open it automatically", async () => {
  for (const [app, opens] of [["dev.nori.music", true], ["dev.nori.music.nightly", true], ["fm.nori.nori", false], [undefined, false], ["dev.nori.music.unknown", false], ["com.example.other", false], ["dev.nori.music;S.x=y", false]]) {
    const { session } = await start({ app });
    for (const url of [session.success_url, session.cancel_url]) {
      const html = await page(url);
      assert.equal(html.includes(`intent://support#Intent;scheme=nori;package=${app};end`), opens, `${app} ${url}`);
      assert.equal(html.includes("Back to nori"), opens);
      assert.equal(html.includes("location.replace("), opens && url === session.success_url);
      assert.ok(!html.includes("seal stamped"), "the player stamps its own seal");
      if (url === session.success_url) assert.doesNotMatch(html, /Thank|<svg|your seal/);
      else assert.match(html, /Nothing was paid/);
    }
  }
  assert.ok(!(await page(`${ORIGIN}/done?paid=1&app=com.example.other`)).includes("intent:"), "nor one written into the address");
});

test("the web player can close its Checkout tab without a second thank-you", async () => {
  for (const monthly of [false, true]) {
    const { session } = await start({ app: "web", monthly });
    for (const url of [session.success_url, session.cancel_url]) {
      const html = await page(url);
      assert.match(html, /Back to nori/);
      assert.match(html, /window\.close\(\)/);
      assert.match(html, /Switch back to the nori tab/);
      assert.doesNotMatch(html, /intent:|Thank|seal stamped|your seal/);
    }
  }
});

test("a tip from the standalone website gets its thank-you animation on the website", async () => {
  for (const every of ["once", "month"]) {
    asked = [];
    const result = await worker.fetch(new Request(ORIGIN + "/give", {
      method: "POST", headers: { Origin: ORIGIN }, body: new URLSearchParams({ currency: "USD", every }),
    }), { STRIPE_SECRET: "sk_test_x" });
    assert.equal(result.status, 303);
    const session = asked.find((a) => a.path === "checkout/sessions").form;
    assert.equal(session.cancel_url, ORIGIN + "/");
    const html = await page(session.success_url);
    assert.match(html, /seal stamped/);
    assert.match(html, /<h1>Thank you<\/h1>/);
    assert.match(html, /href="\/">Support nori/);
    assert.doesNotMatch(html, /intent:|<script>/);
  }
});

test("only payments that went through and stand make seals", async () => {
  const { answer } = await start({});
  payments = [
    { id: "4", created: 40, status: "succeeded" },
    { id: "3", created: 30, status: "processing" },
    { id: "2", created: 20, status: "requires_payment_method" },
    { id: "1", created: 10, status: "succeeded", latest_charge: { refunded: true } },
    { id: "0", created: 5, status: "succeeded", latest_charge: { refunded: false } },
  ];
  assert.deepEqual((await post("/stamps", { login: answer.login })).paid, [5, 40]);
  assert.deepEqual(await post("/stamps", { login: "cus_1.guess" }), { error: "login" });
});
