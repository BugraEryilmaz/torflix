//! The desktop side of watch sync: an HTTPS client for the sync service and
//! one sync pass for a linked profile.
//!
//! A pass sends the profile's queued changes, applies the answers, then
//! reads the space's records if they changed and merges them. Nothing is
//! sent for a profile without an enabled link. Only work keys, watch state,
//! marks such as ratings and follows, and the viewer's own settings cross the
//! network; the credential is sent as a bearer token and never logged.

use std::fmt;
use std::time::Duration;

use reqwest::blocking::{Client as Http, RequestBuilder, Response};
use reqwest::{Method, StatusCode, Url, header, redirect};
use serde::de::DeserializeOwned;
use torflix_core::ProfileId;
use torflix_store::{Store, SyncLink};
use torflix_sync_protocol::{
    self as protocol, Change, DeleteSpace, Device, Invitation, Mark, Marks, NewSpace, Outcome,
    Pair, Paired, Results, Setting, Settings, State,
};

/// How a request to the sync service failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// The server address is not usable.
    Address(String),
    /// The service could not be reached or failed. Try again later.
    Offline(String),
    /// This device's credential was revoked or its space deleted.
    Revoked,
    /// The service has no room: for another space, or for more in this one.
    Full,
    /// The service refused the request.
    Refused { status: u16, message: String },
    /// The local database failed.
    Local(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Address(why) => write!(f, "{why}"),
            Error::Offline(why) => write!(f, "The sync service is unreachable: {why}"),
            Error::Revoked => f.write_str(
                "This device is no longer in the sync space. It was removed, or the space was deleted.",
            ),
            Error::Full => f.write_str("The sync service is full"),
            Error::Refused { message, .. } => write!(f, "The sync service refused: {message}"),
            Error::Local(why) => write!(f, "{why}"),
        }
    }
}

impl std::error::Error for Error {}

fn local(e: anyhow::Error) -> Error {
    Error::Local(format!("{e:#}"))
}

/// Check a server address: HTTPS, or HTTP to this computer for testing.
pub fn server_url(address: &str) -> Result<Url, Error> {
    let address = address.trim().trim_end_matches('/');
    let url = Url::parse(address)
        .map_err(|_| Error::Address("Enter the full address, starting with https://".into()))?;
    let loopback = match url.host() {
        Some(url::Host::Domain(name)) => name.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => return Err(Error::Address("The address has no host".into())),
    };
    match url.scheme() {
        "https" => {}
        "http" if loopback => {}
        _ => {
            return Err(Error::Address(
                "The address must start with https://".into(),
            ));
        }
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(Error::Address(
            "The address must not contain a login".into(),
        ));
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err(Error::Address("The address must not contain ? or #".into()));
    }
    Ok(url)
}

/// A client for one sync service, with or without a device credential.
#[derive(Clone)]
pub struct Client {
    http: Http,
    base: String,
    credential: Option<String>,
}

