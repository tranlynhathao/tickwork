//! MoldUDP64 over real sockets: two lines that carry the same packets, a server that sends
//! messages again, and the receiving end. [`Line`] spoils a line on purpose, for tests. A line may
//! be a multicast group on this machine, and a receiver that comes in during the day takes a
//! picture of the book over TCP ([`crate::join`]) and reads on from there.

use crate::book::Book;
use crate::itch;
use crate::join::{self, Listing};
use crate::mold::{END_OF_SESSION, HEADER, HEARTBEAT, Header, Session, Stats, Store, Stream};
use crate::refbook::RefBook;
use crate::synth::Rng;
use std::io::{self, ErrorKind};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

pub const SESSION: Session = *b"TICKWORK01";

/// A nonblocking socket with a receive buffer as large as the system allows, up to 16 MiB.
pub fn socket(address: SocketAddr) -> io::Result<UdpSocket> {
    let socket = UdpSocket::bind(address)?;
    socket.set_nonblocking(true)?;
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        // A refusal leaves the default size, which costs requests and nothing else.
        for bytes in [16 << 20, 8 << 20, 4 << 20, 1 << 20] {
            let bytes: libc::c_int = bytes;
            // SAFETY: the pointer and length describe `bytes`, which outlives the call.
            let set = unsafe {
                libc::setsockopt(
                    socket.as_raw_fd(),
                    libc::SOL_SOCKET,
                    libc::SO_RCVBUF,
                    (&raw const bytes).cast(),
                    size_of::<libc::c_int>() as libc::socklen_t,
                )
            };
            if set == 0 {
                break;
            }
        }
    }
    Ok(socket)
}

pub fn loopback() -> io::Result<UdpSocket> {
    socket((Ipv4Addr::LOCALHOST, 0).into())
}

/// Two multicast groups for the two lines, on ports that were free a moment ago.
pub fn groups() -> io::Result<[SocketAddr; 2]> {
    let free = [UdpSocket::bind("0.0.0.0:0")?, UdpSocket::bind("0.0.0.0:0")?];
    let group = |last: u8, socket: &UdpSocket| {
        io::Result::Ok(SocketAddr::from((Ipv4Addr::new(239, 192, 77, last), socket.local_addr()?.port())))
    };
    Ok([group(1, &free[0])?, group(2, &free[1])?])
}

/// A socket that has joined a multicast group on the loopback interface.
pub fn member(group: SocketAddr) -> io::Result<UdpSocket> {
    let SocketAddr::V4(group) = group else { return Err(ErrorKind::Unsupported.into()) };
    let socket = socket((Ipv4Addr::UNSPECIFIED, group.port()).into())?;
    socket.join_multicast_v4(group.ip(), &Ipv4Addr::LOCALHOST)?;
    Ok(socket)
}

/// A socket whose multicasts stay on this machine.
fn group_sender() -> io::Result<UdpSocket> {
    let socket = loopback()?;
    socket.set_multicast_loop_v4(true)?;
    socket.set_multicast_ttl_v4(0)?;
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        let interface = libc::in_addr { s_addr: u32::from_ne_bytes(Ipv4Addr::LOCALHOST.octets()) };
        // SAFETY: the pointer and length describe `interface`, which outlives the call.
        let set = unsafe {
            libc::setsockopt(
                socket.as_raw_fd(),
                libc::IPPROTO_IP,
                libc::IP_MULTICAST_IF,
                (&raw const interface).cast(),
                size_of::<libc::in_addr>() as libc::socklen_t,
            )
        };
        if set != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(socket)
}

/// `None` when there is nothing to read.
pub fn receive(socket: &UdpSocket, buffer: &mut [u8]) -> io::Result<Option<(usize, SocketAddr)>> {
    match socket.recv_from(buffer) {
        Ok(got) => Ok(Some(got)),
        Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => Ok(None),
        Err(e) => Err(e),
    }
}

