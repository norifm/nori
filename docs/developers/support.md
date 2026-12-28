# Supporting nori

To change the amounts, currency defaults or payment history, start in
[the Rust core](../../crates/core/src/support.rs). To change how nori talks to Stripe,
edit the [Cloudflare Worker](../../support/worker/src/index.ts). The Worker also serves
the [browser version of the Support page](https://support.nori.fm).

Listeners can give once or monthly. Each successful payment adds a stamp to their history.
The app and website use the same service, but they can have separate Stripe customer records.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="diagrams/support-payment-dark.svg">
  <img alt="A payment through the support service" src="diagrams/support-payment.svg">
</picture>

## The parts

| Component | Responsibility |
| --- | --- |
| `crates/core/src/support.rs` | Validate amounts, generate stamps (`support_stamps`) and call the service (`support_start`, `support_stop`). |
| `support` setting (`Supporter`) | Save the login, payment dates, monthly status and cancellation date. Backups include this setting. |
| `crates/host/src/support.rs` | Format amounts and currency names in English, select a country default and start browser Checkout. |
| `support/worker/src/index.ts` | Serve the web page and API. `wrangler.jsonc` configures the two deployments. |

The clients render their own screens. See `SupportScreen.kt` on Android, `Support.svelte` and
`crates/web/src/support.rs` on web, `iphone/App/Pages/Support.swift` and `crates/ios/src/support.rs` on iPhone,
`crates/cli/src/support.rs` in the terminal and the desktop UI.

Each currency has five suggested amounts for each payment frequency. **Other** accepts
amounts between the minimum and maximum. The default is the local currency if supported,
euros in the euro area or US dollars elsewhere. A stamp uses the season on the date of the
payment in the listener's hemisphere. Its timestamp determines the rotation (up to 7°) so
the stamp looks the same on every device.

The core generates `support/worker/src/offered.json` with the amounts, country defaults,
season dates and colors. If `the_worker_offers_what_the_core_does` fails after changing these
values, regenerate the file with `NORI_BLESS=1 cargo test -p nori-core worker_offers`.

## What the service keeps

Stripe stores the records. The Worker has no database.

- The first payment creates a Stripe customer and a login of the form `<customer id>.<secret>`.
  The Worker checks the secret against its SHA-256 hash in the customer's `nori_key` metadata.
- Apps save the login in `support`. In a browser, `POST /give` sets the `nori_login` cookie
  (`HttpOnly`, `Secure`, `SameSite=Lax`, 400 days). An invalid login clears the cookie and
  returns the page to its initial state.
- The Worker creates the `nori-support` product on demand. Monthly amounts are prices for
  that product. It also creates three portal configurations, identified by `nori` metadata.
  Both `stop` and `login` allow cancellation at the end of the paid period. The `login`
  configuration also supports signing in with a receipt email and a code if the saved
  login is gone. The third configuration, `manage`, opens the customer portal.

### Payment history and receipts

When the browser page or `/stamps` requests the history, `paidBy` lists successful payments,
skips refunded charges and sorts payment times from oldest to newest.

The first payment can supply a billing email after the customer record was created.
If the customer had no email when the lookup started, the Worker saves the first billing
email it finds on the customer. For each eligible charge with a billing email and no
`receipt_email`, it sets that field to the charge's own email. This requests any missing
receipts. Test mode doesn't send them.

## The service's requests

Apps send JSON in POST requests and receive JSON responses. Browser redirects use
`GET /done`. For HTML forms, see [The page](#the-page).

| Request | Input | Response |
|---|---|---|
| `POST /start` | `currency`, `amount`, `monthly`, `login`, `in`, `season` | `login`, and `secret` or `url` |
| `POST /stamps` | `login` | `paid`, `monthly`, `ends` |
| `POST /manage` | `login` | `url` of Stripe's customer portal |
| `POST /stop` | `login`, `in: "app"` | `ends`, `months` |
| `POST /keep` | `login` | An empty object |
| `GET /done` | `paid=1&season=…` or `left=1` in the query | An HTML page |

Send `amount` in minor currency units. `/start` creates a customer if you omit `login`.
Pass the app's `season` for the stamp artwork. Choose `in` according to the payment UI.

- `app` creates a PaymentIntent for a one-time contribution or an incomplete monthly
  subscription. Pass the returned `secret` to the Stripe sheet or form.
- `browser` creates a Checkout session. Open its `url` in a browser. The service sets
  `managed_payments[enabled]=false` because Managed Payments requires a product tax code.

**Payment history.** `/stamps` returns successful, unrefunded payments as Unix timestamps,
oldest first. `monthly` is true for a renewing subscription. When a cancellation is
scheduled, `ends` contains the end of the paid period. Otherwise it is null.

**Cancellation.** Send `in: "app"` to `/stop` to cancel at the end of the paid period.
The response includes the end date and the number of paid months, calculated from invoices.
Older clients omit `in` and receive a portal URL. Call `/keep` to cancel a pending stop.

**Return from Stripe.** `/done` displays the season’s stamp after payment, an empty slot
after an abandoned checkout or a return link after a portal visit. `on=page` sends visitors
back to the web form.

### When a request fails

| Status | `error` | Cause |
|---:|---|---|
| 401 | `login` | No login, an unknown one, or a wrong secret |
| 409 | `currency` | A monthly payment runs in another currency |
| 400 | `failed` | The body is not JSON, or a field is invalid |
| 404 | `failed` | No monthly payment to stop or keep |
| 502 | `failed` | Stripe refused the request |

If `/start` returns 409, check the currency of the active subscription. Stripe restricts
customers with open subscriptions to one currency. Before starting a subscription, the
Worker cancels unpaid subscriptions left by earlier attempts.

## The page

`GET /` renders the stamp book and payment form. The page uses the system color scheme,
`request.cf.country` for the currency and `request.cf.latitude` for the season.
A valid cookie loads that browser's payment history. People who paid in the app can use
the separate portal sign-in link.

For active monthly support, show the amount, **Card and receipts** and **Stop**.
After cancellation, show the end date and **Keep going**.

CSS switches the suggested amounts and **Give** label when the visitor selects **Every month**.
Changing currency reloads the page with the currency in the query string. With JavaScript
disabled, use **Change currency** to submit the selection.

| Request | Form fields | Redirect |
|---|---|---|
| `POST /give` | `currency`, `every=month` or none, `once` and `month` (an index or `other`), `other` | 303 to Checkout, with the login cookie |
| `POST /monthly/stop` | None | 303 to the page |
| `POST /monthly/keep` | None | 303 to the page |
| `POST /monthly/card` | None | 303 to Stripe's portal, which returns to the page |

`/give` starts browser checkout using the cookie’s login or a new customer. Successful
payments return through `/done`. Canceling returns to the form. If the amount falls outside
the currency’s limits or Checkout fails to start, show the error on the form.
`/monthly/stop` and `/monthly/keep` use the same operations as the in-app controls.

Form submissions require an `Origin` matching the Worker’s origin. A mismatch or missing
header returns 403. The login cookie also uses `SameSite=Lax`.

## How each client pays

The core’s `PayIn` selects the payment flow. Refresh `/stamps` only while the Support page
is open. If new payments appeared after the page opened, animate the newest stamp once.

| Client | Payment UI | When to refresh |
|---|---|---|
| Android outside F-Droid | Stripe PaymentSheet with Google Pay | When the sheet completes |
| F-Droid | Settings opens [Support nori](https://support.nori.fm/) in the browser | The browser keeps the session |
| Web | Link Authentication Element and Payment Element | After payment or a bank redirect to `#/support/paid` |
| Desktop | Checkout in a browser | When the window regains focus |
| Terminal | Checkout link and QR code | When the terminal regains focus |
| iPhone | Checkout in Safari or a QR code for another device | When the app returns to the foreground |

Android’s PaymentSheet requires an email through `BillingDetailsCollectionConfiguration`. Checkout asks
for one if the customer has none. Some Payment Element methods skip email collection, so
the web client passes the separate email field as the billing email.

Use `support_stop` for **Stop** and `support_keep` for **Keep going**. Persist the end
date in `Supporter::ends` so the page can show when support expires.

## Give a build its Support page

Set both variables before compiling Rust for in-app support. If either is missing,
`support_service()` returns `None` and clients hide the page. F-Droid always links directly
to the website and needs neither variable.

| Variable | Value |
|---|---|
| `NORI_SUPPORT_URL` | Worker base URL |
| `NORI_STRIPE_KEY` | Stripe publishable key. A `pk_test_` key also enables the Google Pay test environment. |

Nightly, release, host release and web workflows require both repository variables.
`tools/host-release/build.py` forwards them to Docker.
Gradle tracks both as Rust build inputs, so changing either triggers a rebuild.

## Deploy the service

Run Wrangler from `support/worker`. The default deployment, `nori-support`, uses Stripe
test mode. For a first deployment, set the secret when Wrangler prompts for it.

```sh
cd support/worker
npx wrangler@4 deploy
npx wrangler@4 secret put STRIPE_SECRET
```

For the production service (`nori-support-live` at `https://support.nori.fm`),
add `--env live` to each Wrangler command. Only set the secret on initial deployment or
when rotating keys.

Keep the legacy hostname on the same live Worker. Cloudflare redirects new visits to
`support.nori.fm` but leaves existing `nori_login` sessions, checkout returns and API requests
on their original host. A browser cannot send that cookie across domains.

The live key is a restricted key. It has write access to Customers, PaymentIntents, Products, Checkout
Sessions, Customer portal, Prices, Subscriptions and Charges (to send a first payment's receipt). It has
read access to Invoices, and no other access.

## Try it

1. Build with the test deployment's address and a `pk_test_` key.
2. Pay with Stripe's test card `4242 4242 4242 4242`, with any future date and any CVC.

To try the page without deploying, run it on your computer from `support/worker`. Put
`STRIPE_SECRET=sk_test_…` in a file outside the repository and run
`npx wrangler@4 dev --local --env="" --env-file <file>`. Then open `http://127.0.0.1:8787/`.

To set the stamp book directly on an Android debug build, use the test bridge:

```sh
tools/app.sh set support '{"login":"","paid":[1775822400],"monthly":false}'
```
