//! Local state in SQLite. One worker thread owns the connection and runs each
//! request in its own transaction, so the interface never waits on disk and
//! there is exactly one writer.

mod migrate;
mod repo;

use std::path::Path;
use std::sync::mpsc;
use std::thread;

use anyhow::{Context, Result, anyhow};
use rusqlite::Connection;

pub use migrate::SCHEMA_VERSION;
pub use repo::{Applied, Repo, now_ms};

pub struct Db {
    conn: Connection,
}

fn configure(conn: &Connection) -> Result<()> {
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
        Ok(Self { conn })
    }

    pub fn open_in_memory() -> Result<Self> {
        let mut conn = Connection::open_in_memory()?;
        configure(&conn)?;
        migrate::run(&mut conn, None)?;
        Ok(Self { conn })
    }

    /// Run `f` in one transaction. An error rolls everything back.
    pub fn transaction<T>(&mut self, f: impl FnOnce(&Repo) -> Result<T>) -> Result<T> {
        let tx = self.conn.transaction()?;
        let value = f(&Repo::new(&tx))?;
        tx.commit()?;
        Ok(value)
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

/// A handle to the database worker. Clones share the worker.
#[derive(Clone)]
pub struct Store {
    send: mpsc::Sender<Message>,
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
        Self { send }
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
        let _ = self.send.send(Message::Job(job));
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
        self.submit(f).recv_blocking().map_err(|_| closed())?
    }

    /// Finish queued work, checkpoint the log and close the database. Later
    /// requests fail.
    pub fn close(&self) -> impl Future<Output = ()> + use<> {
        let (done, wait) = async_channel::bounded(1);
        let _ = self.send.send(Message::Close(done));
        async move {
            let _ = wait.recv().await;
        }
    }

    pub fn close_blocking(&self) {
        let (done, wait) = async_channel::bounded(1);
        let _ = self.send.send(Message::Close(done));
        let _ = wait.recv_blocking();
    }
}
