//! Reading from the services the catalog is made of, slowly enough for each
//! and no more than allowed in one run.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::fmt;
use std::time::{Duration, Instant};

/// Why something was not read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Trouble {
    /// There is no such page.
    Missing,
    /// The service is unwell or asks to wait. Trying later may do.
    Later(String),
    /// Trying again will not do.
    Refused(String),
    /// This run has made all the requests it may.
    Spent,
}

impl fmt::Display for Trouble {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing => write!(f, "there is no such page"),
            Self::Later(why) | Self::Refused(why) => write!(f, "{why}"),
            Self::Spent => write!(f, "this run has made all the requests it may"),
        }
    }
}

impl std::error::Error for Trouble {}

pub trait Web {
    fn get(&self, url: &str, query: &[(&str, &str)]) -> Result<Vec<u8>, Trouble>;
}

/// Tries of one request, with a longer wait after each.
const TRIES: u32 = 4;
/// No answer of these services is larger.
const LARGEST: u64 = 64 << 20;

/// The longest a service is waited for before the run goes on without it.
const PATIENCE: u64 = 120;

/// The time to leave between two requests to a host. TVmaze allows 20 in 10
/// seconds. Wikimedia allows 200 a minute to clients that say how their
/// owner can be reached, and 10 to others.
fn apart(host: &str, agent: &str) -> Duration {
    let named = agent.contains('@') || agent.contains("https://");
    Duration::from_millis(match host {
        "api.tvmaze.com" => 550,
        _ if named => 400,
        _ => 6300,
    })
}

pub struct Online {
    client: reqwest::blocking::Client,
    agent: String,
    last: RefCell<HashMap<String, Instant>>,
    left: Cell<usize>,
    made: Cell<usize>,
}

impl Online {
    /// `agent` is what the services are told is asking. It names no person.
    pub fn new(agent: &str, most: usize) -> anyhow::Result<Self> {
        Ok(Self {
            client: reqwest::blocking::Client::builder()
                .user_agent(agent)
                .timeout(Duration::from_secs(90))
                .build()?,
            agent: agent.to_owned(),
            last: RefCell::default(),
            left: Cell::new(most),
            made: Cell::new(0),
        })
    }

    pub fn made(&self) -> usize {
        self.made.get()
    }

    fn once(&self, url: &str, query: &[(&str, &str)]) -> Result<Vec<u8>, (Trouble, Option<u64>)> {
        use std::io::Read;
        let later = |e: &dyn fmt::Display| (Trouble::Later(e.to_string()), None);
        let request = self.client.get(url).query(query);
        let reply = request.send().map_err(|e| later(&e.without_url()))?;
        let status = reply.status().as_u16();
        match status {
            200..=299 => {}
            404 => return Err((Trouble::Missing, None)),
            429 | 500..=599 => {
                let wait = reply.headers().get("retry-after");
                let wait = wait.and_then(|w| w.to_str().ok()?.parse().ok());
                return Err((Trouble::Later(format!("HTTP {status}")), wait));
            }
            _ => return Err((Trouble::Refused(format!("HTTP {status}")), None)),
        }
        let mut body = Vec::new();
        let mut reader = reply.take(LARGEST);
        reader.read_to_end(&mut body).map_err(|e| later(&e))?;
        Ok(body)
    }
}

impl Web for Online {
    fn get(&self, url: &str, query: &[(&str, &str)]) -> Result<Vec<u8>, Trouble> {
        let host = url.split('/').nth(2).unwrap_or_default().to_owned();
        let mut wait = Duration::from_secs(5);
        for tried in 1.. {
            if self.left.get() == 0 {
                return Err(Trouble::Spent);
            }
            self.left.set(self.left.get() - 1);
            self.made.set(self.made.get() + 1);
            if let Some(last) = self.last.borrow().get(&host) {
                std::thread::sleep(apart(&host, &self.agent).saturating_sub(last.elapsed()));
            }
            let got = self.once(url, query);
            self.last.borrow_mut().insert(host.clone(), Instant::now());
            match got {
                Ok(body) => return Ok(body),
                Err((Trouble::Later(why), asked))
                    if tried < TRIES && asked.is_none_or(|s| s <= PATIENCE) =>
                {
                    let now = asked.map_or(wait, Duration::from_secs);
                    log::info!("{host}: {why}; trying again in {} s", now.as_secs());
                    std::thread::sleep(now);
                    wait *= 3;
                }
                Err((trouble, _)) => return Err(trouble),
            }
        }
        unreachable!("the last try returns")
    }
}