/// Sends, waiting while the socket has no room.
pub fn send(socket: &UdpSocket, packet: &[u8], to: SocketAddr) -> io::Result<()> {
    loop {
        match socket.send_to(packet, to) {
            Ok(_) => return Ok(()),
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => {
                std::hint::spin_loop();
            }
            // macOS says this, where Linux would block.
            #[cfg(unix)]
            Err(e) if e.raw_os_error() == Some(libc::ENOBUFS) => std::hint::spin_loop(),
            Err(e) => return Err(e),
        }
    }
}

/// Answers every request that is waiting on `server`, passing each reply through `line`.
pub fn answer(server: &UdpSocket, session: Session, store: &Store<'_>, line: &mut Line) -> io::Result<u64> {
    let mut buffer = [0; 64];
    let mut reply = Vec::new();
    let mut answered = 0;
    while let Some((n, from)) = receive(server, &mut buffer)? {
        let Ok(request) = <&[u8; HEADER]>::try_from(&buffer[..n]) else { continue };
        let request = Header::from_bytes(request);
        if request.session == session
            && store.packet(request.session, request.sequence, request.count, &mut reply) > 0
        {
            let mut failed = Ok(());
            line.carry(&reply, |packet| failed = send(server, packet, from));
            failed?;
            answered += 1;
        }
    }
    Ok(answered)
}

/// The share of packets a line loses, sends twice and delivers late.
#[derive(Clone, Copy, Debug, Default)]
pub struct Faults {
    pub drop: f64,
    pub duplicate: f64,
    pub reorder: f64,
    pub seed: u64,
}

pub struct Line {
    faults: Faults,
    rng: Rng,
    /// Packets being delayed, with how many more are to pass them.
    late: Vec<(u64, Vec<u8>)>,
    pub dropped: u64,
    pub duplicated: u64,
    pub reordered: u64,
}

impl Line {
    pub fn new(faults: Faults, number: u64) -> Self {
        let rng = Rng(faults.seed.wrapping_mul(31).wrapping_add(number));
        Line { faults, rng, late: Vec::new(), dropped: 0, duplicated: 0, reordered: 0 }
    }

    fn happens(&mut self, share: f64) -> bool {
        (self.rng.below(1 << 53) as f64) < share * (1u64 << 53) as f64
    }

    /// Takes a packet at one end and calls `out` with whatever comes out at the other.
    pub fn carry(&mut self, packet: &[u8], mut out: impl FnMut(&[u8])) {
        if self.happens(self.faults.drop) {
            self.dropped += 1;
        } else if self.happens(self.faults.reorder) {
            self.reordered += 1;
            let behind = 1 + self.rng.below(8);
            self.late.push((behind, packet.to_vec()));
            return;
        } else {
            out(packet);
            if self.happens(self.faults.duplicate) {
                self.duplicated += 1;
                out(packet);
            }
        }
        self.late.retain_mut(|(behind, late)| {
            *behind -= 1;
            if *behind == 0 {
                out(late);
            }
            *behind > 0
        });
    }
}

/// What a publisher did to the packets it sent.
#[derive(Clone, Copy, Debug, Default)]
pub struct Sent {
    pub messages: u64,
    pub packets: u64,
    pub dropped: u64,
    pub duplicated: u64,
    pub reordered: u64,
    pub answered: u64,
    /// Pictures of the book handed out.
    pub pictures: u64,
}

/// One day's feed, and how to send it.
pub struct Feed<'a> {
    pub session: Session,
    pub data: &'a [u8],
    pub lines: [SocketAddr; 2],
    pub faults: Faults,
    /// Between two packets.
    pub gap: Duration,
    /// Where pictures of the book are asked for, if anywhere. It must not block.
    pub pictures: Option<&'a TcpListener>,
}

