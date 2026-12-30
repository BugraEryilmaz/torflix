use std::collections::{HashMap, HashSet};
use std::io::SeekFrom;
use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use anyhow::Context;
use iroh::endpoint::{Connection, QuicTransportConfig, RecvStream, SendStream, VarInt, presets};
use iroh::protocol::{AcceptError, ProtocolHandler, Router};
use iroh::{Endpoint, EndpointId, RelayConfig, RelayMap, RelayMode, SecretKey};
use tokio::runtime::Runtime;
use tokio::sync::mpsc;
use tokio::task::spawn_blocking;
use torflix_torrent::Cancel;

use crate::wire::{self, ALPN, Answer, Ask, LONG, NOT_ALLOWED, SHORT, UNREADABLE};
use crate::{Computer, Film, Halt, Invite, Key, Reach};

/// Read from the film at once, and how many of these wait to be sent.
const CHUNK: usize = 256 << 10;
const CHUNKS: usize = 4;
/// How far a reader of the film runs ahead of the player: what the phone
/// takes of a stream before its player asks for it.
pub(crate) const READ_AHEAD: u32 = 16 << 20;
/// A side that is gone for this long has gone.
const GONE: Duration = Duration::from_secs(15);
/// Time for goodbyes when either side ends.
pub(crate) const CLOSE_WAIT: Duration = Duration::from_secs(1);
/// An invitation nobody used is void after this long.
const INVITED: Duration = Duration::from_secs(15 * 60);
/// A film nobody has read for this long is let go of. A phone that sleeps
/// or changes networks finds it as it was before that.
const IDLE: Duration = Duration::from_secs(5 * 60);
const SWEEP: Duration = Duration::from_secs(10);
/// So many films are open at once, for all phones. Each has an engine.
const FILMS: usize = 16;
/// A phone's name is cut here.
const NAME: usize = 60;

/// Either side's end of the connection.
pub(crate) async fn endpoint(reach: &Reach, key: &Key, port: u16) -> anyhow::Result<Endpoint> {
    let builder = || {
        let transport = QuicTransportConfig::builder()
            .max_idle_timeout(Some(GONE.try_into()?))
            .stream_receive_window(VarInt::from_u32(READ_AHEAD))
            .send_window(READ_AHEAD.into())
            .build();
        let builder = match reach {
            Reach::Nearby => Endpoint::builder(presets::Minimal).relay_mode(RelayMode::Disabled),
            Reach::PublicRelays => Endpoint::builder(presets::N0),
            Reach::Relay { url, token } => {
                let mut relay = RelayConfig::from(url.clone());
                relay.auth_token = token.clone();
                Endpoint::builder(presets::Minimal)
                    .relay_mode(RelayMode::Custom(RelayMap::from(relay)))
            }
        };
        anyhow::Ok(
            builder
                .transport_config(transport)
                .secret_key(SecretKey::from_bytes(key)),
        )
    };
    if port != 0 {
        // Another program may have the port by now.
        let there = builder()?.bind_addr((Ipv4Addr::UNSPECIFIED, port))?;
        if let Ok(endpoint) = there.bind().await {
            return Ok(endpoint);
        }
    }
    Ok(builder()?.bind().await?)
}

/// A phone that paired with this computer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Phone {
    /// Its key's public half, which it proves to have each time.
    pub id: String,
    /// What it calls itself.
    pub name: String,
}

/// Takes the parts of an answer. False once nobody listens.
pub type Reply<'a> = &'a mut dyn FnMut(Vec<u8>) -> bool;

/// The app behind the [`Server`]. Everything is called on threads that may
/// block, several at once.
pub trait Host: Send + Sync + 'static {
    /// A phone used an invitation. It stays welcome for as long as this
    /// server runs; the app says so again when it starts the next.
    fn paired(&self, phone: Phone);

    /// Answer a question in the app's own words. `cancel` ends with the
    /// phone's interest.
    fn talk(&self, question: Vec<u8>, reply: Reply, cancel: &Cancel) -> Result<(), String>;

    /// Open the film that `what` tells of.
    fn open(&self, what: Vec<u8>, cancel: &Cancel) -> Result<Arc<dyn Film>, String>;
}

