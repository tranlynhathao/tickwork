//! NASDAQ TotalView-ITCH 5.0.
//!
//! A file is a run of frames: a big-endian `u16` length followed by one message. Parsing borrows
//! from the input: symbols and unmodelled payloads are slices of it, integers are decoded in place.

use std::fmt;
use std::io::Read;

/// Prices are integers in ten-thousandths of a dollar.
pub type Price = u32;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Side {
    Buy,
    Sell,
}

impl Side {
    pub fn opposite(self) -> Side {
        match self {
            Side::Buy => Side::Sell,
            Side::Sell => Side::Buy,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    /// Number of the instrument on this day.
    pub locate: u16,
    pub tracking: u16,
    /// Nanoseconds since midnight.
    pub timestamp: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Body<'a> {
    SystemEvent {
        code: u8,
    },
    Directory {
        stock: &'a [u8; 8],
        rest: &'a [u8],
    },
    TradingAction {
        stock: &'a [u8; 8],
        state: u8,
        rest: &'a [u8],
    },
    Add {
        order: u64,
        side: Side,
        shares: u32,
        stock: &'a [u8; 8],
        price: Price,
        mpid: Option<&'a [u8; 4]>,
    },
    Executed {
        order: u64,
        shares: u32,
        matched: u64,
    },
    ExecutedWithPrice {
        order: u64,
        shares: u32,
        matched: u64,
        printable: bool,
        price: Price,
    },
    Cancel {
        order: u64,
        shares: u32,
    },
    Delete {
        order: u64,
    },
    Replace {
        old: u64,
        new: u64,
        shares: u32,
        price: Price,
    },
    Trade {
        order: u64,
        side: Side,
        shares: u32,
        stock: &'a [u8; 8],
        price: Price,
        matched: u64,
    },
    Cross {
        shares: u64,
        stock: &'a [u8; 8],
        price: Price,
        matched: u64,
        kind: u8,
    },
    Broken {
        matched: u64,
    },
    /// A message that does not change the book; the payload follows the header.
    Other {
        kind: u8,
        payload: &'a [u8],
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Message<'a> {
    pub header: Header,
    pub body: Body<'a>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// The input ends inside a frame.
    Truncated,
    UnknownKind(u8),
    WrongLength {
        kind: u8,
        got: usize,
    },
    /// A side that is neither `B` nor `S`.
    BadSide(u8),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Truncated => write!(f, "input ends inside a frame"),
            Error::UnknownKind(k) => write!(f, "unknown message type {:?}", *k as char),
            Error::WrongLength { kind, got } => write!(f, "message {:?} has length {got}", *kind as char),
            Error::BadSide(b) => write!(f, "bad side byte {b:#04x}"),
        }
    }
}

impl std::error::Error for Error {}

/// Length of each message type of the specification, without the two-byte frame.
pub const fn length_of(kind: u8) -> Option<usize> {
    Some(match kind {
        b'S' | b'W' => 12,
        b'R' => 39,
        b'H' => 25,
        b'Y' | b'N' => 20,
        b'L' => 26,
        b'V' | b'J' => 35,
        b'K' => 28,
        b'h' => 21,
        b'A' | b'C' => 36,
        b'F' | b'Q' => 40,
        b'E' => 31,
        b'X' => 23,
        b'D' | b'B' => 19,
        b'U' => 35,
        b'P' => 44,
        b'I' => 50,
        b'O' => 48,
        _ => return None,
    })
}

fn take<const N: usize>(b: &[u8], at: usize) -> &[u8; N] {
    b[at..at + N].try_into().expect("length was checked")
}
fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_be_bytes(*take(b, at))
}
fn u64_at(b: &[u8], at: usize) -> u64 {
    u64::from_be_bytes(*take(b, at))
}
fn side_at(b: &[u8], at: usize) -> Result<Side, Error> {
    match b[at] {
        b'B' => Ok(Side::Buy),
        b'S' => Ok(Side::Sell),
        other => Err(Error::BadSide(other)),
    }
}