impl Client {
    pub fn new(server: &str, credential: Option<String>) -> Result<Self, Error> {
        let base = server_url(server)?
            .as_str()
            .trim_end_matches('/')
            .to_string();
        let http = Http::builder()
            .user_agent(concat!("Torflix/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            // A redirect could carry the credential elsewhere.
            .redirect(redirect::Policy::none())
            .build()
            .map_err(|e| Error::Offline(e.to_string()))?;
        Ok(Self {
            http,
            base,
            credential,
        })
    }

    fn request(&self, method: Method, path: &str) -> RequestBuilder {
        let request = self
            .http
            .request(method, format!("{}{path}", self.base))
            .header(protocol::HEADER, protocol::VERSION.to_string());
        match &self.credential {
            Some(credential) => request.bearer_auth(credential),
            None => request,
        }
    }

    fn send(request: RequestBuilder) -> Result<Response, Error> {
        let response = request
            .send()
            .map_err(|e| Error::Offline(e.without_url().to_string()))?;
        let status = response.status();
        if status.is_success() || status == StatusCode::NOT_MODIFIED {
            return Ok(response);
        }
        if status == StatusCode::UNAUTHORIZED {
            return Err(Error::Revoked);
        }
        if status == StatusCode::INSUFFICIENT_STORAGE {
            return Err(Error::Full);
        }
        if status.is_server_error() || status.is_redirection() {
            return Err(Error::Offline(format!("the service answered {status}")));
        }
        let message = response
            .json::<protocol::Error>()
            .map(|e| e.error)
            .unwrap_or_else(|_| status.to_string());
        Err(Error::Refused {
            status: status.as_u16(),
            message,
        })
    }

    fn json<T: DeserializeOwned>(response: Response) -> Result<T, Error> {
        response
            .json()
            .map_err(|e| Error::Offline(format!("an unreadable answer: {}", e.without_url())))
    }

    /// Make a space with this device in it.
    pub fn new_space(&self, device: &str) -> Result<Paired, Error> {
        let request = self.request(Method::POST, "/v1/spaces").json(&NewSpace {
            device: device.trim().into(),
        });
        Self::json(Self::send(request)?)
    }

    /// Redeem an invitation for a credential.
    pub fn pair(&self, invitation: &str, device: &str) -> Result<Paired, Error> {
        let request = self.request(Method::POST, "/v1/pair").json(&Pair {
            invitation: invitation.trim().into(),
            device: device.trim().into(),
        });
        Self::json(Self::send(request)?)
    }

    /// The space's records and their ETag, or `None` if they have not
    /// changed since `etag`.
    pub fn state(&self, etag: Option<&str>) -> Result<Option<(State, Option<String>)>, Error> {
        let mut request = self.request(Method::GET, "/v1/state");
        if let Some(etag) = etag {
            request = request.header(header::IF_NONE_MATCH, etag);
        }
        let response = Self::send(request)?;
        if response.status() == StatusCode::NOT_MODIFIED {
            return Ok(None);
        }
        let etag = response
            .headers()
            .get(header::ETAG)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        Ok(Some((Self::json(response)?, etag)))
    }

    pub fn changes(&self, changes: &[Change]) -> Result<Results, Error> {
        let request = self
            .request(Method::POST, "/v1/changes")
            .json(&protocol::Changes {
                changes: changes.to_vec(),
            });
        Self::json(Self::send(request)?)
    }

    /// The marks changed since `after`, or `None` from a service that does
    /// not keep marks yet.
    pub fn marks(&self, after: u64) -> Result<Option<Marks>, Error> {
        let request = self.request(Method::GET, &format!("/v1/marks?after={after}"));
        match Self::send(request) {
            Ok(response) => Self::json(response).map(Some),
            Err(Error::Refused { status: 404, .. }) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Send marks. Returns whether some did not fit in the space.
    pub fn send_marks(&self, marks: &[Mark]) -> Result<bool, Error> {
        let request = self.request(Method::POST, "/v1/marks").json(&Marks {
            marks: marks.to_vec(),
            revision: 0,
            full: false,
        });
        Self::json::<Marks>(Self::send(request)?).map(|answer| answer.full)
    }

    /// Send changed settings, and read all the space has. `None` from a
    /// service that does not keep settings yet.
    pub fn settings(&self, settings: Vec<Setting>) -> Result<Option<Settings>, Error> {
        let request = self
            .request(Method::POST, "/v1/settings")
            .json(&Settings { settings });
        match Self::send(request) {
            Ok(response) => Self::json(response).map(Some),
            Err(Error::Refused { status: 404, .. }) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// A single-use invitation for another device.
    pub fn invite(&self) -> Result<Invitation, Error> {
        Self::json(Self::send(self.request(Method::POST, "/v1/invitations"))?)
    }

    pub fn devices(&self) -> Result<Vec<Device>, Error> {
        Self::json(Self::send(self.request(Method::GET, "/v1/devices"))?)
    }

    pub fn revoke(&self, device: u64) -> Result<(), Error> {
        Self::send(self.request(Method::DELETE, &format!("/v1/devices/{device}")))?;
        Ok(())
    }

    /// Delete the space and every credential in it. `space` must name it.
    pub fn delete_space(&self, space: &str) -> Result<(), Error> {
        let request = self
            .request(Method::DELETE, "/v1/space")
            .json(&DeleteSpace {
                space: space.into(),
            });
        Self::send(request)?;
        Ok(())
    }
}

/// Batches sent in one pass at most, so a long queue cannot hold it.
const MAX_BATCHES: usize = 40;

/// Sync a profile once, recording the outcome on its link. Returns whether
/// local progress changed. A profile without an enabled link sends nothing.
/// A revoked credential pauses the link.
pub fn sync_once(store: &Store, profile: ProfileId, client: &Client) -> Result<bool, Error> {
    let link = store
        .run_blocking(move |r| r.sync_link(profile))
        .map_err(local)?;
    let Some(link) = link.filter(|l| l.enabled) else {
        return Ok(false);
    };
    let result = pass(store, profile, client, link);
    let error = result.as_ref().err().map(ToString::to_string);
    let revoked = result == Err(Error::Revoked);
    store
        .run_blocking(move |r| {
            if revoked {
                r.set_sync_enabled(profile, false)?;
            }
            r.sync_finished(profile, error.as_deref())
        })
        .map_err(local)?;
    if let Err(e) = &result {
        log::info!("Sync for profile {} failed: {e}", profile.0);
    }
    result
}

fn pass(store: &Store, profile: ProfileId, client: &Client, link: SyncLink) -> Result<bool, Error> {
    let mut full = false;
    let mut changed = send_changes(store, profile, client, &mut full)?;
    if let Some((state, etag)) = client.state(link.etag.as_deref())? {
        changed |= store
            .run_blocking(move |r| r.sync_merge(profile, &state, etag.as_deref()))
            .map_err(local)?;
    }
    // A first merge with nothing to choose needs no review: it is done at
    // once, and what this device has goes with it.
    if link.reviewing {
        let marked = client.marks(0)?.is_some_and(|m| !m.marks.is_empty());
        if store
            .run_blocking(move |r| r.finish_plain_review(profile, marked))
            .map_err(local)?
        {
            send_changes(store, profile, client, &mut full)?;
            changed = true;
        }
    }
    changed |= pass_marks(store, profile, client, &mut full)?;
    changed |= store
        .run_blocking(move |r| r.sync_settle(profile))
        .map_err(local)?;
    // Last, so that what the window holds of the settings is never behind
    // the database without it hearing that they changed.
    changed |= pass_settings(store, profile, client)?;
    // Everything else is synced. The viewer hears that this was not.
    if full { Err(Error::Full) } else { Ok(changed) }
}

/// Send what waits, in batches. Returns whether an answer changed local
/// progress, and sets `full` if something new did not fit.
fn send_changes(
    store: &Store,
    profile: ProfileId,
    client: &Client,
    full: &mut bool,
) -> Result<bool, Error> {
    let mut changed = false;
    for _ in 0..MAX_BATCHES {
        let changes = store
            .run_blocking(move |r| r.outbox(profile, protocol::MAX_CHANGES))
            .map_err(local)?;
        if changes.is_empty() {
            break;
        }
        let results = client.changes(&changes)?;
        let mut answers = Vec::with_capacity(changes.len());
        for change in changes {
            let outcome = results
                .results
                .iter()
                .find(|r| r.op == change.op)
                .map(|r| r.outcome.clone())
                .ok_or_else(|| Error::Offline("an incomplete answer".into()))?;
            *full |= matches!(&outcome, Outcome::Invalid { reason } if reason == protocol::FULL);
            answers.push((change, outcome));
        }
        // Answers release the next change of each work.
        changed |= store
            .run_blocking(move |r| r.sync_answered(profile, &answers))
            .map_err(local)?;
    }
    Ok(changed)
}

/// Read the space's marks, then send this device's. Until the first merge
/// is reviewed the viewer has not agreed to either.
fn pass_marks(
    store: &Store,
    profile: ProfileId,
    client: &Client,
    full: &mut bool,
) -> Result<bool, Error> {
    let after = store
        .run_blocking(move |r| {
            let ready = r.sync_link(profile)?.is_some_and(|l| !l.reviewing);
            Ok(ready.then_some(r.marks_revision(profile)?))
        })
        .map_err(local)?;
    let Some(after) = after else {
        return Ok(false);
    };
    let Some(marks) = client.marks(after)? else {
        return Ok(false);
    };
    let changed = store
        .run_blocking(move |r| r.receive_marks(profile, &marks))
        .map_err(local)?;
    for _ in 0..MAX_BATCHES {
        let marks = store
            .run_blocking(move |r| r.unsent_marks(profile, protocol::MAX_CHANGES))
            .map_err(local)?;
        if marks.is_empty() {
            break;
        }
        *full |= client.send_marks(&marks)?;
        store
            .run_blocking(move |r| r.marks_sent(profile, &marks))
            .map_err(local)?;
    }
    Ok(changed)
}

/// Exchange the viewer's settings, once the first merge is reviewed.
fn pass_settings(store: &Store, profile: ProfileId, client: &Client) -> Result<bool, Error> {
    let unsent = store
        .run_blocking(move |r| {
            let ready = r.sync_link(profile)?.is_some_and(|l| !l.reviewing);
            Ok(ready.then_some(r.unsent_settings(profile)?))
        })
        .map_err(local)?;
    let Some(unsent) = unsent else {
        return Ok(false);
    };
    let Some(settings) = client.settings(unsent)? else {
        return Ok(false);
    };
    store
        .run_blocking(move |r| r.receive_settings(profile, &settings))
        .map_err(local)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_must_be_https_except_on_this_computer() {
        assert!(server_url("https://torflix.example").is_ok());
        assert!(server_url(" https://torflix.example/ ").is_ok());
        assert!(server_url("http://127.0.0.1:8650").is_ok());
        assert!(server_url("http://localhost:8650").is_ok());
        assert!(server_url("http://[::1]:8650").is_ok());
        for bad in [
            "http://torflix.example",
            "torflix.example",
            "ftp://torflix.example",
            "https://user:pass@torflix.example",
            "https://torflix.example/?x=1",
        ] {
            assert!(server_url(bad).is_err(), "{bad}");
        }
    }
}
