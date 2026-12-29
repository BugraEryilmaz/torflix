//! Local state in SQLite. One worker thread owns the connection and runs each
//! request in its own transaction, so the interface never waits on disk and
//! there is exactly one writer.

mod cache;
mod catalog;
mod elsewhere;
mod follow;
mod home;
mod marks;
mod migrate;
mod offline;
mod picks;
mod renumber;
mod repo;
mod sync;

use std::path::Path;
use std::sync::{Arc, Mutex, mpsc};
use std::thread;

use anyhow::{Context, Result, anyhow};
use rusqlite::Connection;

pub use catalog::{CatalogId, CatalogImported, CatalogLink, NewSource, SavedCatalog, SavedSource};
pub use follow::{Find, Follow, Notification, PlanState, PrefetchPlan, QueuedJob};
pub use home::{Feedback, POPULAR, Suggested, TitleRef, seed_key, seed_name};
pub use marks::{Mark, Unrated, What};
pub use migrate::SCHEMA_VERSION;
pub use offline::{
    Download, DownloadFile, PARTIAL, Released, SubtitleMatch, WantedDownload, WorkContext,
};
pub use picks::{Because, Card, Comparison, MarkCount, Picked, Shown, Side, Vote};
pub use repo::{Applied, Imported, NewTorrent, Repo, now_ms};
pub use sync::{Conflict, Pending, Preview, SyncLink};

pub struct Db {
    conn: Connection,
    /// Titles read before, until one is saved anew.
    catalogs: cache::Catalogs,
    history: cache::LastHistory,
    /// Another number once something but this connection wrote.
    version: i64,
}

/// More than the statements Torflix has: each is prepared once.
const STATEMENTS: usize = 512;

fn configure(conn: &Connection) -> Result<()> {
    conn.set_prepared_statement_cache_capacity(STATEMENTS);
    conn.pragma_update(None, "foreign_keys", true)?;
    conn.pragma_update(None, "busy_timeout", 5000)?;
    // WAL keeps a crash from corrupting committed transactions. NORMAL can
    // lose the last commits on power loss, never the database.
    conn.pragma_update_and_check(None, "journal_mode", "WAL", |_| Ok(()))?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    Ok(())
}

impl Db {
    /// Open or create the database, backing it up before any migration of
    /// existing data.
    pub fn open(path: &Path) -> Result<Self> {
        let mut conn = Connection::open(path).context("Cannot open the Torflix database")?;
        configure(&conn)?;
        migrate::run(&mut conn, Some(path))?;
        Ok(Self::of(conn))
    }

    pub fn open_in_memory() -> Result<Self> {
        let mut conn = Connection::open_in_memory()?;
        configure(&conn)?;
        migrate::run(&mut conn, None)?;
        Ok(Self::of(conn))
    }

    fn of(conn: Connection) -> Self {
        Self {
            conn,
            catalogs: Default::default(),
            history: Default::default(),
            version: 0,
        }
    }

    /// Run `f` in one transaction. An error rolls everything back.
    pub fn transaction<T>(&mut self, f: impl FnOnce(&Repo) -> Result<T>) -> Result<T> {
        // Torflix writes through this connection alone, but nothing keeps
        // another program from the file. Asked before the transaction: one
        // that read already does not wait for another program's write.
        let version = self
            .conn
            .prepare_cached("PRAGMA data_version")?
            .query_row([], |r| r.get(0))?;
        if std::mem::replace(&mut self.version, version) != version {
            (self.catalogs, self.history) = Default::default();
        }
        self.history.begin(self.conn.total_changes());
        let tx = self.conn.transaction()?;
        let done = f(&Repo::new(&tx, &self.catalogs, &self.history)).and_then(|value| {
            tx.commit()?;
            Ok(value)
        });
        self.catalogs.settle();
        done
    }

    fn close(self) {
        let _ = self
            .conn
            .execute_batch("PRAGMA optimize; PRAGMA wal_checkpoint(TRUNCATE);");
        if let Err((_, error)) = self.conn.close() {
            log::warn!("Closing the database failed: {error}");
        }
    }
}

type Job = Box<dyn FnOnce(&mut Db) + Send>;

