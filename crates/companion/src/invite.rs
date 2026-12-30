use std::fmt;
use std::str::FromStr;

use anyhow::{Context, bail};
use data_encoding::BASE32_NOPAD;
use iroh::{EndpointAddr, RelayUrl};
use serde::{Deserialize, Serialize};

/// How far the two devices look for each other.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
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

impl Reach {
    /// The owner's relay at `url`.
    pub fn relay(url: &str, token: Option<String>) -> Result<Self, String> {
        match url.trim().parse::<RelayUrl>() {
            Ok(url) if url.scheme() == "https" && url.host_str().is_some() => {
                Ok(Self::Relay { url, token })
            }
            _ => Err("The relay's address begins with https://".into()),
        }
    }
}

/// Where a computer is and what it is called. A paired phone keeps it, with
/// its passwords: it may hold the relay's.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Computer {
    pub name: String,
    pub(crate) addr: EndpointAddr,
    pub(crate) reach: Reach,
}

impl Computer {
    /// What tells it from every other computer.
    pub fn id(&self) -> String {
        self.addr.id.to_string()
    }
}

impl fmt::Debug for Computer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Computer({})", self.addr.id.fmt_short())
    }
}

/// What lets a phone pair with a computer, once: shown as a picture to
/// scan and as one word to copy.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Invite {
    pub(crate) computer: Computer,
    pub(crate) secret: [u8; 16],
}

/// The number is the format's version.
const PREFIX: &str = "torflix3";

impl Invite {
    /// Whether text looks like an invitation, whole or not.
    pub fn is_one(text: &str) -> bool {
        text.trim().to_ascii_lowercase().starts_with(PREFIX)
    }

    pub fn computer(&self) -> &Computer {
        &self.computer
    }
}

impl fmt::Display for Invite {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let bytes = postcard::to_stdvec(self).map_err(|_| fmt::Error)?;
        let text = BASE32_NOPAD.encode(&bytes).to_ascii_lowercase();
        write!(f, "{PREFIX}{text}")
    }
}

/// Keeps the secret out of logs.
impl fmt::Debug for Invite {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Invite({:?})", self.computer)
    }
}

impl FromStr for Invite {
    type Err = anyhow::Error;

    fn from_str(text: &str) -> anyhow::Result<Self> {
        let text = text.trim().to_ascii_lowercase();
        let Some(text) = text.strip_prefix(PREFIX) else {
            bail!("This is not a code from Torflix on a computer");
        };
        let bytes = BASE32_NOPAD
            .decode(text.to_ascii_uppercase().as_bytes())
            .ok()
            .context("The code is damaged: copy all of it")?;
        postcard::from_bytes(&bytes)
            .ok()
            .context("The code is damaged: copy all of it")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_invitation_survives_being_copied() {
        let id = iroh::SecretKey::from_bytes(&[7; 32]).public();
        let invite = Invite {
            computer: Computer {
                name: "The study".into(),
                addr: EndpointAddr::new(id).with_ip_addr("192.0.2.1:4000".parse().unwrap()),
                reach: Reach::relay("https://relay.example.org", Some("a token".into())).unwrap(),
            },
            secret: [9; 16],
        };
        let text = invite.to_string();
        assert!(Invite::is_one(&text));
        assert_eq!(format!(" {text}\n").parse::<Invite>().unwrap(), invite);
        assert_eq!(text.to_uppercase().parse::<Invite>().unwrap(), invite);
        assert!(text[..text.len() - 9].parse::<Invite>().is_err());
        assert!("magnet:?xt=1".parse::<Invite>().is_err());
    }

    #[test]
    fn a_relay_has_a_secure_address() {
        assert!(Reach::relay(" https://relay.example.org:7843 ", None).is_ok());
        for wrong in ["relay.example.org", "http://relay.example.org", ""] {
            assert!(Reach::relay(wrong, None).is_err(), "{wrong}");
        }
    }
}
