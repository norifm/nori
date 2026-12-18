//! Says when the computer's network addresses changed: another Wi-Fi, a cable, a VPN, or waking from
//! sleep onto its network again. The system says so (a routing socket on macOS, netlink on Linux, the IP
//! helper on Windows): nothing polls, and a thread sleeps in a read between changes.

use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// One change of network comes as several messages (the old address goes, the link comes up, a new
/// address arrives): the hearers are told once these stay quiet for this long.
const SETTLED: Duration = Duration::from_millis(300);
/// And at the latest this long after the first, while messages keep coming.
const SETTLED_MOST: Duration = Duration::from_secs(3);

type Hearer = Box<dyn Fn() -> bool + Send>;

static HEARERS: OnceLock<Mutex<Vec<Hearer>>> = OnceLock::new();

/// Calls `heard` after each change of the computer's network, from the watcher's thread, until it
/// returns false. The first call starts the watcher; where the system has none to ask, nothing is told.
pub fn on_change(heard: impl Fn() -> bool + Send + 'static) {
    let hearers = HEARERS.get_or_init(|| {
        let (tx, rx) = channel();
        let started = os::feed(tx).and_then(|()| {
            std::thread::Builder::new().name("nori-netwatch".into()).spawn(move || {
                while rx.recv().is_ok() {
                    let first = Instant::now();
                    while first.elapsed() < SETTLED_MOST && !matches!(rx.recv_timeout(SETTLED), Err(RecvTimeoutError::Timeout)) {}
                    if let Some(hearers) = HEARERS.get() {
                        hearers.lock().unwrap_or_else(|e| e.into_inner()).retain(|heard| heard());
                    }
                }
            })?;
            Ok(())
        });
        if let Err(e) = started {
            nori_core::alog::info(&format!("network: changes are not watched: {e}"));
        }
        Mutex::default()
    });
    hearers.lock().unwrap_or_else(|e| e.into_inner()).push(Box::new(heard));
}

/// The addresses a Linux computer has, kept to tell a new address from one whose lifetime the router or
/// the DHCP server only renewed: netlink reports both as `RTM_NEWADDR`.
#[cfg(any(target_os = "linux", test))]
#[derive(Default)]
struct Addresses {
    /// (interface, family, address).
    known: std::collections::HashSet<(u32, u8, Vec<u8>)>,
    /// Whether the addresses there at the start were all read.
    listed: bool,
}

#[cfg(any(target_os = "linux", test))]
impl Addresses {
    const DONE: u16 = 3;
    const NEWADDR: u16 = 20;
    const DELADDR: u16 = 21;
    /// `IFA_LOCAL`, the computer's own address; a link with no peer has only `IFA_ADDRESS`.
    const LOCAL: u16 = 2;
    const ADDRESS: u16 = 1;

    /// Whether the netlink messages in `read` add or remove an address.
    fn changed(&mut self, mut read: &[u8]) -> bool {
        let mut changed = false;
        // A message: its length (u32), type (u16), flags, sequence and sender (16 bytes in all), then for
        // an address its family (u8), prefix, flags, scope and interface (u32), then attributes, each a
        // length (u16), a type (u16) and data, padded to 4 bytes.
        while read.len() >= 16 {
            let length = u32::from_ne_bytes([read[0], read[1], read[2], read[3]]) as usize;
            if length < 16 || length > read.len() {
                break;
            }
            let (message, kind) = (&read[..length], u16::from_ne_bytes([read[4], read[5]]));
            read = &read[((length + 3) & !3).min(read.len())..];
            if kind == Self::DONE {
                self.listed = true;
            }
            if !matches!(kind, Self::NEWADDR | Self::DELADDR) || message.len() < 24 {
                continue;
            }
            let (family, interface) = (message[16], u32::from_ne_bytes([message[20], message[21], message[22], message[23]]));
            let (mut attributes, mut local, mut address) = (&message[24..], None, None);
            while attributes.len() >= 4 {
                let length = u16::from_ne_bytes([attributes[0], attributes[1]]) as usize;
                if length < 4 || length > attributes.len() {
                    break;
                }
                match u16::from_ne_bytes([attributes[2], attributes[3]]) {
                    Self::LOCAL => local = Some(attributes[4..length].to_vec()),
                    Self::ADDRESS => address = Some(attributes[4..length].to_vec()),
                    _ => {}
                }
                attributes = &attributes[((length + 3) & !3).min(attributes.len())..];
            }
            let Some(address) = local.or(address) else { continue };
            let key = (interface, family, address);
            changed |= if kind == Self::NEWADDR { self.known.insert(key) && self.listed } else { self.known.remove(&key) };
        }
        changed
    }
}