pub struct Options {
    /// This computer's own.
    pub key: Key,
    /// What the phone calls it.
    pub name: String,
    pub reach: Reach,
    /// The UDP port it had before, so that a phone finds it on the local
    /// network where it was. Zero for any.
    pub port: u16,
    /// The IDs of the phones that paired before.
    pub phones: Vec<String>,
}

/// Answers phones until it is dropped.
pub struct Server {
    shared: Arc<Shared>,
    router: Router,
    runtime: Option<Runtime>,
}

struct Shared {
    host: Arc<dyn Host>,
    endpoint: Endpoint,
    name: String,
    reach: Reach,
    /// A relay accepted this computer.
    anywhere: AtomicBool,
    welcome: Mutex<HashSet<EndpointId>>,
    invited: Mutex<Option<([u8; 16], Instant)>>,
    connections: Mutex<Vec<(EndpointId, Connection)>>,
    films: Films,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Server {
    pub fn start(options: Options, host: Arc<dyn Host>) -> anyhow::Result<Self> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .thread_name("torflix-phones")
            .build()?;
        let Options {
            key,
            name,
            reach,
            port,
            phones,
        } = options;
        let (shared, router) = runtime.block_on(async {
            let endpoint = endpoint(&reach, &key, port)
                .await
                .context("cannot open a network socket")?;
            let shared = Arc::new(Shared {
                host,
                endpoint: endpoint.clone(),
                name,
                reach,
                anywhere: AtomicBool::new(false),
                welcome: Mutex::new(phones.iter().filter_map(|id| id.parse().ok()).collect()),
                invited: Mutex::default(),
                connections: Mutex::default(),
                films: Films::default(),
            });
            let handler = Handler(shared.clone());
            let router = Router::builder(endpoint).accept(ALPN, handler).spawn();
            anyhow::Ok((shared, router))
        })?;
        if shared.reach != Reach::Nearby {
            let shared = Arc::downgrade(&shared);
            runtime.spawn(async move {
                let Some(endpoint) = shared.upgrade().map(|s| s.endpoint.clone()) else {
                    return;
                };
                // Never, for a relay that is not there or refuses the token.
                endpoint.online().await;
                if let Some(shared) = shared.upgrade() {
                    shared.anywhere.store(true, Ordering::Release);
                }
            });
        }
        let sweeping = Arc::downgrade(&shared);
        runtime.spawn(async move {
            loop {
                tokio::time::sleep(SWEEP).await;
                let Some(shared) = sweeping.upgrade() else {
                    return;
                };
                let _ = spawn_blocking(move || shared.films.sweep(IDLE)).await;
            }
        });
        Ok(Self {
            shared,
            router,
            runtime: Some(runtime),
        })
    }

    /// A code for one phone. It replaces the one before.
    pub fn invite(&self) -> Invite {
        let secret = rand::random();
        *lock(&self.shared.invited) = Some((secret, Instant::now()));
        Invite {
            computer: self.shared.computer(),
            secret,
        }
    }

    /// Nobody may use the last code any more.
    pub fn stop_inviting(&self) {
        lock(&self.shared.invited).take();
    }

    /// Never answer this phone again, and stop doing so now.
    pub fn forget(&self, phone: &str) {
        let Ok(id) = phone.parse::<EndpointId>() else {
            return;
        };
        lock(&self.shared.welcome).remove(&id);
        for (of, connection) in lock(&self.shared.connections).iter() {
            if *of == id {
                connection.close(NOT_ALLOWED.into(), b"forgotten");
            }
        }
    }

    /// Whether a relay has accepted this computer, so that phones reach it
    /// from other networks. It takes a moment after the start.
    pub fn is_anywhere(&self) -> bool {
        self.shared.anywhere.load(Ordering::Acquire)
    }

    /// The port it has, for [`Options::port`] next time.
    pub fn port(&self) -> u16 {
        let sockets = self.shared.endpoint.bound_sockets();
        let four = sockets.iter().find(|socket| socket.is_ipv4());
        four.map_or(0, |socket| socket.port())
    }

    /// The IDs of the phones that are connected now.
    pub fn connected(&self) -> Vec<String> {
        let connections = lock(&self.shared.connections);
        let ids: HashSet<EndpointId> = connections.iter().map(|(id, _)| *id).collect();
        ids.iter().map(ToString::to_string).collect()
    }