/// Sends the whole of a day on both lines, then says the session is over until `stop` is set.
/// Requests are answered all along. `progress` holds the number of messages sent so far.
pub fn publish(
    feed: &Feed<'_>,
    server: &UdpSocket,
    stop: &AtomicBool,
    progress: &AtomicU64,
) -> io::Result<Sent> {
    let Feed { session, data, lines, faults, gap, pictures } = *feed;
    let store = Store::new(data);
    let sender = |to: SocketAddr| if to.ip().is_multicast() { group_sender() } else { loopback() };
    let out = [sender(lines[0])?, sender(lines[1])?];
    // The book of what has been sent, which is what a picture shows.
    let (mut book, mut listing) = (Book::new(), Listing::default());
    let mut mischief = [Line::new(faults, 0), Line::new(faults, 1)];
    let mut replies = Line::new(Faults { drop: faults.drop, seed: faults.seed, ..Faults::default() }, 2);
    let mut sent = Sent { messages: store.len(), ..Sent::default() };
    let mut packet = Vec::new();
    let broadcast = |packet: &[u8], mischief: &mut [Line; 2]| -> io::Result<()> {
        for ((socket, line), to) in out.iter().zip(mischief).zip(lines) {
            let mut failed = Ok(());
            line.carry(packet, |p| failed = send(socket, p, to));
            failed?;
        }
        Ok(())
    };
    let hand_out = |book: &Book, listing: &Listing, next: u64| -> io::Result<u64> {
        let Some(listener) = pictures else { return Ok(0) };
        let mut connection: TcpStream = match listener.accept() {
            Ok((connection, _)) => connection,
            Err(e) if e.kind() == ErrorKind::WouldBlock => return Ok(0),
            Err(e) => return Err(e),
        };
        connection.set_nonblocking(false)?;
        let picture = join::picture(book, listing, next);
        // Written beside the feed, which goes on meanwhile. A receiver that hangs up loses it.
        std::thread::spawn(move || join::serve(&mut connection, &session, &picture));
        Ok(1)
    };
    let start = Instant::now();
    let mut next = 1;
    while next <= store.len() && !stop.load(Ordering::Relaxed) {
        let due = start + gap * sent.packets as u32;
        while Instant::now() < due {
            std::hint::spin_loop();
        }
        let first = next;
        next += u64::from(store.packet(session, next, END_OF_SESSION, &mut packet));
        broadcast(&packet, &mut mischief)?;
        if pictures.is_some() {
            for message in (first..next).filter_map(|n| store.message(n)) {
                listing.see(message);
                if let Ok(msg) = itch::parse(message) {
                    book.apply(&msg);
                }
            }
        }
        progress.store(next - 1, Ordering::Release);
        sent.packets += 1;
        sent.answered += answer(server, session, &store, &mut replies)?;
        sent.pictures += hand_out(&book, &listing, next)?;
    }
    let mut last = Instant::now();
    let mut turn = 0u32;
    while !stop.load(Ordering::Relaxed) {
        sent.answered += answer(server, session, &store, &mut replies)?;
        sent.pictures += hand_out(&book, &listing, next)?;
        if last.elapsed() >= Duration::from_millis(1) {
            last = Instant::now();
            turn += 1;
            let count = if turn.is_multiple_of(2) { HEARTBEAT } else { END_OF_SESSION };
            let header = Header { session, sequence: store.len() + 1, count };
            broadcast(&header.to_bytes(), &mut mischief)?;
        }
        std::thread::yield_now();
    }
    for line in &mischief {
        sent.dropped += line.dropped;
        sent.duplicated += line.duplicated;
        sent.reordered += line.reordered;
    }
    Ok(sent)
}

pub struct Receiver {
    lines: [UdpSocket; 2],
    /// Requests go out of this socket and the replies come back to it.
    ask: UdpSocket,
    server: SocketAddr,
    pub stream: Stream,
    buffer: Box<[u8]>,
    /// What the last packet completed, as ITCH frames.
    batch: Vec<u8>,
    start: Instant,
}

impl Receiver {
    pub fn new(lines: [UdpSocket; 2], server: SocketAddr) -> io::Result<Self> {
        Ok(Receiver {
            lines,
            ask: loopback()?,
            server,
            stream: Stream::new(None),
            buffer: vec![0; 1 << 16].into(),
            batch: Vec::new(),
            start: Instant::now(),
        })
    }

    pub fn lines(&self) -> io::Result<[SocketAddr; 2]> {
        Ok([self.lines[0].local_addr()?, self.lines[1].local_addr()?])
    }

