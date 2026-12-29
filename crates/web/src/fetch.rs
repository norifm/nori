//! The core's [`Transport`] over the worker's `fetch`.

use std::future::{poll_fn, Future};
use std::pin::pin;
use std::task::Poll;
use std::time::Duration;

use nori_core::transport::{Exchange, FailureKind, HttpHeader, Network, Transport, TransportError, TransportResponse};
use nori_tasks::{Local, OneThread, Tasks};
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::JsFuture;
use web_sys::{AbortController, ReadableStreamDefaultReader, ReadableStreamReadResult, Request, RequestInit, Response, WorkerGlobalScope};

/// The worker's `fetch`; `W` wakes the worker when a song's pushed bytes arrive (the player's
/// `ByteSource`), `()` where nothing plays.
pub struct Fetch<W = ()>(pub W);

/// The longest answer held. The whole module's memory grows with it and never shrinks.
const MAX_ANSWER: u64 = 64 << 20;

fn failed(kind: FailureKind, detail: &str) -> TransportError {
    TransportError::Failed { kind, detail: Some(detail.into()) }
}

/// A request's way to be called off, which calls it off when dropped: a request let go before its answer
/// is read (a timeout, a refusal, its caller gone) frees its connection, which the browser would otherwise
/// keep until the server is done.
pub(crate) struct Abort(AbortController);

impl Abort {
    pub(crate) fn new() -> Option<Self> {
        AbortController::new().ok().map(Self)
    }

    /// `init` called off with this.
    pub(crate) fn sign(&self, init: &RequestInit) {
        init.set_signal(Some(&self.0.signal()));
    }
}