    /// The names of the films that are open for phones.
    pub fn films(&self) -> Vec<String> {
        self.shared.films.names()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let Some(runtime) = self.runtime.take() else {
            return;
        };
        runtime.block_on(async {
            let _ = tokio::time::timeout(CLOSE_WAIT, self.router.shutdown()).await;
        });
        // A reader may still wait for a piece; its halt has been called.
        runtime.shutdown_timeout(CLOSE_WAIT);
        // Here and not on a thread of the runtime, where a torrent engine
        // cannot end.
        self.shared.films.clear();
    }
}

/// The films that are open, each under a number that means nothing after
/// this server.
#[derive(Default)]
struct Films(Mutex<HashMap<u64, Arc<Opened>>>);

struct Opened {
    what: Vec<u8>,
    /// None until it is open, and again when it is let go of.
    film: Mutex<Option<Arc<dyn Film>>>,
    readers: AtomicUsize,
    used: Mutex<Instant>,
}

impl Films {
    /// The entry for `what`, its film opened or not yet. None when too many
    /// are.
    fn entry(&self, what: Vec<u8>) -> Option<(u64, Arc<Opened>)> {
        let mut films = lock(&self.0);
        if let Some((id, entry)) = films.iter().find(|(_, entry)| entry.what == what) {
            return Some((*id, entry.clone()));
        }
        if films.len() >= FILMS {
            return None;
        }
        let entry = Arc::new(Opened {
            what,
            film: Mutex::default(),
            readers: AtomicUsize::new(0),
            used: Mutex::new(Instant::now()),
        });
        let id = rand::random();
        films.insert(id, entry.clone());
        Some((id, entry))
    }

    fn get(&self, id: u64) -> Option<Arc<Opened>> {
        lock(&self.0).get(&id).cloned()
    }

    fn names(&self) -> Vec<String> {
        let entries: Vec<_> = lock(&self.0).values().cloned().collect();
        let film = |entry: &Arc<Opened>| {
            let film = entry.film.try_lock().ok()?;
            film.as_ref().map(|film| film.name().to_owned())
        };
        entries.iter().filter_map(film).collect()
    }

    /// Let go of the films nobody has read for `idle`.
    fn sweep(&self, idle: Duration) {
        let mut over = Vec::new();
        lock(&self.0).retain(|_, entry| {
            let keep = entry.readers.load(Ordering::Acquire) > 0
                || lock(&entry.used).elapsed() < idle
                // It is being opened.
                || entry.film.try_lock().is_err();
            if !keep {
                over.push(entry.clone());
            }
            keep
        });
        // Their engines end here, without the lock.
        drop(over);
    }

    fn clear(&self) {
        let films = std::mem::take(&mut *lock(&self.0));
        drop(films);
    }
}

impl Opened {
    fn film(&self) -> Option<Arc<dyn Film>> {
        *lock(&self.used) = Instant::now();
        lock(&self.film).clone()
    }
}

/// Counts a reader of a film while it reads.
struct Reading(Arc<Opened>);

impl Reading {
    fn new(film: Arc<Opened>) -> Self {
        film.readers.fetch_add(1, Ordering::AcqRel);
        Self(film)
    }
}

impl Drop for Reading {
    fn drop(&mut self) {
        *lock(&self.0.used) = Instant::now();
        self.0.readers.fetch_sub(1, Ordering::AcqRel);
    }
}

struct Handler(Arc<Shared>);

impl std::fmt::Debug for Handler {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Handler")
    }
}

impl ProtocolHandler for Handler {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        let shared = &self.0;
        let id = connection.remote_id();
        let number = connection.stable_id();
        if shared.is_welcome(id) {
            lock(&shared.connections).push((id, connection.clone()));
        }
        // Ends with the connection, and the answers with their streams.
        while let Ok((send, recv)) = connection.accept_bi().await {
            let (shared, connection) = (shared.clone(), connection.clone());
            tokio::spawn(async move {
                // The phone went away or asked for another place.
                let _ = shared.answer(&connection, send, recv).await;
            });
        }
        lock(&shared.connections).retain(|(_, c)| c.stable_id() != number);
        Ok(())
    }
}

impl Shared {
    fn is_welcome(&self, id: EndpointId) -> bool {
        lock(&self.welcome).contains(&id)
    }