    /// Reads at most one packet from each line and from the replies, hands out what they complete
    /// with the time the packet was read, and asks again for what is due. Returns the packets read.
    pub fn poll(&mut self, mut deliver: impl FnMut(Instant, u64, &[u8])) -> io::Result<usize> {
        let mut read = 0;
        for socket in [&self.lines[0], &self.lines[1], &self.ask] {
            let Some((n, _)) = receive(socket, &mut self.buffer)? else { continue };
            let at = Instant::now();
            let now = at.duration_since(self.start).as_nanos() as u64;
            read += 1;
            // An unreadable packet is counted by the stream; what it held is asked for again.
            let _ = self.stream.on_packet(now, &self.buffer[..n], |number, m| deliver(at, number, m));
        }
        self.ask_again()?;
        Ok(read)
    }

    /// Like [`Receiver::poll`], but hands over together all that one packet completes: the time the
    /// packet was read, the number of the first message and the messages as ITCH frames.
    pub fn poll_packets(&mut self, mut deliver: impl FnMut(Instant, u64, &[u8])) -> io::Result<usize> {
        let mut read = 0;
        for socket in [&self.lines[0], &self.lines[1], &self.ask] {
            let Some((n, _)) = receive(socket, &mut self.buffer)? else { continue };
            let at = Instant::now();
            let now = at.duration_since(self.start).as_nanos() as u64;
            read += 1;
            let (batch, mut first) = (&mut self.batch, None);
            batch.clear();
            let _ = self.stream.on_packet(now, &self.buffer[..n], |number, m| {
                first.get_or_insert(number);
                // Every message came with a length of two bytes, so it has one.
                batch.extend_from_slice(&(m.len() as u16).to_be_bytes());
                batch.extend_from_slice(m);
            });
            if let Some(first) = first {
                deliver(at, first, batch);
            }
        }
        self.ask_again()?;
        Ok(read)
    }

    /// Sends the request for missing messages, if one is due.
    fn ask_again(&mut self) -> io::Result<()> {
        if let Some(request) = self.stream.request(self.start.elapsed().as_nanos() as u64) {
            send(&self.ask, &request, self.server)?;
        }
        Ok(())
    }
}

/// Publishes `data` on two loopback lines spoilt by `faults` and receives it on this thread,
/// handing every message to `on_message`.
pub fn replay(
    data: &[u8],
    faults: Faults,
    gap: Duration,
    timeout: Duration,
    mut on_message: impl FnMut(u64, &[u8]),
) -> io::Result<(Sent, Stats)> {
    replay_packets(data, faults, gap, timeout, |first, frames| {
        for (number, message) in (first..).zip(itch::Frames::new(frames).filter_map(Result::ok)) {
            on_message(number, message);
        }
    })
}

/// [`replay`], but handing over together all that one packet completes: the number of the first
/// message and the messages as ITCH frames.
pub fn replay_packets(
    data: &[u8],
    faults: Faults,
    gap: Duration,
    timeout: Duration,
    mut on_packet: impl FnMut(u64, &[u8]),
) -> io::Result<(Sent, Stats)> {
    let server = loopback()?;
    let mut receiver = Receiver::new([loopback()?, loopback()?], server.local_addr()?)?;
    let lines = receiver.lines()?;
    let stop = AtomicBool::new(false);
    let progress = AtomicU64::new(0);
    let feed = Feed { session: SESSION, data, lines, faults, gap, pictures: None };
    let start = Instant::now();
    std::thread::scope(|s| {
        let publisher = s.spawn(|| publish(&feed, &server, &stop, &progress));
        let mut result = Ok(());
        while !receiver.stream.finished() {
            match receiver.poll_packets(|_, first, frames| on_packet(first, frames)) {
                Ok(0) => std::thread::yield_now(),
                Ok(_) => {}
                Err(e) => {
                    result = Err(e);
                    break;
                }
            }
            if start.elapsed() > timeout {
                let at = receiver.stream.next();
                result = Err(io::Error::new(ErrorKind::TimedOut, format!("stopped at message {at}")));
                break;
            }
        }
        stop.store(true, Ordering::Relaxed);
        let sent = publisher.join().expect("the publisher does not panic")?;
        result.map(|()| (sent, receiver.stream.stats))
    })
}

