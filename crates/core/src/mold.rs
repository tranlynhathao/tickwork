//! MoldUDP64 1.00, the packet layer NASDAQ sends ITCH over.
//!
//! A packet is a 20-byte header (10-byte session, big-endian `u64` number of its first message,
//! big-endian `u16` count) and then the messages, each after a big-endian `u16` length: the same
//! framing as an ITCH file. A count of zero is a heartbeat and `0xFFFF` ends the session; both
//! carry the number the next message would have. A request for messages again is a header alone.
//!
//! [`Stream`] is the receiving side. It takes packets from any number of lines, in any order, and
//! hands out every message once and in order. It holds no socket and reads no clock.

use crate::itch::Frames;
use std::collections::BTreeMap;
use std::fmt;

pub const HEADER: usize = 20;
pub const HEARTBEAT: u16 = 0;
pub const END_OF_SESSION: u16 = 0xFFFF;
/// Keeps a packet inside one 1500-byte Ethernet frame.
pub const MAX_PACKET: usize = 1400;

pub type Session = [u8; 10];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    pub session: Session,
    pub sequence: u64,
    pub count: u16,
}

impl Header {
    pub fn to_bytes(self) -> [u8; HEADER] {
        let mut out = [0; HEADER];
        out[..10].copy_from_slice(&self.session);
        out[10..18].copy_from_slice(&self.sequence.to_be_bytes());
        out[18..].copy_from_slice(&self.count.to_be_bytes());
        out
    }

    pub fn from_bytes(bytes: &[u8; HEADER]) -> Header {
        Header {
            session: bytes[..10].try_into().expect("ten bytes"),
            sequence: u64::from_be_bytes(bytes[10..18].try_into().expect("eight bytes")),
            count: u16::from_be_bytes([bytes[18], bytes[19]]),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// Shorter than a header.
    Short,
    /// The blocks do not match the count in the header.
    Blocks,
    /// The message numbers run past the end of `u64`.
    Sequence,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Error::Short => "packet shorter than its header",
            Error::Blocks => "message blocks do not match the count",
            Error::Sequence => "sequence number out of range",
        })
    }
}

impl std::error::Error for Error {}

#[derive(Clone, Copy, Debug)]
pub struct Packet<'a> {
    pub header: Header,
    blocks: &'a [u8],
}

impl<'a> Packet<'a> {
    /// Checks the whole packet, so that reading its messages afterwards cannot fail.
    pub fn parse(bytes: &'a [u8]) -> Result<Packet<'a>, Error> {
        let (header, blocks) = bytes.split_first_chunk::<HEADER>().ok_or(Error::Short)?;
        let header = Header::from_bytes(header);
        let count = if header.count == END_OF_SESSION { 0 } else { header.count };
        let mut read = 0u16;
        for block in Frames::new(blocks) {
            if block.is_err() || read == count {
                return Err(Error::Blocks);
            }
            read += 1;
        }
        if read != count {
            return Err(Error::Blocks);
        }
        header.sequence.checked_add(u64::from(count)).ok_or(Error::Sequence)?;
        Ok(Packet { header, blocks })
    }

    pub fn messages(&self) -> impl Iterator<Item = &'a [u8]> {
        Frames::new(self.blocks).map_while(Result::ok)
    }
}

/// The sender's side: a file of framed messages, numbered from 1, cut into packets.
pub struct Store<'a> {
    data: &'a [u8],
    /// Where each frame starts, and one more for the end.
    starts: Vec<usize>,
}

impl<'a> Store<'a> {
    /// Takes the whole frames of `data`; a cut-off last frame is left out.
    pub fn new(data: &'a [u8]) -> Self {
        let mut starts = vec![0];
        let mut at = 0;
        for message in Frames::new(data).map_while(Result::ok) {
            at += 2 + message.len();
            starts.push(at);
        }
        Store { data, starts }
    }

    /// How many messages there are.
    pub fn len(&self) -> u64 {
        self.starts.len() as u64 - 1
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn message(&self, sequence: u64) -> Option<&'a [u8]> {
        let at = usize::try_from(sequence.checked_sub(1)?).ok()?;
        let end = *self.starts.get(at.checked_add(1)?)?;
        Some(&self.data[self.starts[at] + 2..end])
    }