#[cfg(target_os = "linux")]
mod os {
    use super::*;

    pub(super) fn feed(tx: Sender<()>) -> std::io::Result<()> {
        // SAFETY: plain socket calls on a descriptor this function owns, with arguments of the sizes given.
        let socket = unsafe {
            let socket = libc::socket(libc::AF_NETLINK, libc::SOCK_RAW | libc::SOCK_CLOEXEC, libc::NETLINK_ROUTE);
            if socket < 0 {
                return Err(std::io::Error::last_os_error());
            }
            let mut to: libc::sockaddr_nl = std::mem::zeroed();
            to.nl_family = libc::AF_NETLINK as libc::sa_family_t;
            to.nl_groups = (libc::RTMGRP_IPV4_IFADDR | libc::RTMGRP_IPV6_IFADDR) as u32;
            if libc::bind(socket, std::ptr::addr_of!(to).cast(), std::mem::size_of::<libc::sockaddr_nl>() as libc::socklen_t) < 0 {
                let e = std::io::Error::last_os_error();
                libc::close(socket);
                return Err(e);
            }
            socket
        };
        // Asks for the addresses there now: `RTM_GETADDR` (22) of every family, as a dump (`NLM_F_REQUEST |
        // NLM_F_DUMP`). They come as the changes do, closed by a done message.
        let mut ask = [0u8; 24];
        ask[..4].copy_from_slice(&24u32.to_ne_bytes());
        ask[4..6].copy_from_slice(&22u16.to_ne_bytes());
        ask[6..8].copy_from_slice(&0x301u16.to_ne_bytes());
        // SAFETY: `ask` is 24 readable bytes.
        let asked = unsafe { libc::send(socket, ask.as_ptr().cast(), ask.len(), 0) } == ask.len() as isize;
        std::thread::Builder::new().name("nori-netlink".into()).spawn(move || {
            let mut addresses = Addresses { listed: !asked, ..Default::default() };
            let mut read = vec![0u8; 16 << 10];
            loop {
                // SAFETY: `read` is writable for its whole length.
                let n = unsafe { libc::recv(socket, read.as_mut_ptr().cast(), read.len(), 0) };
                if n < 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                // Messages lost to a full buffer (ENOBUFS) were changes too.
                let lost = n < 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ENOBUFS);
                if n <= 0 && !lost {
                    break;
                }
                if (lost || addresses.changed(&read[..n.max(0) as usize])) && tx.send(()).is_err() {
                    break;
                }
            }
            // SAFETY: the descriptor is this thread's alone.
            unsafe { libc::close(socket) };
        })?;
        Ok(())
    }
}

#[cfg(target_os = "macos")]
mod os {
    use super::*;

    pub(super) fn feed(tx: Sender<()>) -> std::io::Result<()> {
        // SAFETY: a plain socket call.
        let socket = unsafe { libc::socket(libc::PF_ROUTE, libc::SOCK_RAW, 0) };
        if socket < 0 {
            return Err(std::io::Error::last_os_error());
        }
        std::thread::Builder::new().name("nori-route".into()).spawn(move || {
            let mut read = [0u8; 2048];
            loop {
                // SAFETY: `read` is writable for its whole length.
                let n = unsafe { libc::read(socket, read.as_mut_ptr().cast(), read.len()) };
                if n < 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                if n <= 0 {
                    break;
                }
                // A routing message: its length (u16), version (u8) and type (u8). An address came or
                // went, or an interface went up or down; routes and neighbors change all the time.
                let kind = i32::from(read[3]);
                if n >= 4 && matches!(kind, libc::RTM_NEWADDR | libc::RTM_DELADDR | libc::RTM_IFINFO) && tx.send(()).is_err() {
                    break;
                }
            }
            // SAFETY: the descriptor is this thread's alone.
            unsafe { libc::close(socket) };
        })?;
        Ok(())
    }
}