/// What a receiver that came in late is given, in order.
pub enum Got<'a> {
    /// The book it starts from, and the number of the first message that book does not hold.
    Picture(Box<Book>, u64),
    Message(u64, &'a [u8]),
}

/// Publishes `days` one after another, each on its own session, on two multicast groups of this
/// machine, and receives them with one receiver that joins once `join_after` messages of the first
/// day have gone by. `on` is called with the index of the day. Every part of it gives up after
/// `timeout`.
pub fn follow(
    days: &[(Session, &[u8])],
    faults: Faults,
    gap: Duration,
    join_after: u64,
    timeout: Duration,
    mut on: impl FnMut(usize, Got<'_>),
) -> io::Result<(Vec<Sent>, Stats)> {
    let server = loopback()?;
    let pictures = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    pictures.set_nonblocking(true)?;
    let picture_at = pictures.local_addr()?;
    let lines = groups()?;
    let progress = AtomicU64::new(0);
    // One flag a day: set once the receiver has read that day to its end.
    let over: Vec<AtomicBool> = days.iter().map(|_| AtomicBool::new(false)).collect();
    let start = Instant::now();
    let late = |what: &str| io::Error::new(ErrorKind::TimedOut, what.to_string());
    std::thread::scope(|s| {
        let publisher = s.spawn(|| {
            days.iter()
                .zip(&over)
                .map(|(&(session, data), over)| {
                    let feed = Feed { session, data, lines, faults, gap, pictures: Some(&pictures) };
                    publish(&feed, &server, over, &progress)
                })
                .collect::<io::Result<Vec<Sent>>>()
        });
        let mut receive_days = || -> io::Result<Stats> {
            let sent_so_far = join_after.min(Store::new(days[0].1).len());
            while progress.load(Ordering::Acquire) < sent_so_far {
                if start.elapsed() > timeout {
                    return Err(late("the publisher did not get there"));
                }
                std::thread::yield_now();
            }
            // Joined to the groups before the picture is asked for, so that nothing falls between.
            let mut receiver = Receiver::new([member(lines[0])?, member(lines[1])?], server.local_addr()?)?;
            receiver.stream = Stream::joining();
            let fetch = std::thread::spawn(move || {
                let mut connection = TcpStream::connect_timeout(&picture_at, timeout)?;
                connection.set_read_timeout(Some(timeout))?;
                join::fetch(&mut connection, 1 << 30)
            });
            let mut fetch = Some(fetch);
            let mut day = 0;
            while day < days.len() {
                if fetch.as_ref().is_some_and(|f| f.is_finished()) {
                    let (session, picture) = fetch.take().expect("checked").join().expect("no panic")?;
                    let (book, next) = join::load(&picture).map_err(io::Error::other)?;
                    if receiver.stream.session().is_some_and(|live| live != session) {
                        return Err(io::Error::other("the picture is of another session than the feed"));
                    }
                    on(day, Got::Picture(Box::new(book), next));
                    let now = receiver.start.elapsed().as_nanos() as u64;
                    receiver.stream.start_at(now, next, |n, m| on(day, Got::Message(n, m)));
                }
                if receiver.poll(|_, n, m| on(day, Got::Message(n, m)))? == 0 {
                    std::thread::yield_now();
                }
                if receiver.stream.session() == Some(days[day].0) && receiver.stream.finished() {
                    over[day].store(true, Ordering::Relaxed);
                    day += 1;
                }
                if start.elapsed() > timeout {
                    let at = receiver.stream.next();
                    return Err(late(&format!("stopped on day {day} at message {at}")));
                }
            }
            Ok(receiver.stream.stats)
        };
        let got = receive_days();
        for flag in &over {
            flag.store(true, Ordering::Relaxed);
        }
        let sent = publisher.join().expect("the publisher does not panic")?;
        got.map(|stats| (sent, stats))
    })
}

/// A book fed from the network beside one read from the file, compared after every message.
pub struct Mirror<'a> {
    file: Store<'a>,
    from_file: RefBook,
    from_network: Book,
    pub messages: u64,
}

