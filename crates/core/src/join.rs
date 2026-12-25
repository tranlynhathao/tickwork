//! Coming in during the day: a picture of the book, the way NASDAQ's GLIMPSE 5.0 sends it, over
//! SoupBinTCP 3.00.
//!
//! The picture is ITCH messages: the directory and the trading state of every instrument, one Add
//! Order for every resting order, in the order they wait at each price, and at the end a `G` with
//! the number of the first message the picture does not hold. The receiver reads the live feed from
//! that number on.

use crate::book::Book;
use crate::itch::{self, Body, Header, Message, Side, encode};
use std::collections::BTreeMap;
use std::io::{self, ErrorKind, Read, Write};

/// The messages a picture repeats besides the orders, kept as they pass.
#[derive(Default)]
pub struct Listing {
    directory: BTreeMap<u16, Vec<u8>>,
    state: BTreeMap<u16, Vec<u8>>,
    time: u64,
}

impl Listing {
    /// Takes one unframed message.
    pub fn see(&mut self, message: &[u8]) {
        let Ok(msg) = itch::parse(message) else { return };
        self.time = msg.header.timestamp;
        let kept = match msg.body {
            Body::Directory { .. } => &mut self.directory,
            Body::TradingAction { .. } => &mut self.state,
            _ => return,
        };
        kept.insert(msg.header.locate, message.to_vec());
    }
}

/// Appends one message with the two bytes of its length before it.
fn frame(out: &mut Vec<u8>, message: &[u8]) {
    out.extend_from_slice(&(message.len() as u16).to_be_bytes());
    out.extend_from_slice(message);
}

/// The picture of `book` as framed messages. `next` is the number of the first message that has not
/// gone into it.
pub fn picture(book: &Book, listing: &Listing, next: u64) -> Vec<u8> {
    let mut out = Vec::new();
    for message in listing.directory.values().chain(listing.state.values()) {
        frame(&mut out, message);
    }
    for locate in book.locates() {
        let stock: [u8; 8] = listing
            .directory
            .get(&locate)
            .and_then(|m| itch::parse(m).ok())
            .and_then(|m| match m.body {
                Body::Directory { stock, .. } => Some(*stock),
                _ => None,
            })
            .unwrap_or(*b"        ");
        for side in [Side::Buy, Side::Sell] {
            for level in book.levels(locate, side) {
                for (order, shares) in book.queue(locate, side, level.price) {
                    let header = Header { locate, tracking: 0, timestamp: listing.time };
                    let body =
                        Body::Add { order, side, shares, stock: &stock, price: level.price, mpid: None };
                    encode(&mut out, &Message { header, body });
                }
            }
        }
    }
    let mut end = [b' '; 21];
    end[0] = b'G';
    let digits = next.to_string();
    end[21 - digits.len()..].copy_from_slice(digits.as_bytes());
    frame(&mut out, &end);
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Broken {
    /// A message of the picture cannot be read.
    Message,
    /// The picture stops before its `G`, or goes on after it.
    End,
    /// The number in the `G` is not a number.
    Number,
}

impl std::fmt::Display for Broken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Broken::Message => "a message of the picture cannot be read",
            Broken::End => "the picture does not end at its G message",
            Broken::Number => "the G message holds no number",
        })
    }
}

impl std::error::Error for Broken {}

/// The book a picture shows, and the number of the next message of the live feed.
pub fn load(picture: &[u8]) -> Result<(Book, u64), Broken> {
    let mut book = Book::new();
    let mut frames = itch::Frames::new(picture);
    while let Some(message) = frames.next() {
        let message = message.map_err(|_| Broken::Message)?;
        if message.first() == Some(&b'G') {
            if message.len() != 21 || frames.next().is_some() {
                return Err(Broken::End);
            }
            let digits = std::str::from_utf8(&message[1..]).map_err(|_| Broken::Number)?;
            let next = digits.trim().parse().map_err(|_| Broken::Number)?;
            return if next == 0 { Err(Broken::Number) } else { Ok((book, next)) };
        }
        book.apply(&itch::parse(message).map_err(|_| Broken::Message)?);
    }
    Err(Broken::End)
}

