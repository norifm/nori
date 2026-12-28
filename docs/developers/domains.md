# Retire the old nori addresses

Keep control of `norifm.com` after the services move. A future registrant could serve scripts
on the old player's origin, read browser data left there, receive Support logins and open old
links containing Jam keys. Encryption protects sync contents, but cannot protect a browser
running a replacement player or hide connection metadata from a replacement relay.

Updated clients replace the old public HTTPS relay root when reading settings, backups,
groups and invitations. The group keeps its identity and keys. No reset or new pairing is
needed on the same installation. Private relay paths stay unchanged. Keep this input
compatibility after the old host stops serving requests.

## Move a browser to app.nori.fm

Give these instructions to listeners while both sites are still available.

1. Keep the old player open in its usual browser profile. Open [app.nori.fm](https://app.nori.fm/)
   in another tab. The browser treats these sites as different devices.
2. On the new site choose **Pair a device**. On a device that has your profiles, including the
   old tab, open **Settings → Your devices → Pair a device → Another device**. Enter the new
   site's code. Use the same relay on both sides. Check all three words and confirm on both
   screens. Cancel if the words differ or you see an unexpected group merge.
3. You can also sign in to your music server directly. Add any profiles excluded from sync
   separately. Select local folders again, reinstall trusted plugins and sign in again where
   required. Check settings, playlists and anything kept only on this device before moving on.
   For monthly Support, use **Sign in with your email** at [support.nori.fm](https://support.nori.fm/)
   with the address on your receipt. Verify access before clearing data. Moving sites does
   not cancel a subscription or transfer the old site's stamp book.
4. Reload the new site, play a song and check **Your devices**. Update bookmarks and reinstall
   any home screen shortcut. Once everything you need is available, choose **Your devices →
   Unpair this device** in the old tab. Confirm the new site still works with the old tab
   closed. Clear site data for **only** `app.norifm.com` afterward. Unpairing leaves sign-ins
   on that device. Keep the old data if something is missing.

Pairing shares eligible profiles. It cannot transfer the whole browser database (OPFS), folder
permissions and plugins (IndexedDB), local storage, service worker or caches. Keep access to
the old site throughout the move. Never pass a database, cookie, login or group key in a URL.
The web player has no full backup import. Native backups exclude pairing keys and private
relay credentials. Restoring settings preserves the receiving installation's own pairing.

## Retirement checklist

Count from the first stable release containing the migration. Months 9–10 are a review window.
Delay each cutoff if its checks fail.

### Before rollout

- [ ] In [norifm/nori-sync](https://github.com/norifm/nori-sync), verify `sync.norifm.com` and `sync.nori.fm`
  terminate TLS and upgrade WebSockets directly into the **same rooms and persistent storage**.
  Never redirect an upgrade or start a fresh namespace. Pair an old client with a new one in
  both directions, reconnect a sleeping member and check a kept copy, its off marker, a
  departure and a Jam across hosts. Keep supported protocol versions available. The
  [player workflow](../../.github/workflows/web.yml) checks the current host's protocol
  version only. That check cannot detect two separate sets of rooms.
- [ ] Check the [player routes](../../web/cloudflare/wrangler.toml), relay routes and any
  Cloudflare rules outside Git. Test old and new `/jam` and `/share` links, with and without
  the app installed. Preserve the fragment through redirects and keep it out of query strings
  and logs. Test both a fresh browser and a returning browser controlled by its service worker.
- [ ] Verify HTTPS 200 responses without redirects for `/.well-known/assetlinks.json` on
  **both app and both sync hosts**. Compare [the player file](../../web/cloudflare/.well-known/assetlinks.json)
  and the relay's file with each supported Android build's application ID and signing
  certificate. Test verified links on an upgrade and a fresh install.
- [ ] Check release, nightly and web build variables, especially `NORI_SUPPORT_URL` set to
  `https://support.nori.fm`. Verify the [live Worker](../../support/worker/wrangler.jsonc)
  still serves both addresses. Check Stripe's existing portal configurations, default return
  URLs and payment domains. The Worker reuses configurations already in Stripe.
- [ ] Inventory apex and www redirects, mail and recovery addresses, downloads, update feeds,
  client allowlists and third-party callbacks outside this checkout. Move current links to
  [nori.fm](https://nori.fm/) and publish the browser steps in the
  [listener guides](https://github.com/norifm/nori.fm) and release notes.

### Months 1–6

- [ ] Keep the old player accessible. Allow the new origin in music server CORS rules.
  Check only aggregate counts by hostname and route type for legacy visits, upgrades, API
  calls and returns. Avoid recording room names, request bodies, full URLs or user identifiers.
- [ ] On `support.norifm.com`, keep the [Support exceptions](support.md#deploy-the-service)
  for existing sessions, forms, API POSTs, preflights and checkout or portal returns.
  Include the old player's `#/support/paid`
  return and the Worker's `/done`. Test the Stripe email portal as a recovery path.
  Stop issuing or renewing old sessions before starting their expiry clock. The host-only
  `nori_login` cookie can last **400 days** after the last issuance, longer than the target
  window. App logins sent by older binaries have no such browser expiry.

### Months 7–8

- [ ] Review legacy use by service. Announce proposed cutoff dates and send migration
  reminders. Check infrequently used devices and older supported releases. Keep a rollback
  configuration for each hostname and its TLS certificate.
- [ ] Test retiring each route separately in staging. Reopen an installed web player with
  cached data and test a pending checkout return. Rehearse restoring the old routes if
  users lose access, pairing fails across versions or either relay stops delivering updates.

### Months 9–10 and later

- [ ] Retire each service separately after its users have a tested alternative and a sustained
  quiet period covering offline and billing cycles. Keep legacy WebSockets while supported
  clients still use them. Keep Support until sessions, old app requests and returns are
  accounted for. A calendar deadline alone cannot establish either condition.
- [ ] After the browser migration window, test a reversible redirect for the old player.
  The [service worker](../../web/src/sw.ts) can answer a navigation from cache before it
  ever reaches the redirect. Keep `/sw.js` available on the old origin for an update that
  releases those navigations. Keep a way back to recover data while testing. Preserve old
  link routing for as long as published links should work.
- [ ] When ready to drop old Android links, first ship a release removing the old hosts from
  the [manifest](../../android/app/src/main/AndroidManifest.xml). Allow time for upgrades
  before withdrawing their association files. Older Android versions can fail verification
  for every host when one is missing. Recheck both current hosts before removing old routes.
- [ ] Remove unused custom domains and DNS records together to avoid dangling records.
  Retain registration, renewal alerts and account protection. Old links, offline clients,
  cookies and uncleared browser storage can outlive every observed request.
