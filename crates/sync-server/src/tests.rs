//! The service over real HTTP on a loopback port.

use reqwest::StatusCode;
use reqwest::blocking::{Client, RequestBuilder, Response};
use serde::de::DeserializeOwned;
use torflix_sync_protocol::*;

use super::*;

struct Fixture {
    _dir: tempfile::TempDir,
    path: std::path::PathBuf,
    running: Option<Running>,
    client: Client,
}

impl Fixture {
    fn new(limits: Limits) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sync.db");
        let running = Running::start(open(&path).unwrap(), limits).unwrap();
        Self {
            _dir: dir,
            path,
            running: Some(running),
            client: Client::new(),
        }
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.running.as_ref().unwrap().url())
    }

    fn request(&self, method: reqwest::Method, path: &str, token: Option<&str>) -> RequestBuilder {
        let mut request = self
            .client
            .request(method, self.url(path))
            .header(HEADER, VERSION.to_string());
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
        request
    }

    fn space(&self, name: &str) -> (String, String) {
        let mut conn = open(&self.path).unwrap();
        let (space, invitation) = create_space(&mut conn, name).unwrap();
        (space, invitation.code)
    }

    fn pair(&self, invitation: &str, device: &str) -> Response {
        self.request(reqwest::Method::POST, "/v1/pair", None)
            .json(&Pair {
                invitation: invitation.into(),
                device: device.into(),
            })
            .send()
            .unwrap()
    }

    fn paired(&self, invitation: &str, device: &str) -> Paired {
        let response = self.pair(invitation, device);
        assert_eq!(response.status(), StatusCode::OK);
        response.json().unwrap()
    }

    fn send(&self, token: &str, changes: Vec<Change>) -> Results {
        ok(self
            .request(reqwest::Method::POST, "/v1/changes", Some(token))
            .json(&Changes { changes })
            .send()
            .unwrap())
    }

    fn state(&self, token: &str) -> SpaceState {
        ok(self
            .request(reqwest::Method::GET, "/v1/state", Some(token))
            .send()
            .unwrap())
    }
}

fn ok<T: DeserializeOwned>(response: Response) -> T {
    assert_eq!(response.status(), StatusCode::OK, "{:?}", response.text());
    response.json().unwrap()
}

fn progress(op: &str, key: &str, base: u64, generation: u64, position_ms: u64) -> Change {
    Change {
        op: op.into(),
        key: key.into(),
        base,
        generation,
        activity_ms: 1,
        action: Action::Progress {
            position_ms,
            duration_ms: Some(3_000_000),
            completed: false,
        },
    }
}