/// Parses one message, without its frame length.
pub fn parse(m: &[u8]) -> Result<Message<'_>, Error> {
    let &kind = m.first().ok_or(Error::Truncated)?;
    let want = length_of(kind).ok_or(Error::UnknownKind(kind))?;
    if m.len() != want {
        return Err(Error::WrongLength { kind, got: m.len() });
    }
    let mut ts = [0u8; 8];
    ts[2..].copy_from_slice(&m[5..11]);
    let header = Header {
        locate: u16::from_be_bytes(*take(m, 1)),
        tracking: u16::from_be_bytes(*take(m, 3)),
        timestamp: u64::from_be_bytes(ts),
    };
    let body = match kind {
        b'A' | b'F' => Body::Add {
            order: u64_at(m, 11),
            side: side_at(m, 19)?,
            shares: u32_at(m, 20),
            stock: take(m, 24),
            price: u32_at(m, 32),
            mpid: (kind == b'F').then(|| take(m, 36)),
        },
        b'E' => Body::Executed { order: u64_at(m, 11), shares: u32_at(m, 19), matched: u64_at(m, 23) },
        b'C' => Body::ExecutedWithPrice {
            order: u64_at(m, 11),
            shares: u32_at(m, 19),
            matched: u64_at(m, 23),
            printable: m[31] == b'Y',
            price: u32_at(m, 32),
        },
        b'X' => Body::Cancel { order: u64_at(m, 11), shares: u32_at(m, 19) },
        b'D' => Body::Delete { order: u64_at(m, 11) },
        b'U' => Body::Replace {
            old: u64_at(m, 11),
            new: u64_at(m, 19),
            shares: u32_at(m, 27),
            price: u32_at(m, 31),
        },
        b'P' => Body::Trade {
            order: u64_at(m, 11),
            side: side_at(m, 19)?,
            shares: u32_at(m, 20),
            stock: take(m, 24),
            price: u32_at(m, 32),
            matched: u64_at(m, 36),
        },
        b'Q' => Body::Cross {
            shares: u64_at(m, 11),
            stock: take(m, 19),
            price: u32_at(m, 27),
            matched: u64_at(m, 31),
            kind: m[39],
        },
        b'B' => Body::Broken { matched: u64_at(m, 11) },
        b'S' => Body::SystemEvent { code: m[11] },
        b'R' => Body::Directory { stock: take(m, 11), rest: &m[19..] },
        b'H' => Body::TradingAction { stock: take(m, 11), state: m[19], rest: &m[20..] },
        _ => Body::Other { kind, payload: &m[11..] },
    };
    Ok(Message { header, body })
}

/// Splits a file into messages without copying them.
#[derive(Clone)]
pub struct Frames<'a> {
    data: &'a [u8],
}

impl<'a> Frames<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Frames { data }
    }
}

impl<'a> Iterator for Frames<'a> {
    type Item = Result<&'a [u8], Error>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.data.is_empty() {
            return None;
        }
        let frame = self
            .data
            .split_first_chunk::<2>()
            .and_then(|(len, rest)| rest.split_at_checked(u16::from_be_bytes(*len) as usize));
        match frame {
            Some((message, rest)) => {
                self.data = rest;
                Some(Ok(message))
            }
            None => {
                self.data = &[];
                Some(Err(Error::Truncated))
            }
        }
    }
}

/// Every message of a file; a message that cannot be read is an `Err`, and reading goes on.
pub fn messages(data: &[u8]) -> impl Iterator<Item = Result<Message<'_>, Error>> {
    Frames::new(data).map(|f| f.and_then(parse))
}

/// How much [`pieces`] reads at a time.
pub const CHUNK: usize = 1 << 24;

