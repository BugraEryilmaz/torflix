use std::collections::VecDeque;
use std::fmt::Write;
use std::io::{self, Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, anyhow};
use iroh::Endpoint;
use iroh::endpoint::{Connection, ConnectionError, ReadError, RecvStream};
use tokio::runtime::Runtime;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;
use torflix_torrent::Cancel;

use crate::server::{CLOSE_WAIT, endpoint};
use crate::wire::{self, ALPN, Answer, Ask, LONG, NOT_ALLOWED, UNREADABLE};
use crate::{Computer, Cursor, Figures, Film, Halt, Invite, Key, Subtitle};

/// Reaching the computer once.
const CONNECT_WAIT: Duration = Duration::from_secs(8);
/// A read goes on trying to reach the computer again for this long: the
/// phone changes networks, or was asleep. A player asks a few more times
/// after a read failed, and each of those tries once.
const PATIENCE: Duration = Duration::from_secs(12);
const AGAIN: Duration = Duration::from_millis(500);
const FIGURES_WAIT: Duration = Duration::from_secs(2);
/// A seek this far ahead reads on through what lies between, which is on
/// its way already, instead of asking anew.
const SKIP: u64 = 1 << 20;
/// A film that is closed is opened again by whoever switches players.
const LEAVE_AFTER: Duration = Duration::from_secs(5);
const RATE_WINDOW: Duration = Duration::from_secs(5);

/// The way to a computer this phone paired with. The connection is made
/// when something is asked, and again when it was lost. Clones share it.
#[derive(Clone)]
pub struct Link(Arc<Inner>);

struct Inner {
    /// Where it was when it last said so.
    computer: Mutex<Computer>,
    endpoint: Endpoint,
    connection: tokio::sync::Mutex<Option<Connection>>,
    /// Bytes of films that came.
    received: AtomicU64,
    history: Mutex<VecDeque<(Instant, u64)>>,
    /// Taken when dropped.
    runtime: Option<Runtime>,
}

impl Link {
    /// Pair with the computer that made `invite`, for good. `key` is this
    /// phone's own and `name` what the computer calls it. Blocks.
    pub fn pair(invite: &Invite, key: &Key, name: &str, cancel: &Cancel) -> anyhow::Result<Self> {
        let link = Self::new(invite.computer.clone(), key)?;
        let ask = Ask::Pair {
            secret: invite.secret,
            name: name.into(),
        };
        let answer = link.0.wait(link.0.ask(&ask), cancel)?;
        link.0.moved(answer.0);
        Ok(link)
    }

    /// The way to a computer this phone paired with before. Asks nothing
    /// yet.
    pub fn new(computer: Computer, key: &Key) -> anyhow::Result<Self> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .thread_name("torflix-computer")
            .build()?;
        let endpoint = runtime
            .block_on(endpoint(&computer.reach, key, 0))
            .context("cannot open a network socket")?;
        Ok(Self(Arc::new(Inner {
            computer: Mutex::new(computer),
            endpoint,
            connection: tokio::sync::Mutex::default(),
            received: AtomicU64::new(0),
            history: Mutex::default(),
            runtime: Some(runtime),
        })))
    }

    /// Where the computer is, as it said last. Worth keeping when it
    /// changed.
    pub fn computer(&self) -> Computer {
        self.0.computer.lock().unwrap().clone()
    }

    /// Whether the computer answers, and where it is now. Blocks.
    pub fn hello(&self, cancel: &Cancel) -> anyhow::Result<Computer> {
        let (answer, _) = self.0.wait(self.0.ask(&Ask::Hello), cancel)?;
        self.0.moved(answer);
        Ok(self.computer())
    }

    /// Ask something in the app's own words. `heard` takes every part of
    /// the answer as it comes. Blocks until the last.
    pub fn talk(
        &self,
        question: Vec<u8>,
        cancel: &Cancel,
        heard: &mut dyn FnMut(Vec<u8>),
    ) -> anyhow::Result<()> {
        let ask = Ask::Talk(question);
        let talking = async {
            let (mut answer, mut stream) = self.0.ask(&ask).await?;
            loop {
                match answer {
                    Answer::Part(part) => heard(part),
                    Answer::Done => return Ok(()),
                    Answer::Failed(why) => return Err(Trouble::Refused(anyhow!(why))),
                    _ => return Err(odd()),
                }
                answer = wire::receive(&mut stream, LONG)
                    .await
                    .map_err(Trouble::Lost)?;
            }
        };
        self.0.wait(talking, cancel)
    }

    /// Have the computer open the film `what` tells of. Blocks.
    pub fn open(&self, what: Vec<u8>, cancel: &Cancel) -> anyhow::Result<RemoteFilm> {
        let ask = Ask::Open(what);
        let (answer, _) = self.0.wait(self.0.ask(&ask), cancel)?;
        let (Answer::Film { film, name, size }, Ask::Open(what)) = (answer, ask) else {
            return Err(odd().into_error());
        };
        Ok(RemoteFilm {
            what: Arc::new(what),
            film: Arc::new(AtomicU64::new(film)),
            name,
            size,
            verified: AtomicU64::new(0),
            link: self.0.clone(),
        })
    }

    /// How the computer is reached, and how fast its films come. None
    /// without a connection.
    pub fn describe(&self) -> Option<String> {
        self.0.is_connected().then(|| self.0.describe())
    }

    /// The device has a new network, or woke up. Does not block.
    pub fn network_changed(&self) {
        let endpoint = self.0.endpoint.clone();
        self.0
            .runtime()
            .spawn(async move { endpoint.network_change().await });
    }

    /// Drop the connection, as a phone that slept finds it. For tests.
    #[doc(hidden)]
    pub fn lose_connection(&self) {
        if let Some(connection) = &*self.0.connection.blocking_lock() {
            connection.close(0u32.into(), b"test");
        }
    }
}

