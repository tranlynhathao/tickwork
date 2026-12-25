//! MoldUDP64 over real sockets: two lines that carry the same packets, a server that sends
//! messages again, and the receiving end. [`Line`] spoils a line on purpose, for tests.

use crate::book::Book;
use crate::itch;
use crate::mold::{END_OF_SESSION, HEADER, HEARTBEAT, Header, Session, Stats, Store, Stream};
use crate::refbook::RefBook;
use crate::synth::Rng;
use std::io::{self, ErrorKind};
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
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
pub fn answer(server: &UdpSocket, store: &Store<'_>, line: &mut Line) -> io::Result<u64> {
    let mut buffer = [0; 64];
    let mut reply = Vec::new();
    let mut answered = 0;
    while let Some((n, from)) = receive(server, &mut buffer)? {
        let Ok(request) = <&[u8; HEADER]>::try_from(&buffer[..n]) else { continue };
        let request = Header::from_bytes(request);
        if request.session == SESSION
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
}

/// Sends the whole of `data` on both lines, one packet every `gap`, then says the session is over
/// until `stop` is set. Requests are answered all along.
pub fn publish(
    data: &[u8],
    lines: [SocketAddr; 2],
    server: &UdpSocket,
    faults: Faults,
    gap: Duration,
    stop: &AtomicBool,
) -> io::Result<Sent> {
    let store = Store::new(data);
    let out = [loopback()?, loopback()?];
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
    let start = Instant::now();
    let mut next = 1;
    while next <= store.len() && !stop.load(Ordering::Relaxed) {
        let due = start + gap * sent.packets as u32;
        while Instant::now() < due {
            std::hint::spin_loop();
        }
        next += u64::from(store.packet(SESSION, next, END_OF_SESSION, &mut packet));
        broadcast(&packet, &mut mischief)?;
        sent.packets += 1;
        sent.answered += answer(server, &store, &mut replies)?;
    }
    let mut last = Instant::now();
    let mut turn = 0u32;
    while !stop.load(Ordering::Relaxed) {
        sent.answered += answer(server, &store, &mut replies)?;
        if last.elapsed() >= Duration::from_millis(1) {
            last = Instant::now();
            turn += 1;
            let count = if turn.is_multiple_of(2) { HEARTBEAT } else { END_OF_SESSION };
            let header = Header { session: SESSION, sequence: store.len() + 1, count };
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
        if let Some(request) = self.stream.request(self.start.elapsed().as_nanos() as u64) {
            send(&self.ask, &request, self.server)?;
        }
        Ok(read)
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
    let server = loopback()?;
    let mut receiver = Receiver::new([loopback()?, loopback()?], server.local_addr()?)?;
    let lines = receiver.lines()?;
    let stop = AtomicBool::new(false);
    let start = Instant::now();
    std::thread::scope(|s| {
        let publisher = s.spawn(|| publish(data, lines, &server, faults, gap, &stop));
        let mut result = Ok(());
        while !receiver.stream.finished() {
            match receiver.poll(|_, number, message| on_message(number, message)) {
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

    /// Every message of the file has arrived and the whole books are equal.
    pub fn finish(&self) -> Result<(), String> {
        if self.messages != self.file.len() {
            return Err(format!("{} messages of {}", self.messages, self.file.len()));
        }
        self.from_file.compare(&self.from_network)
    }
}
