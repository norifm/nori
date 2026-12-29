//! Songs' bytes over the worker's `fetch`, streamed: each loader's fetching runs as a task on the
//! worker's event loop, asks for the range it wants and pushes each chunk of the response body as it
//! comes ([`Filling`]), a radio station's alike ([`Tuning`]).

use std::future::poll_fn;

use futures_util::future::{AbortHandle, AbortRegistration, Abortable};
use js_sys::Uint8Array;
use nori_engine::{answer_span, Cancel, Filling, Next, OpenError, Tuning};
use nori_tasks::{Local, Tasks};

use crate::fetch::{within, Abort};
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::JsFuture;
use web_sys::{Headers, ReadableStreamDefaultReader, ReadableStreamReadResult, Request, RequestInit, Response, WorkerGlobalScope};

/// Dropping the pending fetch or open body aborts its browser request, even mid-read.
fn stopped(cancel: &Cancel) -> AbortRegistration {
    let (stop, stopped) = AbortHandle::new_pair();
    cancel.on_cancel(move || stop.abort());
    stopped
}

/// Runs a loader's fetching as a task of the worker's; `wake` is called whenever bytes arrived.
pub fn push(mut fill: Filling, wake: impl Fn() + 'static) {
    wasm_bindgen_futures::spawn_local(async move {
        // A far seek calls off the old read but keeps the loader for the new range.
        while let Next::Open(from) = poll_fn(|cx| fill.poll_next(cx)).await {
            let stop = stopped(fill.cancel());
            if Abortable::new(run(&mut fill, from, &wake), stop).await.is_ok() {
                break;
            }
        }
    });
}

/// A response body being read, and its request, called off when this goes.
struct Open {
    reader: ReadableStreamDefaultReader,
    _abort: Abort,
}

/// Runs one loader's fetching until its song is let go or a seek interrupts it.
async fn run(fill: &mut Filling, from: u64, wake: impl Fn()) {
    let mut body: Option<Open> = None;
    let mut peer = None;
    let mut next = Next::Open(from);
    loop {
        let rest = match next {
            Next::Open(from) => match fill.at() {
                Ok(url) if url.starts_with("nori-peer:") => {
                    peer = fill.peer_song(&url);
                    match &peer {
                        Some(song) => match song.read(from).await {
                            Ok((bytes, total)) => {
                                let rest = fill.opened(from, Ok((from, total)));
                                if fill.open() { fill.took(from, Ok(&bytes)) } else { rest }
                            }
                            Err(nori_core::remote::PeerFailure::Denied) => fill.opened(from, Err(OpenError::Refused("Jam range denied".into()))),
                            Err(_) => fill.opened(from, Err(OpenError::Failed("Jam peer unavailable".into()))),
                        },
                        None => fill.opened(from, Err(OpenError::Failed("Jam peer gone".into()))),
                    }
                }
                Ok(url) => match ask(&url, from).await {
                    Ok((open, start, len)) => {
                        body = Some(open);
                        fill.opened(from, Ok((start, len)))
                    }
                    Err(e) => {
                        let e = fill.meant(e).await;
                        fill.opened(from, Err(e))
                    }
                },
                Err(e) => fill.opened(from, Err(e)),
            },
            Next::Read(from) if peer.is_some() => {
                let Some(song) = &peer else { return };
                match song.read(from).await {
                    Ok((bytes, _)) => fill.took(from, Ok(&bytes)),
                    Err(_) => fill.took(from, Err("Jam peer disconnected".into())),
                }
            }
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
            peer = None;
            body = None;
        }
        wake();
        if let Some(d) = rest {
            Local.sleep(d).await;
        }
        next = poll_fn(|cx| {
            let next = fill.poll_next(cx);
            if !fill.open() || matches!(next, std::task::Poll::Ready(Next::Open(_))) {
                peer = None;
                body = None;
            }
            next
        })
        .await;
    }
}

/// Runs a radio station's connection as a task of the worker's, as [`push`] does a song's.
pub fn push_live(tuning: Tuning, wake: impl Fn() + 'static) {
    let stop = stopped(tuning.cancel());
    wasm_bindgen_futures::spawn_local(async move {
        let _ = Abortable::new(run_live(tuning, wake), stop).await;
    });
}