    /// Writes one packet into `out`: the messages from `sequence` that fit in [`MAX_PACKET`] bytes,
    /// no more than `most` of them (at least one, however long it is). Returns how many.
    pub fn packet(&self, session: Session, sequence: u64, most: u16, out: &mut Vec<u8>) -> u16 {
        out.clear();
        let Some(first) = usize::try_from(sequence).ok().and_then(|s| s.checked_sub(1)) else { return 0 };
        if first >= self.starts.len() - 1 {
            return 0;
        }
        let from = self.starts[first];
        let most = usize::from(most.min(END_OF_SESSION - 1)).min(self.starts.len() - 1 - first);
        let mut count = 0;
        while count < most && (count == 0 || HEADER + self.starts[first + count + 1] - from <= MAX_PACKET) {
            count += 1;
        }
        if count == 0 {
            return 0;
        }
        out.extend_from_slice(&Header { session, sequence, count: count as u16 }.to_bytes());
        out.extend_from_slice(&self.data[from..self.starts[first + count]]);
        count as u16
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub packets: u64,
    /// Packets that are not MoldUDP64.
    pub unreadable: u64,
    /// Packets of a session other than the one being read.
    pub other_session: u64,
    /// Messages that had already arrived, mostly the second line's copy.
    pub duplicates: u64,
    /// Messages kept aside because an earlier one was still missing.
    pub held: u64,
    /// Messages too far ahead to keep; they are asked for again.
    pub dropped: u64,
    pub requests: u64,
}

#[derive(Clone, Copy)]
struct Asked {
    from: u64,
    until: u64,
    at: u64,
}

/// How many messages are kept while the picture of the book is on its way.
const JOINING: usize = 1 << 20;
/// How many bytes of messages are kept at most, whatever their sizes: a packet may claim a message
/// of 64 KiB.
const HELD_BYTES: usize = 64 << 20;
/// Sessions left behind that are still recognised.
const REMEMBERED: usize = 16;

/// The receiving side of one session after another. Times are nanoseconds on any clock that does not
/// go back.
///
/// A session is one trading day and its messages start at 1, so a caller that is handed number 1
/// starts from an empty book.
pub struct Stream {
    session: Option<Session>,
    /// Sessions already left, whose late packets must not bring them back.
    left: Vec<Session>,
    /// Waiting to be told where to start.
    joining: bool,
    next: u64,
    /// One past the last message known to have been sent.
    highest: u64,
    held: BTreeMap<u64, Box<[u8]>>,
    held_bytes: usize,
    /// How far ahead of `next` a message is kept.
    window: u64,
    /// Number the session ends before.
    end: Option<u64>,
    /// Since when the message `next` has been known to be missing.
    missing_since: Option<u64>,
    asked: Option<Asked>,
    /// How long to wait for the other line before asking again, and between two requests.
    pub hold_ns: u64,
    pub retry_ns: u64,
    pub stats: Stats,
}

impl Stream {
    /// Without a session, the first packet's is taken.
    pub fn new(session: Option<Session>) -> Self {
        Stream {
            session,
            left: Vec::new(),
            joining: false,
            next: 1,
            highest: 1,
            held: BTreeMap::new(),
            held_bytes: 0,
            window: 1 << 16,
            end: None,
            missing_since: None,
            asked: None,
            hold_ns: 500_000,
            retry_ns: 5_000_000,
            stats: Stats::default(),
        }
    }

    /// For coming in during the day: keeps what arrives, hands out nothing and asks for nothing
    /// until [`Stream::start_at`] says where the book it starts from ends.
    pub fn joining() -> Self {
        Stream { joining: true, ..Stream::new(None) }
    }

    pub fn session(&self) -> Option<Session> {
        self.session
    }

    /// Starts a joining stream at `next`, the number in the picture's `G`, and hands out what has
    /// been kept from there on.
    pub fn start_at(&mut self, now: u64, next: u64, mut deliver: impl FnMut(u64, &[u8])) {
        self.joining = false;
        self.next = next;
        self.highest = self.highest.max(next);
        self.held = self.held.split_off(&next);
        self.held_bytes = self.held.values().map(|m| m.len()).sum();
        self.drain(&mut deliver);
        self.missing_since = (self.next < self.highest).then_some(now);
        self.asked = None;
    }