/// The result of a queued request.
pub struct Reply<T>(async_channel::Receiver<Result<T>>);

impl<T> Reply<T> {
    /// Block the calling thread until the result is there. Only for startup
    /// and tests.
    pub fn wait(self) -> Result<T> {
        self.0.recv_blocking().map_err(|_| closed())?
    }
}

impl<T: Send + 'static> std::future::IntoFuture for Reply<T> {
    type Output = Result<T>;
    type IntoFuture = std::pin::Pin<Box<dyn Future<Output = Result<T>> + Send>>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(async move { self.0.recv().await.map_err(|_| closed())? })
    }
}

enum Message {
    Job(Job),
    Close(async_channel::Sender<()>),
}

#[derive(Clone)]
enum Inner {
    Worker(mpsc::Sender<Message>),
    /// Runs each request on the calling thread before returning, so replies
    /// are ready at once. For deterministic interface tests.
    Inline(Arc<Mutex<Option<Db>>>),
}

/// A handle to the database worker. Clones share the worker.
#[derive(Clone)]
pub struct Store {
    inner: Inner,
}

fn closed() -> anyhow::Error {
    anyhow!("The database is closed")
}

impl Store {
    pub fn spawn(db: Db) -> Self {
        let (send, receive) = mpsc::channel();
        thread::Builder::new()
            .name("torflix-store".into())
            .spawn(move || {
                let mut db = Some(db);
                for message in receive {
                    match message {
                        Message::Job(job) => {
                            // After close, dropping the job closes its reply.
                            if let Some(db) = &mut db {
                                job(db);
                            }
                        }
                        Message::Close(done) => {
                            if let Some(db) = db.take() {
                                db.close();
                            }
                            let _ = done.try_send(());
                        }
                    }
                }
            })
            .expect("spawn the database worker");
        Self {
            inner: Inner::Worker(send),
        }
    }

    /// A store that runs requests on the caller's thread. Only for tests.
    pub fn inline(db: Db) -> Self {
        Self {
            inner: Inner::Inline(Arc::new(Mutex::new(Some(db)))),
        }
    }

    fn send(&self, message: Message) {
        match &self.inner {
            Inner::Worker(send) => {
                let _ = send.send(message);
            }
            Inner::Inline(db) => {
                let mut db = db.lock().unwrap_or_else(|e| e.into_inner());
                match message {
                    Message::Job(job) => {
                        if let Some(db) = db.as_mut() {
                            job(db);
                        }
                    }
                    Message::Close(done) => {
                        if let Some(db) = db.take() {
                            db.close();
                        }
                        let _ = done.try_send(());
                    }
                }
            }
        }
    }

    fn submit<T: Send + 'static>(
        &self,
        f: impl FnOnce(&Repo) -> Result<T> + Send + 'static,
    ) -> async_channel::Receiver<Result<T>> {
        let (reply, result) = async_channel::bounded(1);
        let job: Job = Box::new(move |db| {
            let _ = reply.try_send(db.transaction(f));
        });
        // A closed worker drops the reply sender, which the caller reports.
        self.send(Message::Job(job));
        result
    }

    /// Queue `f` to run in a transaction on the worker. Requests run in the
    /// order they are made. Await the reply for the result.
    pub fn run<T: Send + 'static>(
        &self,
        f: impl FnOnce(&Repo) -> Result<T> + Send + 'static,
    ) -> Reply<T> {
        Reply(self.submit(f))
    }

    /// As `run`, blocking the calling thread. Only for startup and tests.
    pub fn run_blocking<T: Send + 'static>(
        &self,
        f: impl FnOnce(&Repo) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        self.run(f).wait()
    }

    /// Finish queued work, checkpoint the log and close the database. Later
    /// requests fail.
    pub fn close(&self) -> impl Future<Output = ()> + use<> {
        let (done, wait) = async_channel::bounded(1);
        self.send(Message::Close(done));
        async move {
            let _ = wait.recv().await;
        }
    }

    pub fn close_blocking(&self) {
        let (done, wait) = async_channel::bounded(1);
        self.send(Message::Close(done));
        let _ = wait.recv_blocking();
    }
}