#[cfg(windows)]
mod os {
    use super::*;
    use windows_sys::Win32::NetworkManagement::IpHelper::{MibParameterNotification, NotifyUnicastIpAddressChange, MIB_NOTIFICATION_TYPE, MIB_UNICASTIPADDRESS_ROW};
    use windows_sys::Win32::Networking::WinSock::AF_UNSPEC;

    /// An address came or went. A renewed lifetime is a parameter's change, and none of the network.
    unsafe extern "system" fn changed(tx: *const core::ffi::c_void, _row: *const MIB_UNICASTIPADDRESS_ROW, kind: MIB_NOTIFICATION_TYPE) {
        if kind != MibParameterNotification {
            // SAFETY: the sender `feed` leaked for this callback, which the system may call from any thread.
            let _ = unsafe { &*tx.cast::<Sender<()>>() }.send(());
        }
    }

    pub(super) fn feed(tx: Sender<()>) -> std::io::Result<()> {
        // The registration lasts as long as the app: its sender and handle are never taken back.
        let tx = Box::into_raw(Box::new(tx));
        let mut handle = std::ptr::null_mut();
        // SAFETY: `changed` matches the callback's signature, and `tx` outlives the registration.
        let refused = unsafe { NotifyUnicastIpAddressChange(AF_UNSPEC, Some(changed), tx.cast(), false, &mut handle) };
        if refused != 0 {
            // SAFETY: the system refused the registration and holds no copy of the pointer.
            drop(unsafe { Box::from_raw(tx) });
            return Err(std::io::Error::from_raw_os_error(refused as i32));
        }
        Ok(())
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
mod os {
    use super::*;

    pub(super) fn feed(_: Sender<()>) -> std::io::Result<()> {
        Err(std::io::ErrorKind::Unsupported.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A netlink address message as the kernel writes it.
    fn message(kind: u16, interface: u32, family: u8, address: &[u8]) -> Vec<u8> {
        let attribute = 4 + address.len();
        let mut m = Vec::new();
        m.extend(((24 + attribute) as u32).to_ne_bytes());
        m.extend(kind.to_ne_bytes());
        m.extend([0; 10]);
        m.extend([family, 24, 0, 0]);
        m.extend(interface.to_ne_bytes());
        m.extend((attribute as u16).to_ne_bytes());
        m.extend(Addresses::ADDRESS.to_ne_bytes());
        m.extend(address);
        m.resize((m.len() + 3) & !3, 0);
        m
    }

    #[test]
    fn an_address_that_came_or_went_is_a_change_and_a_renewed_one_is_not() {
        let mut a = Addresses::default();
        let home = message(Addresses::NEWADDR, 2, 2, &[192, 168, 1, 7]);
        let done = [&20u32.to_ne_bytes()[..], &Addresses::DONE.to_ne_bytes(), &[0; 14]].concat();
        assert!(!a.changed(&[home.clone(), done].concat()), "the addresses there at the start");
        assert!(!a.changed(&home), "its lifetime renewed");
        let v6 = message(Addresses::NEWADDR, 2, 10, &[0x20; 16]);
        assert!(a.changed(&[home.clone(), v6.clone()].concat()), "a new address among known ones");
        assert!(!a.changed(&v6));
        assert!(a.changed(&message(Addresses::DELADDR, 2, 2, &[192, 168, 1, 7])), "left the Wi-Fi");
        assert!(!a.changed(&message(Addresses::DELADDR, 2, 2, &[192, 168, 1, 7])));
        assert!(a.changed(&home), "and joined it again");
        assert!(a.changed(&message(Addresses::NEWADDR, 3, 2, &[192, 168, 1, 7])), "the same address on another interface");
        assert!(!a.changed(&[9, 0, 0]) && !a.changed(&[255; 40]), "nothing readable changes nothing");
    }
}