impl Drop for Abort {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// `step`'s answer, or None when `wait` passes first.
pub(crate) async fn within<T>(wait: Duration, step: impl Future<Output = T>) -> Option<T> {
    let mut step = pin!(step);
    let mut timer = Local.sleep(wait);
    poll_fn(|cx| match step.as_mut().poll(cx) {
        Poll::Ready(v) => Poll::Ready(Some(v)),
        Poll::Pending => timer.as_mut().poll(cx).map(|_| None),
    })
    .await
}

/// The bytes at `x.url` as the worker's `fetch` answers them. A site that sends no CORS headers is
/// refused by the browser as an unreachable one would be; the page's own server asks it instead where it
/// carries such requests ([`page_route`]).
pub async fn fetch(x: Exchange) -> Result<TransportResponse, TransportError> {
    let mut headers: Vec<(String, String)> = x.headers.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    if let Some((_, Some(kind))) = x.payload() {
        headers.push(("Content-Type".into(), kind.into()));
    }
    let direct = fetch_at(&x, &x.url, &headers).await;
    let Err(TransportError::Failed { kind: FailureKind::Connect, .. }) = &direct else { return direct };
    // Only the Jellyfin server may receive the password or device token, even on a CORS failure.
    if x.same_origin_only || headers.iter().any(|(key, value)| key.eq_ignore_ascii_case("Authorization") && value.starts_with("MediaBrowser "))
        || (x.url.contains("/Audio/") && x.url.contains("&apiKey=")) {
        return direct;
    }
    let Some(route) = page_route(&x.url) else { return direct };
    let sent = serde_json::to_string(&headers).unwrap_or_default();
    match fetch_at(&x, &route, &[("X-Plugin-Headers".into(), sent)]).await {
        Ok(r) if r.headers.iter().any(|h| h.name.eq_ignore_ascii_case("x-plugin-http") && h.value == "1") => Ok(r),
        _ => direct,
    }
}

/// Where the page's server asks `url` for this worker (`/plugin-http`, as web/serve.py serves it, beside
/// this worker's place in dist/assets); None for the page's own origin, which the browser reads itself.
fn page_route(url: &str) -> Option<String> {
    let scope: WorkerGlobalScope = js_sys::global().unchecked_into();
    let route = web_sys::Url::new_with_base("../plugin-http", &scope.location().href()).ok()?;
    let target = web_sys::Url::new(url).ok()?;
    (target.origin() != route.origin()).then(|| format!("{}?to={}", route.href(), String::from(js_sys::encode_uri_component(url))))
}

/// `x` sent to `url` with `headers`. A request's own timeout limits the whole call (a held poll answers
/// only when there is news); without one, the answer and each part of its body come within the core's
/// read timeout, as on Android, so a stalled server fails the request.
async fn fetch_at(x: &Exchange, url: &str, headers: &[(String, String)]) -> Result<TransportResponse, TransportError> {
    let abort = Abort::new().ok_or_else(|| failed(FailureKind::Other, "The browser could not prepare the request"))?;
    let init = RequestInit::new();
    init.set_method(x.method().name());
    // Fetch hides Location on manual redirects. A credential-bearing body cannot safely follow one.
    if x.same_origin_only {
        init.set_redirect(web_sys::RequestRedirect::Error);
    }
    abort.sign(&init);
    if let Some((body, _)) = x.payload() {
        init.set_body(&js_sys::Uint8Array::from(body));
    }
    let req = Request::new_with_str_and_init(url, &init).map_err(|_| failed(FailureKind::Other, "The browser could not create the request"))?;
    for (k, v) in headers {
        let _ = req.headers().set(k, v);
    }
    if x.to_file.is_some() {
        return Err(failed(FailureKind::Other, "The browser keeps no files"));
    }
    let deadline_us = (x.timeout_ms > 0).then(|| Local.now_us() + i64::from(x.timeout_ms) * 1000);
    let stall = Duration::from_millis(nori_core::transport::net_policy().read_timeout_ms.into());
    let wait = || deadline_us.map_or(stall, |d| Duration::from_micros((d - Local.now_us()).max(0) as u64));
    let timed_out = || failed(FailureKind::Timeout, "The browser stopped waiting for the server");
    let scope: WorkerGlobalScope = js_sys::global().unchecked_into();
    let answer = within(wait(), JsFuture::from(scope.fetch_with_request(&req))).await.ok_or_else(timed_out)?
        .map_err(|_| failed(FailureKind::Connect, "The browser could not reach the server"))?;
    let answer: Response = answer.unchecked_into();
    let status = answer.status();
    let body_failed = || failed(FailureKind::Io, "The browser could not read the server response");
    let most = x.most.unwrap_or(MAX_ANSWER).min(MAX_ANSWER) as usize;
    // A Jam host asks for a bounded byte range. If the origin ignores Range, discard the
    // prefix as it streams past. Keeping the prefix in WASM would allocate up to the seek offset.
    let range = (matches!(status, 200 | 206) && x.most.is_some()).then(|| {
        let (start, end) = x.headers.get("Range")?.strip_prefix("bytes=")?.split_once('-')?;
        let (start, end) = (start.parse::<u64>().ok()?, end.parse::<u64>().ok()?);
        (end.checked_sub(start)?.checked_add(1)? == most as u64).then_some(start)
    }).flatten();
    let slice = range.filter(|&start| status == 200 && start > 0);
    let mut skip = slice.unwrap_or(0);
    let mut body = Vec::new();
    if let Some(stream) = answer.body() {
        let reader: ReadableStreamDefaultReader = stream.get_reader().unchecked_into();
        loop {
            let got: ReadableStreamReadResult = within(wait(), JsFuture::from(reader.read())).await.ok_or_else(timed_out)?.map_err(|_| body_failed())?.unchecked_into();
            if got.get_done().unwrap_or(false) {
                break;
            }
            let mut chunk = js_sys::Uint8Array::new(&got.get_value());
            if skip > 0 {
                let discard = skip.min(u64::from(chunk.length())) as u32;
                skip -= u64::from(discard);
                if discard == chunk.length() { continue }
                chunk = chunk.subarray(discard, chunk.length());
            }
            let at = body.len();
            if at + chunk.length() as usize > most {
                // Dropped with the rest unread, `abort` ends the download.
                if x.most.is_none() {
                    return Err(failed(FailureKind::Other, "The server's answer is too long"));
                }
                let chunk = chunk.subarray(0, (most - at) as u32);
                body.resize(most, 0);
                chunk.copy_to(&mut body[at..]);
                break;
            }
            body.resize(at + chunk.length() as usize, 0);
            chunk.copy_to(&mut body[at..]);
        }
    }
    // A browser keeps cookies itself and never shows them to a page, `set-cookie` among the headers.
    let mut headers = Vec::new();
    if let Ok(Some(entries)) = js_sys::try_iter(&answer.headers()) {
        for pair in entries.flatten() {
            let pair: js_sys::Array = pair.unchecked_into();
            if let (Some(name), Some(value)) = (pair.get(0).as_string(), pair.get(1).as_string()) {
                headers.push(HttpHeader { name, value });
            }
        }
    }
    // CORS may hide Content-Range on a successful single-range response. Content-Length
    // describes only this chunk. Keep the file size unknown and validate any visible range as usual.
    if let Some(start) = range.filter(|_| status == 206 && !body.is_empty() && !headers.iter().any(|h| h.name == "content-range")) {
        let end = start + (body.len() as u64 - 1);
        headers.push(HttpHeader { name: "content-range".into(), value: format!("bytes {start}-{end}/*") });
    }
    if let Some(start) = slice {
        let len = body.len() as u64;
        let total = headers.iter().find(|h| h.name == "content-length").and_then(|h| h.value.parse::<u64>().ok());
        if total.is_some_and(|size| start.saturating_add(len) < size && len < most as u64) {
            return Err(body_failed());
        }
        if body.is_empty() { return Ok(TransportResponse { status: 416, body, headers }) }
        let end = start + (len - 1);
        let size = total.map_or_else(|| "*".to_string(), |n| n.to_string());
        headers.retain(|h| h.name != "content-length" && h.name != "content-range");
        headers.push(HttpHeader { name: "content-range".into(), value: format!("bytes {start}-{end}/{size}") });
        return Ok(TransportResponse { status: 206, body, headers });
    }
    Ok(TransportResponse { status, body, headers })
}

#[async_trait::async_trait]
impl<W: Send + Sync> Transport for Fetch<W> {
    async fn get(&self, url: String, timeout_ms: u32) -> Result<TransportResponse, TransportError> {
        OneThread(fetch(Exchange { url, timeout_ms, ..Default::default() })).await
    }

    async fn send(&self, request: Exchange) -> Result<TransportResponse, TransportError> {
        OneThread(fetch(request)).await
    }

    fn address_changed(&self) {}

    fn network(&self) -> Network {
        Network::Unmetered
    }
}
