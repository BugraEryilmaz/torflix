//! The indexers set up in the viewer's own Jackett or Prowlarr, read from the
//! program itself so that each can be asked as a Torznab endpoint of its own.
//!
//! Jackett lists them with `t=indexers` on its `all` endpoint, as XML.
//! Prowlarr lists them in its own API, as JSON that also holds each one's
//! settings. Only the ID, which its address needs, and the name are read;
//! nothing else either program sends is kept, not even in an error.
use std::time::Duration;

use quick_xml::Reader;
use quick_xml::events::Event;
use reqwest::Url;
use reqwest::blocking::RequestBuilder;
use serde::{Deserialize, Serialize};

use crate::torznab::{attr, entity, error, local};
use crate::{Error, Failure, Http, Result};

const NAME: &str = "indexers";
/// Both answer from what they have saved, without asking a site.
const TIMEOUT: Duration = Duration::from_secs(20);
/// An indexer takes 4 to 13 KB of the answer, and each program knows some
/// 650 of them.
const MAX_BYTES: u64 = 16 << 20;
/// The longest name that is kept, as for one the viewer types.
const NAME_MAX: usize = 40;

/// A program that searches many sites, each at an address of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Program {
    Jackett,
    Prowlarr,
}

impl Program {
    pub fn name(self) -> &'static str {
        match self {
            Self::Jackett => "Jackett",
            Self::Prowlarr => "Prowlarr",
        }
    }

    /// The Torznab address of indexer `id` in the program at `root`.
    pub fn endpoint(self, root: &str, id: &str) -> String {
        match self {
            Self::Jackett => format!("{root}/api/v2.0/indexers/{id}/results/torznab/"),
            Self::Prowlarr => format!("{root}/{id}/api"),
        }
    }
}

/// One indexer that is set up, searches torrents and is not turned off.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Indexer {
    /// Letters, digits, `-` and `_` only: it becomes part of an address.
    pub id: String,
    /// One short line of text.
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listing {
    pub program: Program,
    /// The program's own address, without a trailing slash.
    pub root: String,
    pub indexers: Vec<Indexer>,
}

/// Which indexer of which program a Torznab address leads to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub program: Program,
    pub root: String,
    /// None for Jackett's `all` or a filter such as `type:public`, which ask
    /// many of its indexers.
    pub id: Option<String>,
    /// The key, when the address holds one.
    pub key: Option<String>,
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// An address without its path, query and fragment, then `path`.
fn at(url: &Url, path: &[&str]) -> String {
    let mut root = url.clone();
    root.set_query(None);
    root.set_fragment(None);
    root.set_path(&path.join("/"));
    root.as_str().trim_end_matches('/').to_owned()
}

fn segments(url: &Url) -> Vec<&str> {
    url.path_segments()
        .into_iter()
        .flatten()
        .filter(|s| !s.is_empty())
        .collect()
}

/// The program's own address in what the viewer pasted: the page the browser
/// shows, or the address of one of its indexers.
pub fn root(address: &str) -> Option<String> {
    let address = address.trim();
    let url = match address.contains("://") {
        true => Url::parse(address),
        false => Url::parse(&format!("http://{address}")),
    }
    .ok()?;
    if !matches!(url.scheme(), "http" | "https") || !url.has_host() {
        return None;
    }
    // Either may be served under a path of the viewer's own: it ends where
    // one of the program's pages begins.
    const PAGES: [&str; 9] = [
        "ui", "api", "add", "history", "indexers", "login", "search", "settings", "system",
    ];
    let path = segments(&url);
    let own = path
        .iter()
        .position(|s| PAGES.contains(&s.to_ascii_lowercase().as_str()) || s.parse::<u32>().is_ok())
        .unwrap_or(path.len());
    Some(at(&url, &path[..own]))
}

