//! The optional watch-sync service: one small process with its own SQLite
//! database. Each viewer profile has a private space. A device makes one, and
//! others join it by redeeming a single-use invitation. They then send their
//! watch changes and read the space's records. The service never sees titles, files,
//! sources or settings.
//!
//! Every request names the protocol version. The caller's space comes from
//! its credential, never from the request. Credentials and invitation codes
//! are stored only as SHA-256 digests. Logs name the route and status, never
//! headers, bodies or work keys.

use std::collections::HashMap;
use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use axum::extract::{
    ConnectInfo, DefaultBodyLimit, MatchedPath, Path as UrlPath, Query, Request, State,
};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use sha2::{Digest, Sha256};
use torflix_sync_protocol as protocol;
use torflix_sync_protocol::{
    Change, Changes, DeleteSpace, Device, Invitation, Mark, Marks, NewSpace, OpResult, Outcome,
    Pair, Paired, Record, Results, Setting, Settings, State as SpaceState,
};

const MIGRATIONS: &[&str] = &[
    include_str!("../migrations/0001_initial.sql"),
    include_str!("../migrations/0002_marks.sql"),
    include_str!("../migrations/0003_open_spaces.sql"),
    include_str!("../migrations/0004_settings.sql"),
];

/// How long an invitation from another device stays valid.
pub const INVITATION_MS: i64 = 60 * 60 * 1000;
/// How long an invitation from the operator stays valid.
pub const OPERATOR_INVITATION_MS: i64 = 24 * 60 * 60 * 1000;
/// How long a receipt answers a repeated operation.
pub const RECEIPT_MS: i64 = 30 * 24 * 60 * 60 * 1000;
/// The most receipts a space keeps. A device waits for the answer to one
/// batch before it sends the next, so only the latest are ever asked for.
pub const RECEIPTS: i64 = 5000;

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

/// Open or create the service database.
pub fn open(path: &Path) -> Result<Connection> {
    let mut conn =
        Connection::open(path).with_context(|| format!("Cannot open {}", path.display()))?;
    conn.pragma_update(None, "foreign_keys", true)?;
    conn.pragma_update(None, "busy_timeout", 5000)?;
    conn.pragma_update_and_check(None, "journal_mode", "WAL", |_| Ok(()))?;
    conn.pragma_update(None, "synchronous", "FULL")?;
    migrate(&mut conn)?;
    Ok(conn)
}

fn migrate(conn: &mut Connection) -> Result<()> {
    let version: usize = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if version > MIGRATIONS.len() {
        return Err(anyhow!(
            "The database is from a newer torflix-sync (schema {version})"
        ));
    }
    for (i, sql) in MIGRATIONS.iter().enumerate().skip(version) {
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", i + 1)?;
        tx.commit()?;
    }
    Ok(())
}

fn random_bytes<const N: usize>() -> [u8; N] {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).expect("the system's random source");
    bytes
}

