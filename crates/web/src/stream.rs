//! Songs' bytes over the worker's `fetch`, streamed: each loader's fetching runs as a task on the
//! worker's event loop, asks for the range it wants and pushes each chunk of the response body as it
//! comes ([`Filling`]).

use std::future::poll_fn;

use js_sys::Uint8Array;
use nori_engine::{Filling, Next, OpenError};
use nori_tasks::{Local, Tasks};

use crate::fetch::within;
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::JsFuture;
use web_sys::{AbortController, ReadableStreamDefaultReader, ReadableStreamReadResult, Request, RequestInit, Response, WorkerGlobalScope};

/// Runs a loader's fetching as a task of the worker's; `wake` is called whenever bytes arrived.
pub fn push(fill: Filling, wake: impl Fn() + 'static) {
    wasm_bindgen_futures::spawn_local(run(fill, wake));
}

/// A response body being read, and how to call its request off.
struct Open {
    reader: ReadableStreamDefaultReader,
    abort: AbortController,
}

impl Drop for Open {
    fn drop(&mut self) {
        self.abort.abort();
    }
}

/// Runs one loader's fetching until its song is let go.
async fn run(mut fill: Filling, wake: impl Fn()) {
    let mut body: Option<Open> = None;
    loop {
        let next = poll_fn(|cx| {
            let next = fill.poll_next(cx);
            if !fill.open() {
                body = None;
            }
            next
        })
        .await;
        let rest = match next {
            Next::Open(from) => match ask(fill.url(), from).await {
                Ok((open, start, len)) => {
                    body = Some(open);
                    fill.opened(from, Ok((start, len)))
                }
                Err(e) => fill.opened(from, Err(e)),
            },
            Next::Read(from) => match &body {
                Some(open) => match read(&open.reader).await {
                    Ok(Some(bytes)) => fill.took(from, Ok(&bytes)),
                    Ok(None) => fill.took(from, Ok(&[])),
                    Err(e) => fill.took(from, Err(e)),
                },
                None => fill.took(from, Err("The audio request was let go".into())),
            },
            Next::Wait | Next::Stop => return,
        };
        if !fill.open() {
            body = None;
        }
        wake();
        if let Some(d) = rest {
            Local.sleep(d).await;
        }
    }
}

/// Asks for `url` from byte `from`: the body, where it starts and the resource's length.
async fn ask(url: &str, from: u64) -> Result<(Open, u64, Option<u64>), OpenError> {
    let abort = AbortController::new().map_err(|_| OpenError::Refused("The browser could not prepare the audio request".into()))?;
    let init = RequestInit::new();
    init.set_signal(Some(&abort.signal()));
    let req = Request::new_with_str_and_init(url, &init).map_err(|_| OpenError::Refused("The browser could not create the audio request".into()))?;
    if from > 0 {
        let _ = req.headers().set("Range", &format!("bytes={from}-"));
    }
    let scope: WorkerGlobalScope = js_sys::global().unchecked_into();
    let answer: Response = within(stall(), JsFuture::from(scope.fetch_with_request(&req))).await.ok_or(OpenError::TimedOut)?
        .map_err(|_| OpenError::Failed("The browser could not reach the audio source".into()))?.unchecked_into();
    let range = answer.headers().get("Content-Range").ok().flatten();
    let (start, len) = match answer.status() {
        200 => (0, answer.headers().get("Content-Length").ok().flatten().and_then(|l| l.parse().ok())),
        206 => content_range(range.as_deref()).ok_or_else(|| OpenError::Refused("The partial audio response has no valid Content-Range header".into()))?,
        416 => return Err(OpenError::PastEnd { len: range.as_deref().and_then(|r| r.strip_prefix("bytes */")).and_then(|n| n.parse().ok()) }),
        status => return Err(OpenError::Status(status)),
    };
    if answer.headers().get("Content-Type").ok().flatten().as_deref().is_some_and(nori_core::stream::is_stream_error_type) {
        abort.abort();
        return Err(OpenError::stream_response());
    }
    let stream = answer.body().ok_or_else(|| OpenError::Refused("The audio response had no body".into()))?;
    let reader: ReadableStreamDefaultReader = stream.get_reader().unchecked_into();
    Ok((Open { reader, abort }, start, len))
}

/// `bytes 100-199/5000` as its first byte and the whole length.
fn content_range(range: Option<&str>) -> Option<(u64, Option<u64>)> {
    let (span, len) = range?.strip_prefix("bytes ")?.split_once('/')?;
    let start = span.split_once('-')?.0.parse().ok()?;
    Some((start, len.parse().ok()))
}

/// The engine's wait for a song's answer and each next byte ([`nori_engine::Waits`]).
fn stall() -> std::time::Duration {
    std::time::Duration::from_millis(nori_engine::Waits::default().stall_ms)
}

/// The body's next chunk; None at its end.
async fn read(reader: &ReadableStreamDefaultReader) -> Result<Option<Vec<u8>>, String> {
    let got: ReadableStreamReadResult = within(stall(), JsFuture::from(reader.read())).await.ok_or("The audio source stopped sending")?
        .map_err(|_| "The browser lost the audio stream".to_string())?.unchecked_into();
    if got.get_done().unwrap_or(false) {
        return Ok(None);
    }
    Ok(Some(Uint8Array::new(&got.get_value()).to_vec()))
}