/// `Cancel` is for blocking callers and cannot be awaited.
async fn cancelled(cancel: &Cancel) {
    while !cancel.is_cancelled() {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// A film the computer has open and sends here.
pub struct RemoteFilm {
    /// What opened it, for a computer that let go of it since.
    what: Arc<Vec<u8>>,
    /// The number the computer knows it by.
    film: Arc<AtomicU64>,
    name: String,
    size: u64,
    /// How much of it the computer had when it last answered.
    verified: AtomicU64,
    link: Arc<Inner>,
}

impl Film for RemoteFilm {
    fn name(&self) -> &str {
        &self.name
    }

    fn size(&self) -> u64 {
        self.size
    }

    fn open(&self, main: bool) -> anyhow::Result<Box<dyn Cursor>> {
        Ok(Box::new(RemoteCursor {
            what: self.what.clone(),
            film: self.film.clone(),
            size: self.size,
            main,
            position: 0,
            stream: None,
            lost: None,
            nudge: Arc::default(),
            stop: CancellationToken::new(),
            link: self.link.clone(),
        }))
    }

    fn figures(&self, starving: bool) -> Figures {
        let link = &self.link;
        let ask = Ask::Figures {
            film: self.film.load(Ordering::Acquire),
            starving,
        };
        let asked = link
            .runtime()
            .block_on(async { tokio::time::timeout(FIGURES_WAIT, link.ask(&ask)).await });
        let mut figures = match asked {
            Ok(Ok((Answer::Figures(figures), _))) => {
                self.verified.store(figures.verified, Ordering::Relaxed);
                figures
            }
            _ => Figures {
                summary: "The computer does not answer".into(),
                verified: self.verified.load(Ordering::Relaxed),
                size: self.size,
                stalled: starving,
                ..Figures::default()
            },
        };
        figures.link = Some(link.describe());
        figures
    }

    fn subtitles(&self, cancel: &Cancel, found: &mut dyn FnMut(Subtitle)) {
        let ask = Ask::Subtitles {
            film: self.film.load(Ordering::Acquire),
        };
        // Those that came before the connection was lost are here.
        let _ = self.link.wait(
            async {
                let (mut answer, mut stream) = self.link.ask(&ask).await?;
                while let Answer::Subtitle(subtitle) = answer {
                    found(subtitle);
                    answer = wire::receive(&mut stream, LONG)
                        .await
                        .map_err(Trouble::Lost)?;
                }
                Ok(())
            },
            cancel,
        );
    }
}

impl Drop for RemoteFilm {
    /// The computer lets go of it by itself after a while; this is sooner.
    fn drop(&mut self) {
        let film = self.film.load(Ordering::Acquire);
        let link = Arc::downgrade(&self.link);
        self.link.runtime().spawn(async move {
            // The last reader's stream ends first.
            tokio::time::sleep(LEAVE_AFTER).await;
            let Some(link) = link.upgrade() else {
                return;
            };
            if link.is_connected() {
                let _ = link.ask(&Ask::Leave { film }).await;
            }
            // Letting go of the last link ends its runtime, which a task of
            // that runtime cannot do.
            tokio::task::spawn_blocking(move || drop(link));
        });
    }
}

/// Why a question has no answer.
enum Trouble {
    /// The computer was not reached, or was lost. Worth another try.
    Lost(anyhow::Error),
    /// It answered, and will again.
    Refused(anyhow::Error),
}

impl Trouble {
    fn into_error(self) -> anyhow::Error {
        match self {
            Self::Lost(error) => error.context("the computer cannot be reached"),
            Self::Refused(error) => error,
        }
    }
}

impl Inner {
    fn runtime(&self) -> &Runtime {
        self.runtime
            .as_ref()
            .expect("a link has its runtime until it is dropped")
    }

    fn wait<T>(
        &self,
        what: impl Future<Output = Result<T, Trouble>>,
        cancel: &Cancel,
    ) -> anyhow::Result<T> {
        self.runtime().block_on(async {
            tokio::select! {
                done = what => done.map_err(Trouble::into_error),
                _ = cancelled(cancel) => Err(torflix_torrent::Cancelled.into()),
            }
        })
    }

    /// Keep where the computer says it is.
    fn moved(&self, answer: Answer) {
        if let Answer::Computer(computer) = answer {
            *self.computer.lock().unwrap() = computer;
        }
    }

    fn is_connected(&self) -> bool {
        match self.connection.try_lock().as_deref() {
            Ok(Some(connection)) => connection.close_reason().is_none(),
            _ => false,
        }
    }

    async fn connection(&self) -> Result<Connection, Trouble> {
        // Everyone who finds the connection lost waits for the same new one.
        let mut current = self.connection.lock().await;
        if let Some(connection) = &*current {
            match connection.close_reason() {
                None => return Ok(connection.clone()),
                Some(reason) => refused(&reason)?,
            }
        }
        let addr = self.computer.lock().unwrap().addr.clone();
        let connect = self.endpoint.connect(addr, ALPN);
        let connection = tokio::time::timeout(CONNECT_WAIT, connect)
            .await
            .map_err(|_| Trouble::Lost(anyhow!("it does not answer")))?
            .map_err(|error| Trouble::Lost(error.into()))?;
        *current = Some(connection.clone());
        Ok(connection)
    }

    /// Ask something, and leave the stream where the first answer ended.
    async fn ask(&self, ask: &Ask) -> Result<(Answer, RecvStream), Trouble> {
        let connection = self.connection().await?;
        let answered = async {
            let (mut send, mut recv) = connection.open_bi().await?;
            wire::send(&mut send, ask).await?;
            send.finish()?;
            let answer: Answer = wire::receive(&mut recv, LONG).await?;
            anyhow::Ok((answer, recv))
        };
        match answered.await {
            Ok((Answer::Failed(why), _)) => Err(Trouble::Refused(anyhow!(why))),
            Ok(answer) => Ok(answer),
            Err(error) => {
                if let Some(reason) = connection.close_reason() {
                    refused(&reason)?;
                }
                Err(Trouble::Lost(error))
            }
        }
    }

    /// How the computer is reached, and how fast the film comes.
    fn describe(&self) -> String {
        let mut line = match self.connection.try_lock().as_deref() {
            Ok(Some(connection)) if connection.close_reason().is_none() => {
                let paths = connection.paths();
                match paths.iter().find(|path| path.is_selected()) {
                    Some(path) => format!(
                        "{} · {} ms",
                        if path.is_relay() {
                            "Through a relay"
                        } else {
                            "Direct"
                        },
                        path.rtt().as_millis()
                    ),
                    None => "Connected".to_owned(),
                }
            }
            _ => "Connecting".to_owned(),
        };
        let now = Instant::now();
        let received = self.received.load(Ordering::Relaxed);
        let mut history = self.history.lock().unwrap();
        history.push_back((now, received));
        while history.len() > 2 && now - history[1].0 >= RATE_WINDOW {
            history.pop_front();
        }
        let (then, before) = history[0];
        let seconds = (now - then).as_secs_f64();
        if seconds > 0. {
            let mbit = (received - before) as f64 * 8e-6 / seconds;
            let _ = write!(line, " · {mbit:.1} Mbit/s");
        }
        line
    }
}

/// An error when the computer closed the connection because this phone is not
/// paired with it.
fn refused(reason: &ConnectionError) -> Result<(), Trouble> {
    match reason {
        ConnectionError::ApplicationClosed(close) if close.error_code == NOT_ALLOWED.into() => {
            Err(Trouble::Refused(anyhow!(
                "the computer does not know this phone: pair again, with a new code"
            )))
        }
        _ => Ok(()),
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        let Some(runtime) = self.runtime.take() else {
            return;
        };
        runtime.block_on(async {
            let _ = tokio::time::timeout(CLOSE_WAIT, self.endpoint.close()).await;
        });
        runtime.shutdown_background();
    }
}

struct RemoteCursor {
    what: Arc<Vec<u8>>,
    film: Arc<AtomicU64>,
    size: u64,
    main: bool,
    position: u64,
    /// The film's bytes from the offset beside it on.
    stream: Option<(u64, RecvStream)>,
    /// Since when the computer has not been reached.
    lost: Option<Instant>,
    nudge: Arc<Notify>,
    stop: CancellationToken,
    link: Arc<Inner>,
}

impl RemoteCursor {
    async fn fill(&mut self, buf: &mut [u8]) -> anyhow::Result<usize> {
        loop {
            match self.try_fill(buf).await {
                Ok(read) => {
                    self.lost = None;
                    return Ok(read);
                }
                Err(Trouble::Lost(_))
                    if self.lost.get_or_insert_with(Instant::now).elapsed() < PATIENCE =>
                {
                    self.stream = None;
                    tokio::time::sleep(AGAIN).await;
                }
                Err(trouble) => {
                    self.stream = None;
                    return Err(trouble.into_error());
                }
            }
        }
    }

    /// Whatever is awaited here can be given up: the stream and its offset
    /// move together.
    async fn try_fill(&mut self, buf: &mut [u8]) -> Result<usize, Trouble> {
        let near = |at: u64| self.position.checked_sub(at).is_some_and(|gap| gap <= SKIP);
        if !self.stream.as_ref().is_some_and(|(at, _)| near(*at)) {
            // Tells the computer to stop sending the old place.
            self.stream = None;
            let offset = self.position;
            let mut stream = self.ask_from(offset).await?;
            if stream.is_none() {
                // It let go of the film, or was started anew.
                self.open_again().await?;
                stream = self.ask_from(offset).await?;
            }
            let stream = stream.ok_or_else(odd)?;
            self.stream = Some((offset, stream));
        }
        let (at, stream) = self.stream.as_mut().expect("it was just opened");
        while *at < self.position {
            let mut skipped = [0; 16 << 10];
            let gap = ((self.position - *at) as usize).min(skipped.len());
            let read = receive(stream, &mut skipped[..gap]).await?;
            *at += read as u64;
            self.link.received.fetch_add(read as u64, Ordering::Relaxed);
        }
        let read = receive(stream, buf).await?;
        *at += read as u64;
        self.position = *at;
        self.link.received.fetch_add(read as u64, Ordering::Relaxed);
        Ok(read)
    }
}

impl RemoteCursor {
    /// None when the computer does not have the film open.
    async fn ask_from(&self, offset: u64) -> Result<Option<RecvStream>, Trouble> {
        let ask = Ask::Read {
            film: self.film.load(Ordering::Acquire),
            offset,
            main: self.main,
        };
        match self.link.ask(&ask).await? {
            (Answer::Bytes, stream) => Ok(Some(stream)),
            (Answer::NotOpen, _) => Ok(None),
            _ => Err(odd()),
        }
    }

    async fn open_again(&self) -> Result<(), Trouble> {
        let ask = Ask::Open(self.what.to_vec());
        match self.link.ask(&ask).await? {
            (Answer::Film { film, size, .. }, _) if size == self.size => {
                self.film.store(film, Ordering::Release);
                Ok(())
            }
            _ => Err(odd()),
        }
    }
}

fn odd() -> Trouble {
    Trouble::Refused(anyhow!("the computer gave an answer that does not fit"))
}

/// At least one byte.
async fn receive(stream: &mut RecvStream, buf: &mut [u8]) -> Result<usize, Trouble> {
    match stream.read(buf).await {
        Ok(Some(read)) if read > 0 => Ok(read),
        Ok(_) => Err(Trouble::Lost(anyhow!("the film ended early"))),
        Err(ReadError::Reset(code)) if code == UNREADABLE.into() => Err(Trouble::Refused(anyhow!(
            "the computer cannot read this part of the film"
        ))),
        Err(error) => Err(Trouble::Lost(error.into())),
    }
}

fn halted() -> io::Error {
    io::Error::other("reading from the computer was cancelled")
}

impl Read for RemoteCursor {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() || self.position >= self.size {
            return Ok(0);
        }
        let (link, nudge, stop) = (self.link.clone(), self.nudge.clone(), self.stop.clone());
        link.runtime().block_on(async {
            tokio::select! {
                biased;
                _ = stop.cancelled() => Err(halted()),
                _ = nudge.notified() => Err(halted()),
                read = self.fill(buf) => read.map_err(io::Error::other),
            }
        })
    }
}

impl Seek for RemoteCursor {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let target = match to {
            SeekFrom::Start(at) => Some(at),
            SeekFrom::Current(by) => self.position.checked_add_signed(by),
            SeekFrom::End(by) => self.size.checked_add_signed(by),
        };
        self.position = target
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "seek before the start"))?;
        Ok(self.position)
    }
}

impl Cursor for RemoteCursor {
    fn halt(&self) -> Halt {
        let (nudge, stop) = (self.nudge.clone(), self.stop.clone());
        Halt::new(move || nudge.notify_waiters(), move || stop.cancel())
    }
}