fn digest(secret: &str) -> Vec<u8> {
    Sha256::digest(secret.as_bytes()).to_vec()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A code people can read aloud: no 0, O, 1, I or L.
fn invitation_code() -> String {
    const LETTERS: &[u8] = b"ABCDEFGHJKMNPQRSTUVWXYZ23456789";
    let bytes = random_bytes::<12>();
    let mut code = String::new();
    for (i, b) in bytes.iter().enumerate() {
        if i > 0 && i % 4 == 0 {
            code.push('-');
        }
        code.push(LETTERS[*b as usize % LETTERS.len()] as char);
    }
    code
}

/// Codes are compared without dashes, spaces or case.
fn normalize_code(code: &str) -> String {
    code.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

fn invite_in(tx: &Transaction, space: i64, valid_ms: i64) -> Result<Invitation> {
    let code = invitation_code();
    let expires_ms = now_ms() + valid_ms;
    // One that is over is refused like one that never was.
    tx.execute(
        "DELETE FROM invitations WHERE used_ms IS NOT NULL OR expires_ms <= ?1",
        [now_ms()],
    )?;
    tx.execute(
        "INSERT INTO invitations (code_hash, space_id, expires_ms) VALUES (?1, ?2, ?3)",
        params![digest(&normalize_code(&code)), space, expires_ms],
    )?;
    Ok(Invitation { code, expires_ms })
}

/// Operator: make a space and its first invitation.
pub fn create_space(conn: &mut Connection, name: &str) -> Result<(String, Invitation)> {
    let tx = conn.transaction()?;
    let public = hex(&random_bytes::<8>());
    tx.execute(
        "INSERT INTO spaces (public_id, name, created_ms) VALUES (?1, ?2, ?3)",
        params![public, name, now_ms()],
    )?;
    let invitation = invite_in(&tx, tx.last_insert_rowid(), OPERATOR_INVITATION_MS)?;
    tx.commit()?;
    Ok((public, invitation))
}

/// Operator: another invitation to an existing space.
pub fn invite(conn: &mut Connection, space: &str) -> Result<Invitation> {
    let tx = conn.transaction()?;
    let id: i64 = tx
        .query_row("SELECT id FROM spaces WHERE public_id = ?1", [space], |r| {
            r.get(0)
        })
        .optional()?
        .ok_or_else(|| anyhow!("No space {space}"))?;
    let invitation = invite_in(&tx, id, OPERATOR_INVITATION_MS)?;
    tx.commit()?;
    Ok(invitation)
}

/// A space, as the operator sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpaceInfo {
    pub id: String,
    pub name: String,
    pub devices: u64,
    /// Records and marks.
    pub records: u64,
    /// When one of its devices was last heard from.
    pub last_seen_ms: Option<i64>,
}

/// Operator: every space.
pub fn spaces(conn: &Connection) -> Result<Vec<SpaceInfo>> {
    let mut query = conn.prepare(
        "SELECT s.public_id, s.name,
                (SELECT count(*) FROM devices d WHERE d.space_id = s.id),
                (SELECT count(*) FROM records r WHERE r.space_id = s.id)
                    + (SELECT count(*) FROM marks m WHERE m.space_id = s.id),
                (SELECT max(last_seen_ms) FROM devices d WHERE d.space_id = s.id)
         FROM spaces s ORDER BY s.id",
    )?;
    let rows = query.query_map([], |r| {
        Ok(SpaceInfo {
            id: r.get(0)?,
            name: r.get(1)?,
            devices: r.get(2)?,
            records: r.get(3)?,
            last_seen_ms: r.get(4)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Operator: delete a space nobody uses any more, to make room.
pub fn remove_space(conn: &Connection, space: &str) -> Result<()> {
    match conn.execute("DELETE FROM spaces WHERE public_id = ?1", [space])? {
        0 => Err(anyhow!("No space {space}")),
        _ => Ok(()),
    }
}

/// Operator: a consistent copy of the database, taken while it runs. It
/// leaves the receipts out: they are most of the file, and without one a
/// repeated change is answered with the current record.
pub fn backup(conn: &Connection, to: &Path) -> Result<()> {
    if to.exists() {
        return Err(anyhow!("{} already exists", to.display()));
    }
    let mut copy = Connection::open(to)?;
    rusqlite::backup::Backup::new(conn, &mut copy)?.run_to_completion(
        256,
        Duration::from_millis(10),
        None,
    )?;
    // One file, with nothing beside it.
    copy.pragma_update_and_check(None, "journal_mode", "DELETE", |_| Ok(()))?;
    copy.execute_batch("DELETE FROM receipts; VACUUM;")?;
    Ok(())
}

/// What the service lets callers do.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Pairing attempts a minute, across all callers.
    pub pairs: u32,
    /// Requests a minute per device.
    pub requests: u32,
    /// Spaces in all. Devices make no more once there are this many.
    pub spaces: u64,
    /// Spaces made from one network address.
    pub spaces_per_address: u64,
    /// Attempts an hour to make a space, from one network address.
    pub starts: u32,
    /// Records and marks in a space.
    pub records: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            pairs: 20,
            requests: 120,
            spaces: 50,
            spaces_per_address: 10,
            starts: 5,
            records: 200_000,
        }
    }
}

#[derive(Default)]
struct Window {
    started: Option<Instant>,
    count: u32,
}

const MINUTE: Duration = Duration::from_secs(60);
const HOUR: Duration = Duration::from_secs(60 * 60);

impl Window {
    fn over(&self, period: Duration) -> bool {
        self.started.is_none_or(|s| s.elapsed() >= period)
    }

    /// Count one request. False once the period's allowance is spent.
    fn admit(&mut self, limit: u32, period: Duration) -> bool {
        let now = Instant::now();
        if self.over(period) {
            self.started = Some(now);
            self.count = 0;
        }
        self.count += 1;
        self.count <= limit
    }
}

pub struct Service {
    db: Mutex<Connection>,
    limits: Limits,
    pairs: Mutex<Window>,
    requests: Mutex<HashMap<i64, Window>>,
    /// Spaces asked for, by network address.
    starts: Mutex<HashMap<String, Window>>,
}

impl Service {
    pub fn new(conn: Connection, limits: Limits) -> Arc<Self> {
        Arc::new(Self {
            db: Mutex::new(conn),
            limits,
            pairs: Mutex::new(Window::default()),
            requests: Mutex::new(HashMap::new()),
            starts: Mutex::new(HashMap::new()),
        })
    }

    fn db(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.db.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// An error answer: a status and a short message.
struct Failure(StatusCode, &'static str);

impl IntoResponse for Failure {
    fn into_response(self) -> Response {
        (
            self.0,
            Json(protocol::Error {
                error: self.1.into(),
            }),
        )
            .into_response()
    }
}

impl From<anyhow::Error> for Failure {
    fn from(error: anyhow::Error) -> Self {
        eprintln!("internal error: {error:#}");
        Failure(StatusCode::INTERNAL_SERVER_ERROR, "internal error")
    }
}

impl From<rusqlite::Error> for Failure {
    fn from(error: rusqlite::Error) -> Self {
        anyhow::Error::from(error).into()
    }
}

/// The authenticated caller.
struct Caller {
    device: i64,
    space: i64,
}

fn authenticate(service: &Service, headers: &HeaderMap) -> Result<Caller, Failure> {
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .ok_or(Failure(StatusCode::UNAUTHORIZED, "credential required"))?;
    let db = service.db();
    let caller = db
        .query_row(
            "SELECT id, space_id FROM devices WHERE token_hash = ?1",
            [digest(token)],
            |r| {
                Ok(Caller {
                    device: r.get(0)?,
                    space: r.get(1)?,
                })
            },
        )
        .optional()?
        .ok_or(Failure(
            StatusCode::UNAUTHORIZED,
            "credential revoked or unknown",
        ))?;
    db.execute(
        "UPDATE devices SET last_seen_ms = ?2 WHERE id = ?1",
        params![caller.device, now_ms()],
    )?;
    drop(db);
    let admitted = service
        .requests
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(caller.device)
        .or_default()
        .admit(service.limits.requests, MINUTE);
    if !admitted {
        return Err(Failure(StatusCode::TOO_MANY_REQUESTS, "too many requests"));
    }
    Ok(caller)
}

/// The network a caller is in. The service listens behind a proxy on this
/// computer, which names the caller in `X-Forwarded-For`: the last address
/// there that is not this computer's, since a caller can put others before
/// it. A header from anywhere else is not believed. An IPv6 network counts
/// as one address, by its first 64 bits.
fn caller_address(peer: IpAddr, headers: &HeaderMap) -> String {
    let forwarded = || {
        let mut named = headers
            .get_all("x-forwarded-for")
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(','))
            .filter_map(|a| a.trim().parse::<IpAddr>().ok())
            .map(|a| a.to_canonical());
        // Cloudflare's own header, if the proxy put itself in the other.
        let direct = headers
            .get("cf-connecting-ip")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse::<IpAddr>().ok())
            .map(|a| a.to_canonical());
        named.rfind(|a| !a.is_loopback()).or(direct)
    };
    let peer = peer.to_canonical();
    let address = match peer.is_loopback() {
        true => forwarded().unwrap_or(peer),
        false => peer,
    };
    match address {
        IpAddr::V4(address) => address.to_string(),
        IpAddr::V6(address) => {
            let s = address.segments();
            format!("{:x}:{:x}:{:x}:{:x}::/64", s[0], s[1], s[2], s[3])
        }
    }
}

fn device_name(name: &str) -> Result<&str, Failure> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > protocol::MAX_NAME {
        return Err(Failure(
            StatusCode::BAD_REQUEST,
            "device name must be 1 to 40 characters",
        ));
    }
    Ok(name)
}

/// Add a device to a space, with a new credential.
fn add_device(tx: &Transaction, space: i64, public: String, name: &str) -> Result<Paired> {
    let credential = hex(&random_bytes::<32>());
    tx.execute(
        "INSERT INTO devices (space_id, name, token_hash, paired_ms) VALUES (?1, ?2, ?3, ?4)",
        params![space, name, digest(&credential), now_ms()],
    )?;
    Ok(Paired {
        space: public,
        device: tx.last_insert_rowid() as u64,
        credential,
    })
}

/// Delete spaces that nobody can reach: no device is in them and no
/// invitation to them can still be redeemed.
fn clear_abandoned(tx: &Transaction) -> Result<()> {
    tx.execute(
        "DELETE FROM spaces WHERE id NOT IN (SELECT space_id FROM devices)
           AND id NOT IN (SELECT space_id FROM invitations
                          WHERE used_ms IS NULL AND expires_ms > ?1)",
        [now_ms()],
    )?;
    Ok(())
}

/// A device turns sync on: a new space, with the device in it.
async fn new_space(
    State(service): State<Arc<Service>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(asked): Json<NewSpace>,
) -> Result<Json<Paired>, Failure> {
    let name = device_name(&asked.device)?;
    let address = caller_address(peer.ip(), &headers);
    let admitted = {
        let mut starts = service.starts.lock().unwrap_or_else(|e| e.into_inner());
        starts.retain(|_, window| !window.over(HOUR));
        starts
            .entry(address.clone())
            .or_default()
            .admit(service.limits.starts, HOUR)
    };
    let mut db = service.db();
    let tx = db.transaction()?;
    clear_abandoned(&tx)?;
    let (all, from_here): (u64, u64) = tx.query_row(
        "SELECT count(*), count(*) FILTER (WHERE created_from = ?1) FROM spaces",
        [&address],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    // Said first: waiting does not help against it.
    if all >= service.limits.spaces {
        return Err(Failure(
            StatusCode::INSUFFICIENT_STORAGE,
            "no room for another space",
        ));
    }
    if from_here >= service.limits.spaces_per_address {
        return Err(Failure(
            StatusCode::FORBIDDEN,
            "too many spaces from this network",
        ));
    }
    if !admitted {
        return Err(Failure(
            StatusCode::TOO_MANY_REQUESTS,
            "too many new spaces from this network",
        ));
    }
    let public = hex(&random_bytes::<8>());
    tx.execute(
        "INSERT INTO spaces (public_id, name, created_ms, created_from) VALUES (?1, ?2, ?3, ?4)",
        params![public, name, now_ms(), address],
    )?;
    let paired = add_device(&tx, tx.last_insert_rowid(), public, name)?;
    tx.commit()?;
    Ok(Json(paired))
}

async fn pair(
    State(service): State<Arc<Service>>,
    Json(pair): Json<Pair>,
) -> Result<Json<Paired>, Failure> {
    let admitted = service
        .pairs
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .admit(service.limits.pairs, MINUTE);
    if !admitted {
        return Err(Failure(
            StatusCode::TOO_MANY_REQUESTS,
            "too many pairing attempts",
        ));
    }
    let name = device_name(&pair.device)?;
    let mut db = service.db();
    let tx = db.transaction()?;
    let now = now_ms();
    let space: Option<(i64, String)> = tx
        .query_row(
            "SELECT i.space_id, s.public_id FROM invitations i JOIN spaces s ON s.id = i.space_id
             WHERE i.code_hash = ?1 AND i.used_ms IS NULL AND i.expires_ms > ?2",
            params![digest(&normalize_code(&pair.invitation)), now],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((space, public)) = space else {
        return Err(Failure(
            StatusCode::FORBIDDEN,
            "invitation invalid, used or expired",
        ));
    };
    tx.execute(
        "UPDATE invitations SET used_ms = ?2 WHERE code_hash = ?1",
        params![digest(&normalize_code(&pair.invitation)), now],
    )?;
    let paired = add_device(&tx, space, public, name)?;
    tx.commit()?;
    Ok(Json(paired))
}

fn record_from(r: &rusqlite::Row) -> rusqlite::Result<Record> {
    Ok(Record {
        key: r.get(0)?,
        revision: r.get::<_, i64>(1)? as u64,
        generation: r.get::<_, i64>(2)? as u64,
        position_ms: r.get::<_, i64>(3)? as u64,
        duration_ms: r.get::<_, Option<i64>>(4)?.map(|d| d as u64),
        watched: r.get(5)?,
        activity_ms: r.get(6)?,
    })
}

const RECORD: &str =
    "SELECT key, revision, generation, position_ms, duration_ms, watched, activity_ms
                      FROM records";

fn etag(revision: u64) -> String {
    format!("\"{revision}\"")
}

async fn state(
    State(service): State<Arc<Service>>,
    headers: HeaderMap,
) -> Result<Response, Failure> {
    let caller = authenticate(&service, &headers)?;
    let db = service.db();
    let revision: i64 = db.query_row(
        "SELECT revision FROM spaces WHERE id = ?1",
        [caller.space],
        |r| r.get(0),
    )?;
    let tag = etag(revision as u64);
    if headers
        .get(header::IF_NONE_MATCH)
        .is_some_and(|v| v.as_bytes() == tag.as_bytes())
    {
        return Ok((StatusCode::NOT_MODIFIED, [(header::ETAG, tag)]).into_response());
    }
    let mut query = db.prepare_cached(&format!("{RECORD} WHERE space_id = ?1 ORDER BY key"))?;
    let records = query
        .query_map([caller.space], record_from)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let state = SpaceState {
        revision: revision as u64,
        records,
    };
    Ok(([(header::ETAG, tag)], Json(state)).into_response())
}

/// How many records and marks a space has.
fn kept(tx: &Transaction, space: i64) -> rusqlite::Result<u64> {
    tx.query_row(
        "SELECT (SELECT count(*) FROM records WHERE space_id = ?1)
              + (SELECT count(*) FROM marks WHERE space_id = ?1)",
        [space],
        |r| r.get(0),
    )
}

/// Apply one change. `room` is how many new records still fit.
fn apply_one(tx: &Transaction, space: i64, change: &Change, room: &mut u64) -> Result<Outcome> {
    if let Some(saved) = tx
        .query_row(
            "SELECT result FROM receipts WHERE space_id = ?1 AND op = ?2",
            params![space, change.op],
            |r| r.get::<_, String>(0),
        )
        .optional()?
    {
        return Ok(serde_json::from_str(&saved)?);
    }
    let outcome = match change.invalid() {
        // Answered the same each time without a receipt, which would keep
        // an operation ID of any length.
        Some(reason) => {
            return Ok(Outcome::Invalid {
                reason: reason.into(),
            });
        }
        None => {
            let current = tx
                .query_row(
                    &format!("{RECORD} WHERE space_id = ?1 AND key = ?2"),
                    params![space, change.key],
                    record_from,
                )
                .optional()?;
            if current.is_none() && *room == 0 {
                return Ok(Outcome::Invalid {
                    reason: protocol::FULL.into(),
                });
            }
            let revision: i64 =
                tx.query_row("SELECT revision FROM spaces WHERE id = ?1", [space], |r| {
                    r.get(0)
                })?;
            match protocol::apply(current.as_ref(), change, revision as u64 + 1) {
                Some(record) => {
                    if current.is_none() {
                        *room -= 1;
                    }
                    tx.execute(
                        "UPDATE spaces SET revision = ?2 WHERE id = ?1",
                        params![space, record.revision as i64],
                    )?;
                    tx.execute(
                        "INSERT INTO records (space_id, key, revision, generation, position_ms,
                                              duration_ms, watched, activity_ms)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                         ON CONFLICT (space_id, key) DO UPDATE SET
                             revision = excluded.revision, generation = excluded.generation,
                             position_ms = excluded.position_ms,
                             duration_ms = excluded.duration_ms, watched = excluded.watched,
                             activity_ms = excluded.activity_ms",
                        params![
                            space,
                            record.key,
                            record.revision as i64,
                            record.generation as i64,
                            record.position_ms as i64,
                            record.duration_ms.map(|d| d as i64),
                            record.watched,
                            record.activity_ms
                        ],
                    )?;
                    Outcome::Applied { record }
                }
                None => match current {
                    Some(record) => Outcome::Stale { record },
                    None => Outcome::Invalid {
                        reason: "nothing to apply it to".into(),
                    },
                },
            }
        }
    };
    tx.execute(
        "INSERT INTO receipts (space_id, op, result, at_ms) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT DO NOTHING",
        params![space, change.op, serde_json::to_string(&outcome)?, now_ms()],
    )?;
    Ok(outcome)
}

async fn changes(
    State(service): State<Arc<Service>>,
    headers: HeaderMap,
    Json(batch): Json<Changes>,
) -> Result<Json<Results>, Failure> {
    let caller = authenticate(&service, &headers)?;
    if batch.changes.len() > protocol::MAX_CHANGES {
        return Err(Failure(StatusCode::PAYLOAD_TOO_LARGE, "too many changes"));
    }
    let mut db = service.db();
    let tx = db.transaction()?;
    tx.execute(
        "DELETE FROM receipts WHERE space_id = ?1 AND at_ms < max(?2, ifnull(
             (SELECT at_ms FROM receipts WHERE space_id = ?1
              ORDER BY at_ms DESC LIMIT 1 OFFSET ?3), 0))",
        params![caller.space, now_ms() - RECEIPT_MS, RECEIPTS],
    )?;
    let mut room = service
        .limits
        .records
        .saturating_sub(kept(&tx, caller.space)?);
    let mut results = Vec::with_capacity(batch.changes.len());
    for change in &batch.changes {
        results.push(OpResult {
            op: change.op.clone(),
            outcome: apply_one(&tx, caller.space, change, &mut room)?,
        });
    }
    let revision: i64 = tx.query_row(
        "SELECT revision FROM spaces WHERE id = ?1",
        [caller.space],
        |r| r.get(0),
    )?;
    tx.commit()?;
    Ok(Json(Results {
        results,
        revision: revision as u64,
    }))
}

fn marks_revision(db: &Connection, space: i64) -> rusqlite::Result<u64> {
    db.query_row(
        "SELECT marks_revision FROM spaces WHERE id = ?1",
        [space],
        |r| r.get::<_, i64>(0),
    )
    .map(|r| r as u64)
}

async fn marks(
    State(service): State<Arc<Service>>,
    headers: HeaderMap,
    Query(asked): Query<HashMap<String, u64>>,
) -> Result<Json<Marks>, Failure> {
    let caller = authenticate(&service, &headers)?;
    let after = asked.get("after").copied().unwrap_or(0);
    let db = service.db();
    let mut query = db.prepare_cached(
        "SELECT key, what, value, at_ms, changed_ms FROM marks
         WHERE space_id = ?1 AND revision > ?2 ORDER BY revision",
    )?;
    let marks = query
        .query_map(params![caller.space, after as i64], |r| {
            Ok(Mark {
                key: r.get(0)?,
                what: r.get(1)?,
                value: r.get(2)?,
                at_ms: r.get(3)?,
                changed_ms: r.get(4)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    let revision = marks_revision(&db, caller.space)?;
    Ok(Json(Marks {
        marks,
        revision,
        full: false,
    }))
}

async fn save_marks(
    State(service): State<Arc<Service>>,
    headers: HeaderMap,
    Json(sent): Json<Marks>,
) -> Result<Json<Marks>, Failure> {
    let caller = authenticate(&service, &headers)?;
    if sent.marks.len() > protocol::MAX_CHANGES {
        return Err(Failure(StatusCode::PAYLOAD_TOO_LARGE, "too many marks"));
    }
    if let Some(why) = sent.marks.iter().find_map(Mark::invalid) {
        return Err(Failure(StatusCode::BAD_REQUEST, why));
    }
    let mut db = service.db();
    let tx = db.transaction()?;
    let mut revision = marks_revision(&tx, caller.space)?;
    // Its time is kept as sent, even from a clock that runs ahead: the
    // device goes by it too, and what is set over it takes a later one.
    let mut room = service
        .limits
        .records
        .saturating_sub(kept(&tx, caller.space)?);
    let mut full = false;
    for mark in &sent.marks {
        let new: bool = tx.query_row(
            "SELECT NOT EXISTS (SELECT 1 FROM marks WHERE space_id = ?1 AND key = ?2 AND what = ?3)",
            params![caller.space, mark.key, mark.what],
            |r| r.get(0),
        )?;
        if new && room == 0 {
            full = true;
            continue;
        }
        room -= u64::from(new);
        revision += tx.execute(
            "INSERT INTO marks (space_id, key, what, value, at_ms, changed_ms, revision)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT (space_id, key, what) DO UPDATE SET value = excluded.value,
                 at_ms = excluded.at_ms, changed_ms = excluded.changed_ms,
                 revision = excluded.revision
             WHERE (excluded.changed_ms, excluded.value) > (changed_ms, value)",
            params![
                caller.space,
                mark.key,
                mark.what,
                mark.value,
                mark.at_ms,
                mark.changed_ms,
                revision as i64 + 1
            ],
        )? as u64;
    }
    tx.execute(
        "UPDATE spaces SET marks_revision = ?2 WHERE id = ?1",
        params![caller.space, revision as i64],
    )?;
    tx.commit()?;
    Ok(Json(Marks {
        marks: Vec::new(),
        revision,
        full,
    }))
}

/// Keep the settings sent that are newer than the space's, and answer with
/// all it has.
async fn settings(
    State(service): State<Arc<Service>>,
    headers: HeaderMap,
    Json(sent): Json<Settings>,
) -> Result<Json<Settings>, Failure> {
    let caller = authenticate(&service, &headers)?;
    if sent.settings.len() > protocol::MAX_SETTINGS {
        return Err(Failure(StatusCode::PAYLOAD_TOO_LARGE, "too many settings"));
    }
    if let Some(why) = sent.settings.iter().find_map(Setting::invalid) {
        return Err(Failure(StatusCode::BAD_REQUEST, why));
    }
    let mut db = service.db();
    let tx = db.transaction()?;
    for setting in &sent.settings {
        // One more than a space keeps is passed over.
        tx.execute(
            "INSERT INTO settings (space_id, name, value, changed_ms)
             SELECT ?1, ?2, ?3, ?4
             WHERE EXISTS (SELECT 1 FROM settings WHERE space_id = ?1 AND name = ?2)
                 OR (SELECT count(*) FROM settings WHERE space_id = ?1) < ?5
             ON CONFLICT (space_id, name) DO UPDATE SET value = excluded.value,
                 changed_ms = excluded.changed_ms
             WHERE excluded.changed_ms > changed_ms",
            params![
                caller.space,
                setting.name,
                setting.value,
                setting.changed_ms,
                protocol::MAX_SETTINGS as i64
            ],
        )?;
    }
    let settings = tx
        .prepare_cached(
            "SELECT name, value, changed_ms FROM settings WHERE space_id = ?1 ORDER BY name",
        )?
        .query_map([caller.space], |r| {
            Ok(Setting {
                name: r.get(0)?,
                value: r.get(1)?,
                changed_ms: r.get(2)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    tx.commit()?;
    Ok(Json(Settings { settings }))
}

async fn invitations(
    State(service): State<Arc<Service>>,
    headers: HeaderMap,
) -> Result<Json<Invitation>, Failure> {
    let caller = authenticate(&service, &headers)?;
    let mut db = service.db();
    let tx = db.transaction()?;
    let invitation = invite_in(&tx, caller.space, INVITATION_MS)?;
    tx.commit()?;
    Ok(Json(invitation))
}

async fn devices(
    State(service): State<Arc<Service>>,
    headers: HeaderMap,
) -> Result<Json<Vec<Device>>, Failure> {
    let caller = authenticate(&service, &headers)?;
    let db = service.db();
    let mut query = db.prepare_cached(
        "SELECT id, name, paired_ms, last_seen_ms FROM devices WHERE space_id = ?1 ORDER BY id",
    )?;
    let devices = query
        .query_map([caller.space], |r| {
            let id: i64 = r.get(0)?;
            Ok(Device {
                id: id as u64,
                name: r.get(1)?,
                paired_ms: r.get(2)?,
                last_seen_ms: r.get(3)?,
                current: id == caller.device,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(Json(devices))
}

async fn revoke(
    State(service): State<Arc<Service>>,
    headers: HeaderMap,
    UrlPath(device): UrlPath<u64>,
) -> Result<StatusCode, Failure> {
    let caller = authenticate(&service, &headers)?;
    let mut db = service.db();
    let tx = db.transaction()?;
    let removed = tx.execute(
        "DELETE FROM devices WHERE id = ?1 AND space_id = ?2",
        params![device as i64, caller.space],
    )?;
    // The last device takes the space with it, and any code to it.
    tx.execute(
        "DELETE FROM spaces WHERE id = ?1
           AND NOT EXISTS (SELECT 1 FROM devices WHERE space_id = ?1)",
        [caller.space],
    )?;
    tx.commit()?;
    match removed {
        0 => Err(Failure(
            StatusCode::NOT_FOUND,
            "no such device in this space",
        )),
        _ => Ok(StatusCode::NO_CONTENT),
    }
}

async fn delete_space(
    State(service): State<Arc<Service>>,
    headers: HeaderMap,
    Json(confirm): Json<DeleteSpace>,
) -> Result<StatusCode, Failure> {
    let caller = authenticate(&service, &headers)?;
    let removed = service.db().execute(
        "DELETE FROM spaces WHERE id = ?1 AND public_id = ?2",
        params![caller.space, confirm.space],
    )?;
    match removed {
        0 => Err(Failure(
            StatusCode::BAD_REQUEST,
            "name this space to delete it",
        )),
        _ => Ok(StatusCode::NO_CONTENT),
    }
}

/// Every request names a protocol version this service speaks.
async fn version(request: Request, next: Next) -> Response {
    let speaks = request
        .headers()
        .get(protocol::HEADER)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.trim() == protocol::VERSION.to_string());
    if !speaks {
        return Failure(StatusCode::BAD_REQUEST, "unsupported protocol version").into_response();
    }
    let mut response = next.run(request).await;
    response
        .headers_mut()
        .insert(protocol::HEADER, HeaderValue::from(protocol::VERSION));
    response
}

/// One line per request: method, route, status and time. Never headers,
/// bodies, IDs or work keys.
async fn log(request: Request, next: Next) -> Response {
    let started = Instant::now();
    let method = request.method().clone();
    let route = request
        .extensions()
        .get::<MatchedPath>()
        .map_or("unmatched", |p| p.as_str())
        .to_owned();
    let response = next.run(request).await;
    eprintln!(
        "{method} {route} {} {} ms",
        response.status().as_u16(),
        started.elapsed().as_millis()
    );
    response
}

pub fn router(service: Arc<Service>) -> Router {
    Router::new()
        .route("/v1/spaces", post(new_space))
        .route("/v1/pair", post(pair))
        .route("/v1/state", get(state))
        .route("/v1/changes", post(changes))
        .route("/v1/marks", get(marks).post(save_marks))
        .route("/v1/settings", post(settings))
        .route("/v1/invitations", post(invitations))
        .route("/v1/devices", get(devices))
        .route("/v1/devices/{id}", delete(revoke))
        .route("/v1/space", delete(delete_space))
        .layer(middleware::from_fn(version))
        .route_layer(middleware::from_fn(log))
        .layer(DefaultBodyLimit::max(protocol::MAX_BODY))
        .with_state(service)
}

/// Serve until `shutdown` completes.
pub async fn serve(
    listener: tokio::net::TcpListener,
    service: Arc<Service>,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> Result<()> {
    let router = router(service).into_make_service_with_connect_info::<SocketAddr>();
    axum::serve(listener, router)
        .with_graceful_shutdown(shutdown)
        .await?;
    Ok(())
}

/// A service on its own thread, for tests and tools.
pub struct Running {
    pub address: SocketAddr,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Running {
    /// Serve `conn` on a free loopback port.
    pub fn start(conn: Connection, limits: Limits) -> Result<Self> {
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        Self::on(listener, conn, limits)
    }

    pub fn on(listener: std::net::TcpListener, conn: Connection, limits: Limits) -> Result<Self> {
        listener.set_nonblocking(true)?;
        let address = listener.local_addr()?;
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let service = Service::new(conn, limits);
        let thread = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("a runtime");
            runtime.block_on(async move {
                let listener = tokio::net::TcpListener::from_std(listener).expect("a listener");
                let _ = serve(listener, service, async {
                    let _ = stopped.await;
                })
                .await;
            });
        });
        Ok(Self {
            address,
            stop: Some(stop),
            thread: Some(thread),
        })
    }

    pub fn url(&self) -> String {
        format!("http://{}", self.address)
    }

    /// Stop serving and wait until the listener is closed.
    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests;