/// Calls `each` with successive pieces of a day too large to hold, every one a whole number of
/// frames; the last holds whatever is left, a cut frame included. Returns the bytes read.
pub fn pieces(
    input: &mut dyn Read,
    mut each: impl FnMut(&[u8]) -> Result<(), String>,
) -> Result<u64, String> {
    let mut buffer = vec![0u8; CHUNK];
    let (mut held, mut bytes) = (0, 0u64);
    loop {
        let mut end = false;
        while held < buffer.len() && !end {
            let n = input.read(&mut buffer[held..]).map_err(|e| e.to_string())?;
            held += n;
            bytes += n as u64;
            end = n == 0;
        }
        let whole = if end { held } else { frames_end(&buffer[..held]) };
        if whole > 0 {
            each(&buffer[..whole])?;
        }
        if end {
            return Ok(bytes);
        }
        buffer.copy_within(whole..held, 0);
        held -= whole;
    }
}

/// Where the last whole frame ends.
fn frames_end(data: &[u8]) -> usize {
    let mut at = 0;
    while at + 2 <= data.len() {
        let next = at + 2 + usize::from(u16::from_be_bytes([data[at], data[at + 1]]));
        if next > data.len() {
            break;
        }
        at = next;
    }
    at
}

/// Appends a framed message: the inverse of [`parse`]. `Other`, `rest` and `payload` bytes are
/// written as given.
pub fn encode(out: &mut Vec<u8>, msg: &Message<'_>) {
    let start = out.len();
    out.extend_from_slice(&[0, 0, 0]);
    out.extend_from_slice(&msg.header.locate.to_be_bytes());
    out.extend_from_slice(&msg.header.tracking.to_be_bytes());
    out.extend_from_slice(&msg.header.timestamp.to_be_bytes()[2..]);
    let side = |s| if s == Side::Buy { b'B' } else { b'S' };
    let mut put = |bytes: &[u8]| out.extend_from_slice(bytes);
    let kind = match msg.body {
        Body::SystemEvent { code } => {
            put(&[code]);
            b'S'
        }
        Body::Directory { stock, rest } => {
            put(stock);
            put(rest);
            b'R'
        }
        Body::TradingAction { stock, state, rest } => {
            put(stock);
            put(&[state]);
            put(rest);
            b'H'
        }
        Body::Add { order, side: s, shares, stock, price, mpid } => {
            put(&order.to_be_bytes());
            put(&[side(s)]);
            put(&shares.to_be_bytes());
            put(stock);
            put(&price.to_be_bytes());
            match mpid {
                Some(id) => {
                    put(id);
                    b'F'
                }
                None => b'A',
            }
        }
        Body::Executed { order, shares, matched } => {
            put(&order.to_be_bytes());
            put(&shares.to_be_bytes());
            put(&matched.to_be_bytes());
            b'E'
        }
        Body::ExecutedWithPrice { order, shares, matched, printable, price } => {
            put(&order.to_be_bytes());
            put(&shares.to_be_bytes());
            put(&matched.to_be_bytes());
            put(&[if printable { b'Y' } else { b'N' }]);
            put(&price.to_be_bytes());
            b'C'
        }
        Body::Cancel { order, shares } => {
            put(&order.to_be_bytes());
            put(&shares.to_be_bytes());
            b'X'
        }
        Body::Delete { order } => {
            put(&order.to_be_bytes());
            b'D'
        }
        Body::Replace { old, new, shares, price } => {
            put(&old.to_be_bytes());
            put(&new.to_be_bytes());
            put(&shares.to_be_bytes());
            put(&price.to_be_bytes());
            b'U'
        }
        Body::Trade { order, side: s, shares, stock, price, matched } => {
            put(&order.to_be_bytes());
            put(&[side(s)]);
            put(&shares.to_be_bytes());
            put(stock);
            put(&price.to_be_bytes());
            put(&matched.to_be_bytes());
            b'P'
        }
        Body::Cross { shares, stock, price, matched, kind } => {
            put(&shares.to_be_bytes());
            put(stock);
            put(&price.to_be_bytes());
            put(&matched.to_be_bytes());
            put(&[kind]);
            b'Q'
        }
        Body::Broken { matched } => {
            put(&matched.to_be_bytes());
            b'B'
        }
        Body::Other { kind, payload } => {
            put(payload);
            kind
        }
    };
    out[start + 2] = kind;
    let len = (out.len() - start - 2) as u16;
    out[start..start + 2].copy_from_slice(&len.to_be_bytes());
}
