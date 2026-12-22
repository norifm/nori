//! NORI: on Linux the kernel drops the packets the daemon would only ignore, so another device's chatter
//! on the network does not wake the app. Elsewhere every packet arrives, as before.

use std::collections::BTreeSet;

/// A DNS label as it is sent, its length before it, with the letters' case folded.
type Label = Vec<u8>;

/// The names a packet must mention one of. None: any packet may matter.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Mentions(Option<BTreeSet<Label>>);

impl Mentions {
    /// Every packet that mentions one of `names`: a service's by its type, a host's by its first label.
    /// A name's labels are sent in full at least once in a packet, whatever is compressed after.
    pub(crate) fn of<'a>(names: impl Iterator<Item = &'a str>) -> Mentions {
        let mut sent = BTreeSet::new();
        let told = each_label(names, |label| {
            if !sent.contains(label) {
                sent.insert(label.to_vec());
            }
            true
        });
        Mentions(told.then_some(sent))
    }

    /// Whether no packet that mentions one of `names` is dropped, and some that mention none are, if they
    /// can be told apart.
    pub(crate) fn suits<'a>(&self, names: impl Iterator<Item = &'a str>) -> bool {
        match &self.0 {
            Some(these) => each_label(names, |label| these.contains(label)),
            None => !each_label(names, |_| true),
        }
    }
}

/// Calls `take` with each label packets are told by, until it returns false; false then, and when there is
/// a name they cannot be told by: too short, or with a dot of its own in it.
fn each_label<'a>(names: impl Iterator<Item = &'a str>, mut take: impl FnMut(&[u8]) -> bool) -> bool {
    let mut sent = [0; 64];
    for name in names {
        let labels = || name.trim_end_matches('.').split('.');
        let typed = |l: &&str| l.starts_with('_') && !["_tcp", "_udp", "_sub"].contains(l);
        for label in labels().filter(typed).chain(labels().take(1).filter(|_| !labels().any(|l| typed(&l)))) {
            if !(3..=63).contains(&label.len()) || label.contains('\\') {
                return false;
            }
            let bytes = std::iter::once(label.len() as u8).chain(label.bytes());
            sent.iter_mut().zip(bytes).for_each(|(to, b)| *to = b | FOLD);
            if !take(&sent[..=label.len()]) {
                return false;
            }
        }
    }
    true
}

/// Folds a letter's case; what else it makes alike lets a packet too many through.
const FOLD: u8 = 0x20;

#[cfg(any(target_os = "linux", target_os = "android"))]
mod linux {
    use super::{Mentions, FOLD};
    use socket2::{SockFilter, SockRef};

    /// The kernel's bound on a filter's length (`BPF_MAXINSNS`).
    const LONGEST: usize = 4096;
    /// Too few bytes looked through to be worth it: every packet passes instead.
    const SHORTEST: usize = 128;
    /// Where a packet's names begin: after the UDP and the DNS header.
    const NAMES_AT: usize = 8 + 12;

    const LOAD_WORD: u16 = 0x20;
    const OR: u16 = 0x44;
    const JUMP_EQUAL: u16 = 0x15;
    const JUMP: u16 = 0x05;
    const RETURN: u16 = 0x06;

    /// A filter of at most `longest` instructions passing the packets with one of `labels` at any place after
    /// the headers. A filter cannot loop, so each load has its own instructions; the kernel makes 14 of each,
    /// so it loads as few as find every label: four bytes at every `step`th place, compared with the label's
    /// as they stand there wherever it starts. Loading past a packet's end drops it: it was looked through
    /// whole. One longer than the filter reaches passes. None when it reaches too few bytes.
    pub(super) fn program<'a>(labels: impl Iterator<Item = &'a [u8]> + Clone, longest: usize) -> Option<Vec<SockFilter>> {
        let Some(shortest) = labels.clone().map(<[u8]>::len).min() else {
            return Some(vec![SockFilter::new(RETURN, 0, 0, 0)]);
        };
        let step = (shortest - 3).min((250 - 2) / labels.clone().count());
        let mut words: Vec<u32> = labels.flat_map(|l| l.windows(4).take(step)).map(|w| u32::from_be_bytes([w[0], w[1], w[2], w[3]])).collect();
        words.sort_unstable();
        words.dedup();
        let place = 2 + words.len();
        // A jump reaches 255 instructions on, so the pass is repeated.
        let run = 250 / place;
        let places = (longest.max(1) - 1) / (run * place + 2) * run;
        if step == 0 || places * step < SHORTEST {
            return None;
        }
        let pass = || SockFilter::new(RETURN, 0, 0, u32::MAX);
        let mut p = Vec::with_capacity(longest);
        for k in 0..places {
            p.push(SockFilter::new(LOAD_WORD, 0, 0, (NAMES_AT + k * step) as u32));
            p.push(SockFilter::new(OR, 0, 0, u32::from_be_bytes([FOLD; 4])));
            let left = (run - 1 - k % run) * place;
            for (i, word) in words.iter().enumerate() {
                // Over the comparisons after it, the places left in the run and the jump round the pass.
                let on = words.len() - 1 - i + left + 1;
                p.push(SockFilter::new(JUMP_EQUAL, on as u8, 0, *word));
            }
            if left == 0 {
                p.push(SockFilter::new(JUMP, 0, 0, 1));
                p.push(pass());
            }
        }
        p.push(pass());
        Some(p)
    }

    impl Mentions {
        /// Has the kernel pass `socket` only the packets with these mentions. What it lets a socket spend on
        /// a filter differs (128 KB, 20 KB before Linux 6.9): refused one, it is asked for a shorter.
        pub(crate) fn attach<S: std::os::fd::AsFd>(&self, socket: &S) -> std::io::Result<()> {
            let socket = SockRef::from(socket);
            // The one before counts until it is gone. None was attached: nothing to do.
            let _ = socket.detach_filter();
            let Some(labels) = &self.0 else { return Ok(()) };
            let mut longest = LONGEST;
            while let Some(p) = program(labels.iter().map(Vec::as_slice), longest) {
                match socket.attach_filter(&p) {
                    Err(e) if e.kind() == std::io::ErrorKind::OutOfMemory => longest = longest * 3 / 4,
                    done => return done,
                }
            }
            Ok(())
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "android")))]
impl Mentions {
    pub(crate) fn attach<S>(&self, _: &S) -> std::io::Result<()> {
        Ok(())
    }
}

/// Has the kernel pass `socket` only the mDNS packets that mention one of `names`, on Linux; what the
/// daemon does with its own sockets.
pub fn only_mentioning(socket: &std::net::UdpSocket, names: &[&str]) -> std::io::Result<()> {
    Mentions::of(names.iter().copied()).attach(socket)
}