async fn run_live(mut tuning: Tuning, wake: impl Fn()) {
    let mut body: Option<Open> = None;
    loop {
        let rest = match poll_fn(|cx| tuning.poll_next(cx)).await {
            Next::Open(_) => {
                let answer = match tuning.at() {
                    Ok(url) => match with_icy(&url).await {
                        // The listener may have left while we waited for the station.
                        _ if tuning.stopped() => return,
                        Some((open, every)) => Ok((open, Some(every))),
                        None => request(&url, None).await.map(|(open, _)| (open, None)),
                    },
                    Err(e) => Err(e),
                };
                tuning.opened(answer.map_err(|e| e.to_string()).map(|(open, every)| {
                    body = Some(open);
                    every
                }))
            }
            Next::Read(_) => match &body {
                Some(open) => match read(&open.reader).await {
                    Ok(got) => tuning.took(Ok(got.as_deref().unwrap_or_default())),
                    Err(e) => tuning.took(Err(e)),
                },
                None => tuning.took(Err("The station's connection was let go".into())),
            },
            Next::Wait | Next::Stop => return,
        };
        if !tuning.open() {
            body = None;
        }
        wake();
        if let Some(d) = rest {
            Local.sleep(d).await;
        }
    }
}

/// Announcements need a station that lets the browser send the ICY header and read how often
/// they come. Otherwise the player needs a plain request.
async fn with_icy(url: &str) -> Option<(Open, usize)> {
    let (open, headers) = request(url, Some(("Icy-MetaData", "1"))).await.ok()?;
    let every = headers.get("icy-metaint").ok()??.trim().parse().ok()?;
    Some((open, every))
}

/// A station's answer to one request, with `header` if any.
async fn request(url: &str, header: Option<(&str, &str)>) -> Result<(Open, Headers), OpenError> {
    let (answer, abort) = send(url, header).await?;
    if !answer.ok() {
        return Err(OpenError::Refused(format!("HTTP {}", answer.status())));
    }
    Ok((opened(&answer, abort)?, answer.headers()))
}

/// Asks for `url` from byte `from`: the body, where it starts and the resource's length.
async fn ask(url: &str, from: u64) -> Result<(Open, u64, Option<u64>), OpenError> {
    let range = (from > 0).then(|| format!("bytes={from}-"));
    let (answer, abort) = send(url, range.as_deref().map(|r| ("Range", r))).await?;
    let header = |name: &str| answer.headers().get(name).ok().flatten();
    let (start, len) = answer_span(from, answer.status(), header("Content-Range").as_deref(), header("Content-Length").and_then(|l| l.parse().ok()))?;
    if header("Content-Type").as_deref().is_some_and(nori_core::stream::is_stream_error_type) {
        return Err(OpenError::stream_response());
    }
    Ok((opened(&answer, abort)?, start, len))
}

/// `url` asked for, with `header` if any: its answer, whose body is still to come.
async fn send(url: &str, header: Option<(&str, &str)>) -> Result<(Response, Abort), OpenError> {
    let abort = Abort::new().ok_or_else(|| {
        OpenError::Refused("The browser could not prepare the audio request".into())
    })?;
    let init = RequestInit::new();
    abort.sign(&init);
    let req = Request::new_with_str_and_init(url, &init)
        .map_err(|_| OpenError::Refused("The browser could not create the audio request".into()))?;
    if let Some((name, value)) = header {
        let _ = req.headers().set(name, value);
    }
    let scope: WorkerGlobalScope = js_sys::global().unchecked_into();
    let answer = within(stall(), JsFuture::from(scope.fetch_with_request(&req))).await
        .ok_or(OpenError::TimedOut)?
        .map_err(|_| OpenError::Failed("The browser could not reach the audio source".into()))?;
    Ok((answer.unchecked_into(), abort))
}

fn opened(answer: &Response, abort: Abort) -> Result<Open, OpenError> {
    let stream = answer
        .body()
        .ok_or_else(|| OpenError::Refused("The audio response had no body".into()))?;
    Ok(Open { reader: stream.get_reader().unchecked_into(), _abort: abort })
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
