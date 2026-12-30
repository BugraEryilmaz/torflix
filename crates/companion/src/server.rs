use std::io::SeekFrom;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use anyhow::Context;
use iroh::endpoint::{Connection, QuicTransportConfig, RecvStream, SendStream, VarInt, presets};
use iroh::protocol::{AcceptError, ProtocolHandler, Router};
use iroh::{Endpoint, RelayConfig, RelayMap, RelayMode};
use tokio::runtime::Runtime;
use tokio::sync::mpsc;
use tokio::task::spawn_blocking;

use crate::wire::{self, ALPN, Ask, NOT_ALLOWED, Reply, UNREADABLE, What};
use crate::{Film, Halt, Reach, Ticket};

/// Read from the film at once, and how many of these wait to be sent.
const CHUNK: usize = 256 << 10;
const CHUNKS: usize = 4;
/// How far a reader of the film runs ahead of the player: what the phone
/// takes of a stream before its player asks for it.
pub(crate) const READ_AHEAD: u32 = 16 << 20;
/// A side that is gone for this long has gone.
const GONE: Duration = Duration::from_secs(15);
/// The relays may not answer; the film can still be served nearby.
const ONLINE_WAIT: Duration = Duration::from_secs(10);
/// Time for goodbyes when either side ends.
pub(crate) const CLOSE_WAIT: Duration = Duration::from_secs(1);

/// Either side's end of the connection.
pub(crate) async fn endpoint(reach: &Reach) -> anyhow::Result<Endpoint> {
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
            Endpoint::builder(presets::Minimal).relay_mode(RelayMode::Custom(RelayMap::from(relay)))
        }
    };
    Ok(builder.transport_config(transport).bind().await?)
}

/// A film being served. Dropping it ends that, and its ticket with it.
pub struct Server {
    ticket: Ticket,
    anywhere: bool,
    readers: Arc<AtomicUsize>,
    router: Router,
    runtime: Option<Runtime>,
    /// Let go of last and here: a torrent engine cannot end on a thread of
    /// the runtime, whose tasks hold on to the film too.
    _film: Arc<dyn Film>,
}

/// Serve a film to whoever has the ticket.
pub fn serve(film: Arc<dyn Film>, reach: Reach) -> anyhow::Result<Server> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_name("torflix-serve")
        .build()?;
    let secret = rand::random();
    let readers = Arc::new(AtomicUsize::new(0));
    let handler = Handler {
        film: film.clone(),
        secret,
        readers: readers.clone(),
    };
    let (router, addr, anywhere) = runtime.block_on(async {
        let endpoint = endpoint(&reach)
            .await
            .context("cannot open a network socket")?;
        // A relay that is not there, or refuses the token, does not answer.
        let anywhere = reach != Reach::Nearby
            && tokio::time::timeout(ONLINE_WAIT, endpoint.online())
                .await
                .is_ok();
        let addr = endpoint.addr();
        let router = Router::builder(endpoint).accept(ALPN, handler).spawn();
        anyhow::Ok((router, addr, anywhere))
    })?;
    Ok(Server {
        ticket: Ticket {
            addr,
            secret,
            reach,
        },
        anywhere,
        readers,
        router,
        runtime: Some(runtime),
        _film: film,
    })
}

impl Server {
    pub fn ticket(&self) -> &Ticket {
        &self.ticket
    }

    /// Whether the film is reachable from outside the local network.
    pub fn is_anywhere(&self) -> bool {
        self.anywhere
    }

    /// How many readers the film has now.
    pub fn readers(&self) -> usize {
        self.readers.load(Ordering::Relaxed)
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
    }
}

#[derive(Clone)]
struct Handler {
    film: Arc<dyn Film>,
    secret: [u8; 16],
    readers: Arc<AtomicUsize>,
}

impl std::fmt::Debug for Handler {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Handler")
    }
}

impl ProtocolHandler for Handler {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        // Ends with the connection, and the answers with their streams.
        while let Ok((send, recv)) = connection.accept_bi().await {
            let (handler, connection) = (self.clone(), connection.clone());
            tokio::spawn(async move {
                // The phone went away or asked for another place.
                let _ = handler.answer(&connection, send, recv).await;
            });
        }
        Ok(())
    }
}

impl Handler {
    async fn answer(
        &self,
        connection: &Connection,
        mut send: SendStream,
        mut recv: RecvStream,
    ) -> anyhow::Result<()> {
        let ask: Ask = wire::receive(&mut recv).await?;
        if !same(&ask.secret, &self.secret) {
            connection.close(NOT_ALLOWED.into(), b"wrong secret");
            return Ok(());
        }
        let film = self.film.clone();
        match ask.what {
            What::Film => {
                let reply = Reply::Film {
                    name: film.name().to_owned(),
                    size: film.size(),
                };
                wire::send(&mut send, &reply).await?;
            }
            What::Figures { starving } => {
                let figures = spawn_blocking(move || film.figures(starving)).await?;
                wire::send(&mut send, &Reply::Figures(figures)).await?;
            }
            What::Read { offset, main } => {
                let _counted = Counted::new(&self.readers);
                return stream_film(film, offset, main, send).await;
            }
        }
        send.finish()?;
        Ok(())
    }
}

/// Every byte is compared, so that the time taken tells nothing.
fn same(a: &[u8; 16], b: &[u8; 16]) -> bool {
    a.iter().zip(b).fold(0, |all, (a, b)| all | (a ^ b)) == 0
}

struct Counted(Arc<AtomicUsize>);

impl Counted {
    fn new(count: &Arc<AtomicUsize>) -> Self {
        count.fetch_add(1, Ordering::Relaxed);
        Self(count.clone())
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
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
    film: Arc<dyn Film>,
    offset: u64,
    main: bool,
    mut send: SendStream,
) -> anyhow::Result<()> {
    let opened = spawn_blocking(move || {
        let mut cursor = film.open(main)?;
        cursor.seek(SeekFrom::Start(offset))?;
        anyhow::Ok(cursor)
    })
    .await?;
    let mut cursor = match opened {
        Ok(cursor) => cursor,
        Err(error) => {
            wire::send(&mut send, &Reply::Failed(format!("{error:#}"))).await?;
            send.finish()?;
            return Ok(());
        }
    };
    let _stop = Stop(cursor.halt());
    wire::send(&mut send, &Reply::Bytes).await?;

    let (chunks, mut ready) = mpsc::channel(CHUNKS);
    spawn_blocking(move || {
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