#[test]
fn an_invitation_pairs_one_device_once() {
    let service = Fixture::new(Limits::default());
    let (space, code) = service.space("Ada");
    // Read aloud: case and dashes do not matter.
    let typed = code.replace('-', " ").to_lowercase();
    let paired = service.paired(&typed, "Desktop");
    assert_eq!(paired.space, space);
    assert_eq!(paired.credential.len(), 64);
    assert_eq!(
        service.pair(&code, "Laptop").status(),
        StatusCode::FORBIDDEN
    );
    // Only a digest of the credential is stored.
    let conn = open(&service.path).unwrap();
    let stored: Vec<u8> = conn
        .query_row("SELECT token_hash FROM devices", [], |r| r.get(0))
        .unwrap();
    assert_eq!(stored, digest(&paired.credential));
    // An expired invitation is refused.
    let mut conn = open(&service.path).unwrap();
    let late = invite(&mut conn, &space).unwrap();
    conn.execute("UPDATE invitations SET expires_ms = 1", [])
        .unwrap();
    assert_eq!(
        service.pair(&late.code, "Laptop").status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(service.pair("", "Laptop").status(), StatusCode::FORBIDDEN);
}

#[test]
fn every_request_names_the_protocol_and_a_credential() {
    let service = Fixture::new(Limits::default());
    let bare = service.client.get(service.url("/v1/state")).send().unwrap();
    assert_eq!(bare.status(), StatusCode::BAD_REQUEST);
    let future = service
        .client
        .get(service.url("/v1/state"))
        .header(HEADER, "2")
        .send()
        .unwrap();
    assert_eq!(future.status(), StatusCode::BAD_REQUEST);
    let anonymous = service
        .request(reqwest::Method::GET, "/v1/state", None)
        .send()
        .unwrap();
    assert_eq!(anonymous.status(), StatusCode::UNAUTHORIZED);
    let wrong = service
        .request(
            reqwest::Method::GET,
            "/v1/state",
            Some("0".repeat(64).as_str()),
        )
        .send()
        .unwrap();
    assert_eq!(wrong.status(), StatusCode::UNAUTHORIZED);
}

#[test]
fn spaces_are_private_and_changes_apply_once() {
    let service = Fixture::new(Limits::default());
    let (_, ada_code) = service.space("Ada");
    let (_, grace_code) = service.space("Grace");
    let ada = service.paired(&ada_code, "Desktop").credential;
    let grace = service.paired(&grace_code, "Desktop").credential;
    let key = movie_key(603);

    let sent = service.send(&ada, vec![progress("a1", &key, 0, 0, 2_220_000)]);
    let Outcome::Applied { record } = &sent.results[0].outcome else {
        panic!("{sent:?}")
    };
    assert_eq!((record.revision, sent.revision), (1, 1));
    // The response was lost and the device sends it again: one change.
    let again = service.send(&ada, vec![progress("a1", &key, 0, 0, 2_220_000)]);
    assert_eq!(again.results, sent.results);
    assert_eq!(again.revision, 1);

    // Grace's space does not see Ada's record, and the same key there is
    // a separate record.
    assert!(service.state(&grace).records.is_empty());
    let theirs = service.send(&grace, vec![progress("a1", &key, 0, 0, 60_000)]);
    assert!(matches!(theirs.results[0].outcome, Outcome::Applied { .. }));
    assert_eq!(service.state(&ada).records[0].position_ms, 2_220_000);

    // A stale change returns the current record; a bad one is named.
    let stale = service.send(&ada, vec![progress("a2", &key, 0, 0, 10_000)]);
    assert!(
        matches!(&stale.results[0].outcome, Outcome::Stale { record } if record.position_ms == 2_220_000)
    );
    let bad = service.send(&ada, vec![progress("a3", "imdb:tt1", 0, 0, 10_000)]);
    assert_eq!(
        bad.results[0].outcome,
        Outcome::Invalid {
            reason: "bad work key".into()
        }
    );
    let too_many: Vec<Change> = (0..=MAX_CHANGES)
        .map(|i| progress(&format!("b{i}"), &key, 1, 0, i as u64))
        .collect();
    let refused = service
        .request(reqwest::Method::POST, "/v1/changes", Some(&ada))
        .json(&Changes { changes: too_many })
        .send()
        .unwrap();
    assert_eq!(refused.status(), StatusCode::PAYLOAD_TOO_LARGE);
}

#[test]
fn an_unchanged_space_answers_not_modified() {
    let service = Fixture::new(Limits::default());
    let (_, code) = service.space("Ada");
    let token = service.paired(&code, "Desktop").credential;
    let first = service
        .request(reqwest::Method::GET, "/v1/state", Some(&token))
        .send()
        .unwrap();
    let tag = first.headers()[reqwest::header::ETAG].clone();
    let unchanged = service
        .request(reqwest::Method::GET, "/v1/state", Some(&token))
        .header(reqwest::header::IF_NONE_MATCH, tag.clone())
        .send()
        .unwrap();
    assert_eq!(unchanged.status(), StatusCode::NOT_MODIFIED);
    service.send(&token, vec![progress("a1", &movie_key(1), 0, 0, 1)]);
    let changed = service
        .request(reqwest::Method::GET, "/v1/state", Some(&token))
        .header(reqwest::header::IF_NONE_MATCH, tag)
        .send()
        .unwrap();
    assert_eq!(changed.status(), StatusCode::OK);
}

#[test]
fn devices_invite_list_revoke_and_delete_the_space() {
    let service = Fixture::new(Limits::default());
    let (space, code) = service.space("Ada");
    let desktop = service.paired(&code, "Desktop").credential;
    let invitation: Invitation = ok(service
        .request(reqwest::Method::POST, "/v1/invitations", Some(&desktop))
        .send()
        .unwrap());
    let laptop = service.paired(&invitation.code, "Laptop");
    let devices: Vec<Device> = ok(service
        .request(reqwest::Method::GET, "/v1/devices", Some(&desktop))
        .send()
        .unwrap());
    let names: Vec<(&str, bool)> = devices
        .iter()
        .map(|d| (d.name.as_str(), d.current))
        .collect();
    assert_eq!(names, [("Desktop", true), ("Laptop", false)]);

    // Another space cannot revoke this one's devices.
    let (_, other_code) = service.space("Grace");
    let other = service.paired(&other_code, "Desktop").credential;
    let foreign = service
        .request(
            reqwest::Method::DELETE,
            &format!("/v1/devices/{}", laptop.device),
            Some(&other),
        )
        .send()
        .unwrap();
    assert_eq!(foreign.status(), StatusCode::NOT_FOUND);
    // The desktop revokes the lost laptop, whose credential stops working.
    let revoked = service
        .request(
            reqwest::Method::DELETE,
            &format!("/v1/devices/{}", laptop.device),
            Some(&desktop),
        )
        .send()
        .unwrap();
    assert_eq!(revoked.status(), StatusCode::NO_CONTENT);
    let gone = service
        .request(reqwest::Method::GET, "/v1/state", Some(&laptop.credential))
        .send()
        .unwrap();
    assert_eq!(gone.status(), StatusCode::UNAUTHORIZED);

    // Deleting needs the space named, then removes every credential.
    let unnamed = service
        .request(reqwest::Method::DELETE, "/v1/space", Some(&desktop))
        .json(&DeleteSpace { space: "x".into() })
        .send()
        .unwrap();
    assert_eq!(unnamed.status(), StatusCode::BAD_REQUEST);
    let deleted = service
        .request(reqwest::Method::DELETE, "/v1/space", Some(&desktop))
        .json(&DeleteSpace { space })
        .send()
        .unwrap();
    assert_eq!(deleted.status(), StatusCode::NO_CONTENT);
    let after = service
        .request(reqwest::Method::GET, "/v1/state", Some(&desktop))
        .send()
        .unwrap();
    assert_eq!(after.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(service.state(&other).revision, 0, "Grace's space stays");
}

#[test]
fn pairing_and_requests_are_rate_limited() {
    let service = Fixture::new(Limits {
        pairs: 2,
        requests: 3,
    });
    let (_, code) = service.space("Ada");
    assert_eq!(service.pair("WRONG", "x").status(), StatusCode::FORBIDDEN);
    let token = service.paired(&code, "Desktop").credential;
    assert_eq!(
        service.pair("WRONG", "x").status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    for _ in 0..3 {
        service.state(&token);
    }
    let limited = service
        .request(reqwest::Method::GET, "/v1/state", Some(&token))
        .send()
        .unwrap();
    assert_eq!(limited.status(), StatusCode::TOO_MANY_REQUESTS);
}

#[test]
fn a_backup_restores_every_space() {
    let mut service = Fixture::new(Limits::default());
    let (_, code) = service.space("Ada");
    let token = service.paired(&code, "Desktop").credential;
    service.send(
        &token,
        vec![progress("a1", &movie_key(603), 0, 0, 2_220_000)],
    );
    let copy = service._dir.path().join("backup.db");
    backup(&open(&service.path).unwrap(), &copy).unwrap();
    assert!(
        backup(&open(&service.path).unwrap(), &copy).is_err(),
        "never overwrites"
    );
    // Later changes are lost by a restore; the record from before is back.
    service.send(
        &token,
        vec![progress("a2", &movie_key(603), 1, 0, 3_000_000)],
    );
    service.running.take().unwrap().stop();
    std::fs::remove_file(&service.path).unwrap();
    for suffix in ["-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", service.path.display()));
    }
    std::fs::copy(&copy, &service.path).unwrap();
    service.running =
        Some(Running::start(open(&service.path).unwrap(), Limits::default()).unwrap());
    let state = service.state(&token);
    assert_eq!(state.revision, 1);
    assert_eq!(state.records[0].position_ms, 2_220_000);
    // A device that already saw revision 2 gets a stale answer and the
    // restored record to reconcile with.
    let after = service.send(
        &token,
        vec![progress("a3", &movie_key(603), 2, 0, 3_100_000)],
    );
    assert!(matches!(after.results[0].outcome, Outcome::Stale { .. }));
}