    fn computer(&self) -> Computer {
        Computer {
            name: self.name.clone(),
            addr: self.endpoint.addr(),
            reach: self.reach.clone(),
        }
    }

    /// Whether `secret` is the invitation's, which works once.
    fn admit(&self, secret: &[u8; 16]) -> bool {
        let mut invited = lock(&self.invited);
        let good = invited
            .as_ref()
            .is_some_and(|(known, since)| same(known, secret) && since.elapsed() < INVITED);
        if good {
            invited.take();
        }
        good
    }

    async fn answer(
        self: Arc<Self>,
        connection: &Connection,
        mut send: SendStream,
        mut recv: RecvStream,
    ) -> anyhow::Result<()> {
        let id = connection.remote_id();
        let known = self.is_welcome(id);
        let ask: Ask = wire::receive(&mut recv, if known { LONG } else { SHORT }).await?;
        if let Ask::Pair { secret, name } = &ask
            && self.admit(secret)
        {
            let name: String = name.trim().chars().take(NAME).collect();
            if lock(&self.welcome).insert(id) {
                lock(&self.connections).push((id, connection.clone()));
            }
            let phone = Phone {
                id: id.to_string(),
                name,
            };
            let host = self.host.clone();
            spawn_blocking(move || host.paired(phone)).await?;
        } else if !known {
            connection.close(NOT_ALLOWED.into(), b"not paired");
            return Ok(());
        }
        let answer = match ask {
            Ask::Pair { .. } | Ask::Hello => Answer::Computer(self.computer()),
            Ask::Talk(question) => return self.talk(question, send).await,
            Ask::Open(what) => {
                let cancel = Cancel::new();
                let _ended = Ended(cancel.clone());
                let opening = spawn_blocking(move || self.open(what, &cancel));
                tokio::select! {
                    _ = send.stopped() => return Ok(()),
                    answer = opening => answer?,
                }
            }
            Ask::Figures { film, starving } => match self.films.get(film) {
                Some(entry) => {
                    let figures =
                        spawn_blocking(move || entry.film().map(|film| film.figures(starving)));
                    figures.await?.map_or(Answer::NotOpen, Answer::Figures)
                }
                None => Answer::NotOpen,
            },
            Ask::Read { film, offset, main } => match self.films.get(film) {
                Some(entry) => return stream_film(entry, offset, main, send).await,
                None => Answer::NotOpen,
            },
            Ask::Subtitles { film } => match self.films.get(film) {
                Some(entry) => return subtitles(entry, send).await,
                None => Answer::NotOpen,
            },
            Ask::Leave { film } => {
                if let Some(entry) = self.films.get(film)
                    && let Some(past) = Instant::now().checked_sub(IDLE)
                {
                    *lock(&entry.used) = past;
                    drop(entry);
                    spawn_blocking(move || self.films.sweep(IDLE)).await?;
                }
                Answer::Done
            }
        };
        wire::send(&mut send, &answer).await?;
        send.finish()?;
        Ok(())
    }

    fn open(&self, what: Vec<u8>, cancel: &Cancel) -> Answer {
        let Some((id, entry)) = self.films.entry(what) else {
            let why = "Too many films are open. Try again in a few minutes.";
            return Answer::Failed(why.into());
        };
        // Another phone, or this one before it lost the connection, may be
        // opening it now.
        let mut film = lock(&entry.film);
        if film.is_none() {
            match self.host.open(entry.what.clone(), cancel) {
                Ok(opened) => *film = Some(opened),
                Err(why) => {
                    drop(film);
                    lock(&self.films.0).remove(&id);
                    return Answer::Failed(why);
                }
            }
        }
        *lock(&entry.used) = Instant::now();
        let film = film.as_ref().expect("it was just opened");
        Answer::Film {
            film: id,
            name: film.name().to_owned(),
            size: film.size(),
        }
    }

