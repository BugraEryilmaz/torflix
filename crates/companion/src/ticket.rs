use std::fmt;
use std::str::FromStr;

use anyhow::{Context, bail};
use data_encoding::BASE32_NOPAD;
use iroh::{EndpointAddr, RelayUrl};
use serde::{Deserialize, Serialize};

/// How far the two devices look for each other.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Reach {
    /// The local network, and nobody but the two devices involved.
    Nearby,
    /// Anywhere, with the help of number 0's public relays and address
    /// lookup, which see that the two devices talk and when, and nothing of
    /// what they say. The relays are slow.
    PublicRelays,
    /// Anywhere, with the help of the owner's relay and nobody else.
    Relay {
        url: RelayUrl,
        /// What the relay asks for, so that it serves only its owner.
        token: Option<String>,
    },
}

/// What the phone needs to reach a served film: where the computer is, and
/// the secret that lets it read. Shown to the viewer as one word to copy.
///
/// Its `Debug` keeps the secret out of logs.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ticket {
    pub(crate) addr: EndpointAddr,
    pub(crate) secret: [u8; 16],
    pub(crate) reach: Reach,
}

/// The number is the format's version.
const PREFIX: &str = "torflix2";

impl Ticket {
    /// Whether text looks like a ticket, whole or not.
    pub fn is_one(text: &str) -> bool {
        text.trim().to_ascii_lowercase().starts_with(PREFIX)
    }

    /// This computer with another's secret, which it refuses. For tests.
    #[doc(hidden)]
    pub fn with_secret_of(&self, other: &Self) -> Self {
        Self {
            addr: self.addr.clone(),
            secret: other.secret,
            reach: self.reach.clone(),
        }
    }
}

impl fmt::Display for Ticket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let bytes = postcard::to_stdvec(self).map_err(|_| fmt::Error)?;
        let text = BASE32_NOPAD.encode(&bytes).to_ascii_lowercase();
        write!(f, "{PREFIX}{text}")
    }
}

impl fmt::Debug for Ticket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Ticket({})", self.addr.id.fmt_short())
    }
}

impl FromStr for Ticket {
    type Err = anyhow::Error;

    fn from_str(text: &str) -> anyhow::Result<Self> {
        let text = text.trim().to_ascii_lowercase();
        let Some(text) = text.strip_prefix(PREFIX) else {
            bail!("this is not a Torflix code");
        };
        let bytes = BASE32_NOPAD
            .decode(text.to_ascii_uppercase().as_bytes())
            .ok()
            .context("the code is damaged: copy all of it")?;
        postcard::from_bytes(&bytes)
            .ok()
            .context("the code is damaged: copy all of it")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ticket_survives_being_copied() {
        let id = iroh::SecretKey::from_bytes(&[7; 32]).public();
        let ticket = Ticket {
            addr: EndpointAddr::new(id).with_ip_addr("192.0.2.1:4000".parse().unwrap()),
            secret: [9; 16],
            reach: Reach::Relay {
                url: "https://relay.example.org".parse().unwrap(),
                token: Some("a token".into()),
            },
        };
        let text = ticket.to_string();
        assert!(Ticket::is_one(&text));
        assert_eq!(format!(" {text}\n").parse::<Ticket>().unwrap(), ticket);
        assert_eq!(text.to_uppercase().parse::<Ticket>().unwrap(), ticket);
        assert!(text[..text.len() - 9].parse::<Ticket>().is_err());
        assert!("magnet:?xt=1".parse::<Ticket>().is_err());
    }
}
