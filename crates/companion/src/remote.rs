use std::collections::VecDeque;
use std::fmt::Write;
use std::io::{self, Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, anyhow, bail};
use iroh::Endpoint;
use iroh::endpoint::{Connection, ConnectionError, ReadError, RecvStream};
use tokio::runtime::Runtime;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;
use torflix_torrent::Cancel;

use crate::server::{CLOSE_WAIT, endpoint};
use crate::wire::{self, ALPN, Ask, NOT_ALLOWED, Reply, UNREADABLE, What};
use crate::{Cursor, Figures, Film, Halt, Ticket};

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
const RATE_WINDOW: Duration = Duration::from_secs(5);

/// A film that Torflix on the owner's computer torrents and sends here.
pub struct RemoteFilm {
    name: String,
    size: u64,
    /// How much of it the computer had when it last answered.
    verified: AtomicU64,
    link: Arc<Link>,
}

impl RemoteFilm {
    /// Connect to the computer that made `ticket`. Blocks.
    pub fn open(ticket: Ticket, cancel: &Cancel) -> anyhow::Result<Self> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .thread_name("torflix-remote")
            .build()?;
        // A film served to the local network needs nobody else.
        let anywhere = ticket.addr.relay_urls().next().is_some();
        let endpoint = runtime
            .block_on(endpoint(anywhere))
            .context("cannot open a network socket")?;
        let link = Arc::new(Link {
            ticket,
            endpoint,
            connection: tokio::sync::Mutex::default(),
            received: AtomicU64::new(0),
            history: Mutex::default(),
            runtime: Some(runtime),
        });
        let asked = link.runtime().block_on(async {
            tokio::select! {
                asked = link.ask(What::Film) => Some(asked),
                _ = cancelled(cancel) => None,
            }
        });
        let reply = match asked {
            Some(Ok((reply, _))) => reply,
            Some(Err(trouble)) => return Err(trouble.into_error()),
            None => return Err(torflix_torrent::Cancelled.into()),
        };
        let Reply::Film { name, size } = reply else {
            bail!("the computer gave an answer that does not fit");
        };
        Ok(Self {
            name,
            size,
            verified: AtomicU64::new(0),
            link,
        })
    }

    /// Drop the connection, as a phone that slept finds it. For tests.
    #[doc(hidden)]
    pub fn lose_connection(&self) {
        if let Some(connection) = &*self.link.connection.blocking_lock() {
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

impl Film for RemoteFilm {
    fn name(&self) -> &str {
        &self.name
    }

    fn size(&self) -> u64 {
        self.size
    }

    fn open(&self, main: bool) -> anyhow::Result<Box<dyn Cursor>> {
        Ok(Box::new(RemoteCursor {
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
        let asked = link.runtime().block_on(async {
            let ask = link.ask(What::Figures { starving });
            tokio::time::timeout(FIGURES_WAIT, ask).await
        });
        let mut figures = match asked {
            Ok(Ok((Reply::Figures(figures), _))) => {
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
}

/// The connection to the computer, made again when it is lost.
struct Link {
    ticket: Ticket,
    endpoint: Endpoint,
    connection: tokio::sync::Mutex<Option<Connection>>,
    /// Bytes of the film that came.
    received: AtomicU64,
    history: Mutex<VecDeque<(Instant, u64)>>,
    /// Taken when dropped.
    runtime: Option<Runtime>,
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

impl Link {
    fn runtime(&self) -> &Runtime {
        self.runtime
            .as_ref()
            .expect("a link has its runtime until it is dropped")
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
        let connect = self.endpoint.connect(self.ticket.addr.clone(), ALPN);
        let connection = tokio::time::timeout(CONNECT_WAIT, connect)
            .await
            .map_err(|_| Trouble::Lost(anyhow!("it does not answer")))?
            .map_err(|error| Trouble::Lost(error.into()))?;
        *current = Some(connection.clone());
        Ok(connection)
    }

    /// Ask something, and leave the stream where the reply ended.
    async fn ask(&self, what: What) -> Result<(Reply, RecvStream), Trouble> {
        let connection = self.connection().await?;
        let ask = Ask {
            secret: self.ticket.secret,
            what,
        };
        let answered = async {
            let (mut send, mut recv) = connection.open_bi().await?;
            wire::send(&mut send, &ask).await?;
            send.finish()?;
            let reply: Reply = wire::receive(&mut recv).await?;
            anyhow::Ok((reply, recv))
        };
        match answered.await {
            Ok((Reply::Failed(why), _)) => Err(Trouble::Refused(anyhow!(why))),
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

/// An error when the computer closed the connection because of the ticket.
fn refused(reason: &ConnectionError) -> Result<(), Trouble> {
    match reason {
        ConnectionError::ApplicationClosed(close) if close.error_code == NOT_ALLOWED.into() => {
            Err(Trouble::Refused(anyhow!("the computer refused this code")))
        }
        _ => Ok(()),
    }
}

impl Drop for Link {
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
    size: u64,
    main: bool,
    position: u64,
    /// The film's bytes from the offset beside it on.
    stream: Option<(u64, RecvStream)>,
    /// Since when the computer has not been reached.
    lost: Option<Instant>,
    nudge: Arc<Notify>,
    stop: CancellationToken,
    link: Arc<Link>,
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
            let main = self.main;
            let (reply, stream) = self.link.ask(What::Read { offset, main }).await?;
            if !matches!(reply, Reply::Bytes) {
                let odd = anyhow!("the computer gave an answer that does not fit");
                return Err(Trouble::Refused(odd));
            }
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