impl<'a> Mirror<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Mirror {
            file: Store::new(data),
            from_file: RefBook::default(),
            from_network: Book::new(),
            messages: 0,
        }
    }

    /// Takes the book a picture showed, the first message it lacks being `next`: the file is read up
    /// to there and the two books are compared whole.
    pub fn join(&mut self, book: Book, next: u64) -> Result<(), String> {
        for number in self.messages + 1..next {
            let written = self.file.message(number).ok_or(format!("no message {number} in the file"))?;
            if let Ok(msg) = itch::parse(written) {
                self.from_file.apply(&msg);
            }
        }
        self.messages = next - 1;
        self.from_network = book;
        self.from_file.compare(&self.from_network).map_err(|e| format!("on joining at {next}: {e}"))
    }

    pub fn apply(&mut self, number: u64, message: &[u8]) -> Result<(), String> {
        let here = |e: &str| format!("message {number}: {e}");
        if number != self.messages + 1 {
            return Err(here("out of order"));
        }
        self.messages = number;
        let written = self.file.message(number).ok_or_else(|| here("not in the file"))?;
        if written != message {
            return Err(here("bytes differ from the file"));
        }
        // A message that cannot be parsed changes neither book.
        let (Ok(a), Ok(b)) = (itch::parse(written), itch::parse(message)) else { return Ok(()) };
        self.from_file.apply(&a);
        let effect = self.from_network.apply(&b);
        for (locate, side, price) in effect
            .removed
            .map(|r| (r.locate, r.side, r.price))
            .into_iter()
            .chain(effect.added.map(|a| (a.locate, a.side, a.price)))
        {
            self.from_file.compare_level(&self.from_network, locate, side, price).map_err(|e| here(&e))?;
        }
        if self.from_file.len() != self.from_network.len() {
            return Err(here("order counts differ"));
        }
        Ok(())
    }

    /// Takes what one packet completed, the ITCH frames from the message `first` on, into the book
    /// from the network by [`Book::apply_all`], and compares after every message as
    /// [`Mirror::apply`] does.
    pub fn apply_packet(&mut self, first: u64, frames: &[u8]) -> Result<(), String> {
        let here = |number: u64, e: &str| format!("message {number}: {e}");
        let mut number = first;
        for frame in itch::Frames::new(frames) {
            let frame = frame.map_err(|e| here(number, &e.to_string()))?;
            if number != self.messages + 1 + (number - first) {
                return Err(here(number, "out of order"));
            }
            if self.file.message(number) != Some(frame) {
                return Err(here(number, "bytes differ from the file"));
            }
            number += 1;
        }
        let (from_file, mut wrong, mut unreadable) = (&mut self.from_file, Ok(()), Vec::new());
        let mut at = first;
        let readable = itch::messages(frames).filter_map(|item| {
            if item.is_err() {
                unreadable.push(at);
            }
            at += 1;
            item.ok()
        });
        self.from_network.apply_all(readable, |from_network, msg, effect| {
            if wrong.is_err() {
                return;
            }
            from_file.apply(msg);
            let touched = effect
                .removed
                .map(|r| (r.locate, r.side, r.price))
                .into_iter()
                .chain(effect.added.map(|a| (a.locate, a.side, a.price)));
            for (locate, side, price) in touched {
                if wrong.is_ok() {
                    wrong = from_file.compare_level(from_network, locate, side, price);
                }
            }
            if wrong.is_ok() && from_file.len() != from_network.len() {
                wrong = Err("order counts differ".into());
            }
        });
        self.messages = number - 1;
        wrong.map_err(|e| format!("in the packet from message {first}: {e}"))
    }

    /// Every message of the file has arrived and the whole books are equal.
    pub fn finish(&self) -> Result<(), String> {
        if self.messages != self.file.len() {
            return Err(format!("{} messages of {}", self.messages, self.file.len()));
        }
        self.from_file.compare(&self.from_network)
    }
}