/// Which indexer `url` leads to, if it has the form of an address of one.
pub fn place(url: &str) -> Option<Place> {
    let url = Url::parse(url.trim()).ok()?;
    let key = url
        .query_pairs()
        .find(|(name, _)| name.eq_ignore_ascii_case("apikey"))
        .map(|(_, key)| key.into_owned());
    let path = segments(&url);
    // `<root>/api/v2.0/indexers/<id>/results/torznab`, `/api` after it or not.
    if let Some(start) = path
        .windows(3)
        .position(|w| w[0] == "api" && w[1].starts_with('v') && w[2] == "indexers")
        && path.get(start + 4) == Some(&"results")
    {
        let id = path[start + 3];
        let many =
            id == "all" || id.contains([':', '!']) || id.to_ascii_lowercase().contains("%3a");
        // Another ID that is not read from the list is left as it is.
        return (many || valid_id(id)).then(|| Place {
            program: Program::Jackett,
            root: at(&url, &path[..start]),
            id: (!many).then(|| id.to_owned()),
            key,
        });
    }
    // `<root>/<number>/api`.
    let ours = match path.as_slice() {
        [before @ .., "api"] => before,
        whole => whole,
    };
    let (id, before) = ours.split_last()?;
    id.parse::<u32>().ok().filter(|id| *id > 0)?;
    Some(Place {
        program: Program::Prowlarr,
        root: at(&url, before),
        id: Some((*id).to_owned()),
        key,
    })
}

/// Whether two addresses of programs are the same one. This computer has
/// several names.
pub fn same_root(a: &str, b: &str) -> bool {
    let parts = |root: &str| {
        let url = Url::parse(root).ok()?;
        let host = match url.host_str()? {
            "127.0.0.1" | "[::1]" => "localhost".to_owned(),
            host => host.to_owned(),
        };
        let path = url.path().trim_end_matches('/').to_owned();
        Some((host, url.port_or_known_default(), path))
    };
    parts(a).is_some_and(|a| Some(a) == parts(b))
}

/// Read which indexers are set up in the Jackett or Prowlarr at `root`.
/// Which of the two it is shows in what it answers.
pub fn read(http: &Http, root: &str, key: &str) -> Result<Listing> {
    let get = |path: &str| -> RequestBuilder {
        http.client().get(format!("{root}{path}")).timeout(TIMEOUT)
    };
    let listing = |program, indexers| Listing {
        program,
        root: root.to_owned(),
        indexers,
    };
    let jackett = get("/api/v2.0/indexers/all/results/torznab/api").query(&[
        ("t", "indexers"),
        ("configured", "true"),
        ("apikey", key),
    ]);
    let first = http
        .send_capped(NAME, jackett, MAX_BYTES)
        .and_then(|body| jackett_list(&body));
    match first {
        Ok(indexers) => return Ok(listing(Program::Jackett, indexers)),
        // Whatever is there, it would say the same again.
        Err(e)
            if matches!(
                e.failure,
                Failure::Unauthorized
                    | Failure::Status(500..)
                    | Failure::RateLimited(_)
                    | Failure::Network(_)
                    | Failure::Timeout(_)
            ) =>
        {
            return Err(bare(e.failure));
        }
        Err(_) => {}
    }
    let prowlarr = get("/api/v1/indexer").header("X-Api-Key", key);
    http.send_capped(NAME, prowlarr, MAX_BYTES)
        .and_then(|body| prowlarr_list(&body))
        .map(|indexers| listing(Program::Prowlarr, indexers))
        .map_err(|e| bare(e.failure))
}

/// A failure without what was answered.
fn bare(failure: Failure) -> Error {
    Error {
        provider: NAME,
        failure: match failure {
            Failure::Parse(_) => Failure::Parse("not a list of indexers".into()),
            other => other,
        },
        body: String::new(),
    }
}

fn unreadable() -> Error {
    bare(Failure::Parse(String::new()))
}

/// The indexer, if its ID can be part of an address. Its name becomes one
/// short line; without one it goes by its ID.
fn indexer(id: &str, name: &str) -> Option<Indexer> {
    let line = name
        .split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let name: String = line.chars().take(NAME_MAX).collect();
    let name = match name.trim() {
        "" => id,
        name => name,
    };
    valid_id(id).then(|| Indexer {
        id: id.to_owned(),
        name: name.to_owned(),
    })
}