    async fn talk(self: Arc<Self>, question: Vec<u8>, mut send: SendStream) -> anyhow::Result<()> {
        let cancel = Cancel::new();
        let _ended = Ended(cancel.clone());
        let (parts, mut ready) = mpsc::channel(16);
        let host = self.host.clone();
        let talking = spawn_blocking(move || {
            let mut reply = |part| parts.blocking_send(Answer::Part(part)).is_ok();
            host.talk(question, &mut reply, &cancel)
        });
        if !pass_on(&mut ready, &mut send).await? {
            return Ok(());
        }
        let last = match talking.await? {
            Ok(()) => Answer::Done,
            Err(why) => Answer::Failed(why),
        };
        wire::send(&mut send, &last).await?;
        send.finish()?;
        Ok(())
    }
}

/// Send the answers as they come, until there are no more. False when the
/// phone stopped listening.
async fn pass_on(
    ready: &mut mpsc::Receiver<Answer>,
    send: &mut SendStream,
) -> anyhow::Result<bool> {
    let stopped = send.stopped();
    tokio::pin!(stopped);
    loop {
        let answer = tokio::select! {
            _ = &mut stopped => return Ok(false),
            answer = ready.recv() => answer,
        };
        match answer {
            Some(answer) => wire::send(send, &answer).await?,
            None => return Ok(true),
        }
    }
}

async fn subtitles(entry: Arc<Opened>, mut send: SendStream) -> anyhow::Result<()> {
    let cancel = Cancel::new();
    let _ended = Ended(cancel.clone());
    let (parts, mut ready) = mpsc::channel(4);
    let reading = Reading::new(entry.clone());
    let looking = spawn_blocking(move || {
        let _reading = reading;
        if let Some(film) = entry.film() {
            film.subtitles(&cancel, &mut |subtitle| {
                let _ = parts.blocking_send(Answer::Subtitle(subtitle));
            });
        }
    });
    if pass_on(&mut ready, &mut send).await? {
        looking.await?;
        wire::send(&mut send, &Answer::Done).await?;
        send.finish()?;
    }
    Ok(())
}

/// Every byte is compared, so that the time taken tells nothing.
fn same(a: &[u8; 16], b: &[u8; 16]) -> bool {
    a.iter().zip(b).fold(0, |all, (a, b)| all | (a ^ b)) == 0
}

/// Cancels what runs for a phone once nobody waits for it.
struct Ended(Cancel);

impl Drop for Ended {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

/// Stops the thread that reads the film once nobody listens.
struct Stop(Halt);

impl Drop for Stop {
    fn drop(&mut self) {
        self.0.stop();
    }
}

async fn stream_film(
    entry: Arc<Opened>,
    offset: u64,
    main: bool,
    mut send: SendStream,
) -> anyhow::Result<()> {
    let reading = Reading::new(entry.clone());
    let opened = spawn_blocking(move || {
        let Some(film) = entry.film() else {
            return Ok(None);
        };
        let mut cursor = film.open(main)?;
        cursor.seek(SeekFrom::Start(offset))?;
        anyhow::Ok(Some(cursor))
    })
    .await?;
    let mut cursor = match opened {
        Ok(Some(cursor)) => cursor,
        other => {
            let answer = match other {
                Err(error) => Answer::Failed(format!("{error:#}")),
                _ => Answer::NotOpen,
            };
            wire::send(&mut send, &answer).await?;
            send.finish()?;
            return Ok(());
        }
    };
    let _stop = Stop(cursor.halt());
    wire::send(&mut send, &Answer::Bytes).await?;

    let (chunks, mut ready) = mpsc::channel(CHUNKS);
    spawn_blocking(move || {
        // Until the thread is done with the film, not only the stream.
        let _reading = reading;
        loop {
            let mut chunk = vec![0; CHUNK];
            let read = cursor.read(&mut chunk);
            let last = !matches!(read, Ok(n) if n > 0);
            let read = read.map(|n| {
                chunk.truncate(n);
                chunk
            });
            if chunks.blocking_send(read).is_err() || last {
                return;
            }
        }
    });
    let stopped = send.stopped();
    tokio::pin!(stopped);
    loop {
        let chunk = tokio::select! {
            _ = &mut stopped => return Ok(()),
            chunk = ready.recv() => chunk,
        };
        match chunk {
            Some(Ok(chunk)) if !chunk.is_empty() => send.write_all(&chunk).await?,
            Some(Err(_)) => {
                send.reset(UNREADABLE.into())?;
                return Ok(());
            }
            // The end of the film.
            _ => break,
        }
    }
    send.finish()?;
    Ok(())
}
