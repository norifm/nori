//! nori-http for tests over real sockets whose timing is not what they check: every request waits as
//! long as a busy machine may take, and nothing answers at [`nowhere`]. Devices on [`Standing`] sign
//! their LAN requests by one wall clock that stands still.

use std::net::{SocketAddr, TcpListener};
use std::sync::{Arc, OnceLock};

use nori_core::transport::{Exchange, FailureKind, Network, Transport, TransportError, TransportResponse};
use nori_engine::{Body, ByteSource, Cancel, OpenError};
use nori_tasks::{Native, Sleep, Task, Tasks};
use nori_time::Duration;

/// [`nori_http::Http::unhurried`], each API request's timeout twice [`nori_testdir::STUCK`]: a test's
/// wait for what a request brings ends before the request could.
pub struct Patient(Arc<nori_http::Http>);

impl Patient {
    pub fn new() -> Arc<Patient> {
        Arc::new(Patient(nori_http::Http::unhurried()))
    }
}

/// An address on this machine where nothing answers: its port stays bound by this process, never
/// accepting, and [`Patient`] meets a refused connection there.
pub fn nowhere() -> SocketAddr {
    // The whole process's: bound while any test may use it, so no other test's door takes the port.
    static HELD: OnceLock<TcpListener> = OnceLock::new();
    HELD.get_or_init(|| TcpListener::bind("127.0.0.1:0").unwrap()).local_addr().unwrap()
}

fn reached(url: &str) -> Result<(), TransportError> {
    match url.starts_with(&format!("http://{}/", nowhere())) {
        true => Err(TransportError::Failed { kind: FailureKind::Connect, detail: None }),
        false => Ok(()),
    }
}

fn timeout_ms() -> u32 {
    2 * nori_testdir::STUCK.as_millis() as u32
}

#[async_trait::async_trait]
impl Transport for Patient {
    async fn get(&self, url: String, _: u32) -> Result<TransportResponse, TransportError> {
        reached(&url)?;
        self.0.get(url, timeout_ms()).await
    }

    async fn send(&self, e: Exchange) -> Result<TransportResponse, TransportError> {
        reached(&e.url)?;
        self.0.send(Exchange { timeout_ms: timeout_ms(), ..e }).await
    }

    fn address_changed(&self) {
        self.0.address_changed();
    }

    fn network(&self) -> Network {
        self.0.network()
    }
}

impl ByteSource for Patient {
    fn open(&self, url: &str, from: u64) -> Result<Body, OpenError> {
        self.0.open(url, from)
    }

    fn open_cancellable(&self, url: &str, key: Option<&str>, from: u64, cancel: &Cancel) -> Result<Body, OpenError> {
        self.0.open_cancellable(url, key, from, cancel)
    }

    fn open_part(&self, url: &str, key: Option<&str>, from: u64, end: u64, cancel: &Cancel) -> Result<Body, OpenError> {
        self.0.open_part(url, key, from, end, cancel)
    }

    fn open_live(&self, url: &str) -> Result<(Body, Option<usize>), String> {
        self.0.open_live(url)
    }
}

/// A remote's executor whose wall clock stands still, its tasks and timers a real one's: what one device
/// signs passes another's door however slow the machine.
pub struct Standing(Native);

impl Standing {
    pub fn new() -> Arc<Standing> {
        Arc::new(Standing(Native::new("nori-remote").unwrap()))
    }
}

impl Tasks for Standing {
    fn spawn(&self, task: Task) {
        self.0.spawn(task);
    }

    fn sleep(&self, after: Duration) -> Sleep {
        self.0.sleep(after)
    }

    fn unix_ms(&self) -> i64 {
        1_700_000_000_000
    }
}