fn jackett_list(body: &[u8]) -> Result<Vec<Indexer>> {
    let text = std::str::from_utf8(body).map_err(|_| unreadable())?;
    let mut reader = Reader::from_str(text);
    let mut listed = false;
    let mut found = Vec::new();
    // The indexer being read, and its title so far.
    let mut one: Option<(String, String)> = None;
    let mut path: Vec<String> = Vec::new();
    loop {
        let event = reader.read_event().map_err(|_| unreadable())?;
        let titled = path.len() == 3 && path[2] == "title";
        match event {
            Event::Start(e) | Event::Empty(e) if path.is_empty() && local(&e) == "error" => {
                return Err(error(NAME, &e));
            }
            Event::Empty(e) => listed |= path.is_empty() && local(&e) == "indexers",
            Event::Start(e) => {
                let name = local(&e);
                match (path.len(), name.as_str()) {
                    (0, "indexers") => listed = true,
                    // Said again for a Jackett that does not know the filter.
                    (1, "indexer") if attr(&e, "configured").as_deref() == Some("true") => {
                        one = attr(&e, "id").map(|id| (id, String::new()));
                    }
                    _ => {}
                }
                path.push(name);
            }
            Event::End(_) => {
                path.pop();
                if path.len() == 1
                    && let Some((id, title)) = one.take()
                {
                    found.extend(indexer(&id, &title));
                }
            }
            Event::Text(t) if titled => {
                if let (Some((_, title)), Ok(text)) = (&mut one, t.xml10_content()) {
                    title.push_str(&text);
                }
            }
            Event::GeneralRef(r) if titled => {
                if let (Some((_, title)), Ok(name)) = (&mut one, r.decode()) {
                    title.extend(entity(&name));
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    listed.then_some(found).ok_or_else(unreadable)
}

fn prowlarr_list(body: &[u8]) -> Result<Vec<Indexer>> {
    #[derive(Deserialize)]
    struct Row {
        id: u32,
        name: String,
        enable: bool,
        protocol: String,
    }
    let rows: Vec<Row> = serde_json::from_slice(body).map_err(|_| unreadable())?;
    Ok(rows
        .iter()
        .filter(|r| r.enable && r.protocol == "torrent" && r.id > 0)
        .filter_map(|r| indexer(&r.id.to_string(), &r.name))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search::tests::{Response, serve};

    fn names(list: &[Indexer]) -> Vec<(&str, &str)> {
        list.iter()
            .map(|i| (i.id.as_str(), i.name.as_str()))
            .collect()
    }

    fn fixture(name: &str) -> Vec<u8> {
        std::fs::read(format!(
            "{}/tests/fixtures/{name}",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap()
    }

    /// As Jackett answers: any address outside its API is a bare 404, and a
    /// wrong key is an error in a page that is otherwise fine.
    fn jackett(path: &str, _: &str) -> Response {
        let Some(query) = path.strip_prefix("/api/v2.0/indexers/all/results/torznab/api?") else {
            return (404, Vec::new(), Vec::new());
        };
        assert!(query.starts_with("t=indexers&configured=true&apikey="));
        match query.ends_with("=right") {
            true => (200, Vec::new(), fixture("jackett-indexers.xml")),
            false => (
                200,
                Vec::new(),
                br#"<?xml version="1.0" encoding="UTF-8"?><error code="100" description="Invalid API Key" />"#
                    .to_vec(),
            ),
        }
    }

    /// As Prowlarr answers: 404 for Jackett's address, 401 for a wrong key.
    fn prowlarr(path: &str, head: &str) -> Response {
        match path {
            "/api/v1/indexer" if head.to_lowercase().contains("x-api-key: right\r\n") => {
                (200, Vec::new(), fixture("prowlarr-indexers.json"))
            }
            "/api/v1/indexer" => (401, Vec::new(), Vec::new()),
            _ => (404, Vec::new(), Vec::new()),
        }
    }

    #[test]
    fn jackett_lists_the_indexers_set_up_in_it() {
        let http = Http::new(None).unwrap();
        let root = serve(jackett);
        let listing = read(&http, &root, "right").unwrap();
        assert_eq!((listing.program, &listing.root), (Program::Jackett, &root));
        assert_eq!(
            names(&listing.indexers),
            [
                ("internetarchive", "Internet Archive"),
                ("nyaasi", "Nyaa.si & co"),
            ],
            "not the one that is not set up"
        );
        let refused = read(&http, &root, "wrong").unwrap_err();
        assert!(matches!(refused.failure, Failure::Unauthorized));
    }

    #[test]
    fn prowlarr_lists_torrent_indexers_that_are_on() {
        let http = Http::new(None).unwrap();
        let root = serve(prowlarr);
        let listing = read(&http, &root, "right").unwrap();
        assert_eq!(listing.program, Program::Prowlarr);
        assert_eq!(
            names(&listing.indexers),
            [("3", "Internet Archive"), ("4", "My Nyaa & co")],
            "neither the Usenet one nor the one turned off"
        );
        let refused = read(&http, &root, "wrong").unwrap_err();
        assert!(matches!(refused.failure, Failure::Unauthorized));
    }

    #[test]
    fn a_failure_holds_nothing_that_was_answered() {
        let http = Http::new(None).unwrap();
        for (status, body) in [
            (200, "<html>s3cret</html>"),
            (200, r#"[{"id":"s3cret"}]"#),
            (500, "s3cret"),
            (401, "s3cret"),
        ] {
            let root = serve(move |_, _| (status, Vec::new(), body.as_bytes().to_vec()));
            let e = read(&http, &root, "k3y").unwrap_err();
            let said = format!("{e} {e:?}");
            assert!(!said.contains("s3cret") && !said.contains("k3y"), "{said}");
            // Trouble there is not taken for another program.
            assert_eq!(matches!(e.failure, Failure::Status(500)), status == 500);
        }
        // Nothing listens there.
        let e = read(&http, "http://127.0.0.1:1", "k3y").unwrap_err();
        assert!(matches!(e.failure, Failure::Network(_)), "{e:?}");
        assert!(!format!("{e:?}").contains("k3y"));
    }

    #[test]
    fn names_are_one_short_line_and_ids_fit_an_address() {
        let named = |id: &str, name: &str| indexer(id, name).map(|i| i.name);
        assert_eq!(named("a", " Two\n\tlines\u{7} "), Some("Two lines".into()));
        assert_eq!(named("a", ""), Some("a".into()));
        assert_eq!(named("a", &"x".repeat(99)), Some("x".repeat(40)));
        assert_eq!(named("../ui", "x"), None);
        assert_eq!(named("", "x"), None);
    }

    #[test]
    fn the_programs_address_is_found_in_what_is_pasted() {
        for (pasted, own) in [
            ("http://127.0.0.1:9117", "http://127.0.0.1:9117"),
            (" localhost:9696/ ", "http://localhost:9696"),
            (
                "http://127.0.0.1:9117/UI/Dashboard#search",
                "http://127.0.0.1:9117",
            ),
            (
                "http://nas:9117/jackett/api/v2.0/indexers/x/results/torznab/?apikey=k",
                "http://nas:9117/jackett",
            ),
            ("http://nas/prowlarr/12/api", "http://nas/prowlarr"),
            (
                "http://127.0.0.1:9696/login?returnUrl=/",
                "http://127.0.0.1:9696",
            ),
            (
                "https://nas/prowlarr/settings/general",
                "https://nas/prowlarr",
            ),
        ] {
            assert_eq!(root(pasted).as_deref(), Some(own), "{pasted}");
        }
        assert_eq!(root("ftp://nas"), None);
        assert_eq!(root(""), None);
    }

    #[test]
    fn an_address_tells_its_indexer() {
        let of = |url: &str| place(url).map(|p| (p.program, p.root, p.id, p.key));
        let nas = || "http://nas:9117".to_owned();
        for end in ["", "/", "/api", "/api/"] {
            assert_eq!(
                of(&format!(
                    "http://nas:9117/api/v2.0/indexers/1337x/results/torznab{end}"
                )),
                Some((Program::Jackett, nas(), Some("1337x".into()), None))
            );
            // Many indexers behind one address.
            for many in ["all", "type:public", "!status:failing", "tag%3Amine"] {
                assert_eq!(
                    of(&format!(
                        "http://nas:9117/api/v2.0/indexers/{many}/results/torznab{end}"
                    )),
                    Some((Program::Jackett, nas(), None, None))
                );
            }
        }
        for url in [
            "http://nas:9117/7/api?apikey=k",
            "http://nas:9117/7?apikey=k",
        ] {
            assert_eq!(
                of(url),
                Some((Program::Prowlarr, nas(), Some("7".into()), Some("k".into())))
            );
        }
        // One that Torflix does not list is not taken for many.
        assert_eq!(
            of("http://nas:9117/api/v2.0/indexers/my.own/results/torznab/"),
            None
        );
        // Prowlarr's stub, and addresses of neither.
        assert_eq!(of("http://nas:9117/0/api"), None);
        assert_eq!(of("https://idx.example/api?apikey=k"), None);
        // What it leads to is the address it is given.
        for (program, id) in [(Program::Jackett, "1337x"), (Program::Prowlarr, "7")] {
            let url = program.endpoint("http://nas/base", id);
            let place = place(&url).unwrap();
            assert_eq!(
                (place.program, place.root.as_str(), place.id.as_deref()),
                (program, "http://nas/base", Some(id))
            );
        }
    }

    #[test]
    fn this_computer_has_several_names() {
        assert!(same_root("http://localhost:9117", "http://127.0.0.1:9117/"));
        assert!(!same_root("http://localhost:9117", "http://localhost:9696"));
        assert!(!same_root("http://nas/a", "http://nas/b"));
    }
}