    fn keep(&mut self, number: u64, message: &[u8]) {
        self.held_bytes += message.len();
        self.held.insert(number, message.into());
    }

    fn drain(&mut self, deliver: &mut impl FnMut(u64, &[u8])) {
        while let Some(message) = self.held.remove(&self.next) {
            self.held_bytes -= message.len();
            deliver(self.next, &message);
            self.next += 1;
        }
    }

    /// The number of the next message to hand out.
    pub fn next(&self) -> u64 {
        self.next
    }

    /// The session has ended and every message of it has been handed out.
    pub fn finished(&self) -> bool {
        self.end.is_some_and(|end| self.next >= end)
    }

    /// Takes one packet and calls `deliver` with every message it completes, in order.
    pub fn on_packet(
        &mut self,
        now: u64,
        bytes: &[u8],
        mut deliver: impl FnMut(u64, &[u8]),
    ) -> Result<(), Error> {
        self.stats.packets += 1;
        let packet = Packet::parse(bytes).inspect_err(|_| self.stats.unreadable += 1)?;
        let Header { session, sequence, count } = packet.header;
        let current = *self.session.get_or_insert(session);
        if current != session {
            // The next day: taken up once the one before has been read to its end.
            if !self.finished() || self.left.contains(&session) {
                self.stats.other_session += 1;
                return Ok(());
            }
            if self.left.len() == REMEMBERED {
                self.left.remove(0);
            }
            self.left.push(current);
            self.session = Some(session);
            (self.next, self.highest) = (1, 1);
            self.end = None;
            self.held.clear();
            self.held_bytes = 0;
            self.missing_since = None;
            self.asked = None;
        }
        let before = self.next;
        if count == END_OF_SESSION {
            self.end = Some(sequence);
        }
        if count == END_OF_SESSION || count == HEARTBEAT {
            self.highest = self.highest.max(sequence);
        } else {
            let end = sequence + u64::from(count);
            self.highest = self.highest.max(end);
            // A range with an end: an open one would count one past the last message, and a packet
            // may number its messages up to the largest number there is.
            for (number, message) in (sequence..end).zip(packet.messages()) {
                if number < self.next || self.held.contains_key(&number) {
                    self.stats.duplicates += 1;
                } else if self.joining {
                    self.keep(number, message);
                    while self.held.len() > JOINING || self.held_bytes > HELD_BYTES {
                        // The oldest goes; the picture is likely to hold it, or it is asked for.
                        let oldest = self.held.pop_first().expect("there is one");
                        self.held_bytes -= oldest.1.len();
                        self.stats.dropped += 1;
                    }
                } else if number == self.next {
                    deliver(number, message);
                    self.next += 1;
                    self.drain(&mut deliver);
                } else if number - self.next < self.window && self.held_bytes + message.len() <= HELD_BYTES {
                    self.stats.held += 1;
                    self.keep(number, message);
                } else {
                    self.stats.dropped += 1;
                }
            }
        }
        if self.joining || self.next >= self.highest {
            self.missing_since = None;
            self.asked = None;
        } else if self.next != before || self.missing_since.is_none() {
            self.missing_since = Some(now);
        }
        Ok(())
    }

    /// The request to send now, if one is due: for the first run of missing messages.
    pub fn request(&mut self, now: u64) -> Option<[u8; HEADER]> {
        let since = self.missing_since?;
        let session = self.session?;
        match self.asked {
            // Part of what was asked for has arrived: one packet cannot hold it all, so ask on.
            Some(a) if self.next > a.from && self.next < a.until => {}
            Some(a) if self.next == a.from && now.saturating_sub(a.at) < self.retry_ns => return None,
            Some(a) if self.next == a.from => {}
            _ if now.saturating_sub(since) < self.hold_ns => return None,
            _ => {}
        }
        let end = self.held.keys().next().copied().unwrap_or(self.highest);
        let count = (end - self.next).min(u64::from(END_OF_SESSION - 1)) as u16;
        self.asked = Some(Asked { from: self.next, until: self.next + u64::from(count), at: now });
        self.stats.requests += 1;
        Some(Header { session, sequence: self.next, count }.to_bytes())
    }
}