const LOGIN: u8 = b'L';
const ACCEPTED: u8 = b'A';
const DATA: u8 = b'S';
const HEARTBEAT: u8 = b'H';
const DEBUG: u8 = b'+';
const OVER: u8 = b'Z';

/// Appends one SoupBinTCP packet: two bytes of length, then the type and the payload they count.
fn packet(out: &mut Vec<u8>, kind: u8, payload: &[u8]) {
    out.extend_from_slice(&(payload.len() as u16 + 1).to_be_bytes());
    out.push(kind);
    out.extend_from_slice(payload);
}

fn read_packet(from: &mut impl Read, payload: &mut Vec<u8>) -> io::Result<u8> {
    let mut head = [0; 3];
    from.read_exact(&mut head)?;
    let length = usize::from(u16::from_be_bytes([head[0], head[1]]));
    if length == 0 {
        return Err(io::Error::new(ErrorKind::InvalidData, "a packet with no type"));
    }
    payload.resize(length - 1, 0);
    from.read_exact(payload)?;
    Ok(head[2])
}

/// Text left in its field and padded with spaces.
fn field<const N: usize>(text: &[u8]) -> [u8; N] {
    let mut out = [b' '; N];
    out[..text.len().min(N)].copy_from_slice(&text[..text.len().min(N)]);
    out
}

/// Answers one connection: reads the login, sends the picture one message a packet, and ends the
/// session.
pub fn serve<S: Read + Write>(connection: &mut S, session: &[u8; 10], picture: &[u8]) -> io::Result<()> {
    let mut payload = Vec::new();
    if read_packet(connection, &mut payload)? != LOGIN || payload.len() != 46 {
        return Err(io::Error::new(ErrorKind::InvalidData, "not a login request"));
    }
    let mut out = Vec::new();
    let mut accepted = [b' '; 30];
    accepted[..10].copy_from_slice(session);
    accepted[29] = b'1';
    packet(&mut out, ACCEPTED, &accepted);
    for message in itch::Frames::new(picture).map_while(Result::ok) {
        packet(&mut out, DATA, message);
    }
    packet(&mut out, OVER, &[]);
    connection.write_all(&out)
}

/// Logs in and returns the picture as framed messages, with the session it belongs to. It stops at
/// the `G` and refuses one longer than `most` bytes.
pub fn fetch<S: Read + Write>(connection: &mut S, most: usize) -> io::Result<([u8; 10], Vec<u8>)> {
    let bad = |what: &str| io::Error::new(ErrorKind::InvalidData, what.to_string());
    let mut login = Vec::new();
    login.extend_from_slice(&field::<6>(b"tick"));
    login.extend_from_slice(&field::<10>(b"work"));
    login.extend_from_slice(&field::<10>(b""));
    // The number asked for, right in its twenty bytes: GLIMPSE is read from 1.
    login.extend_from_slice(b"                   1");
    let mut out = Vec::new();
    packet(&mut out, LOGIN, &login);
    connection.write_all(&out)?;
    let mut input = io::BufReader::new(connection);
    let mut payload = Vec::new();
    let mut session = None;
    let mut picture = Vec::new();
    loop {
        match read_packet(&mut input, &mut payload)? {
            ACCEPTED if payload.len() == 30 => {
                session = Some(payload[..10].try_into().expect("ten bytes"));
            }
            DATA => {
                let Some(session) = session else { return Err(bad("data before the login was accepted")) };
                frame(&mut picture, &payload);
                if picture.len() > most {
                    return Err(bad("the picture is too long"));
                }
                if payload.first() == Some(&b'G') {
                    return Ok((session, picture));
                }
            }
            HEARTBEAT | DEBUG => {}
            _ => return Err(bad("the session ended before the picture did")),
        }
    }
}
