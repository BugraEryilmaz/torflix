//! What the two sides say. The phone opens a stream for each question: a
//! length and an [`Ask`], answered by a length and a [`Reply`]. After
//! [`Reply::Bytes`] the film's bytes follow until its end, as fast as the
//! phone takes them; it stops the stream when it wants another place.
use anyhow::{Context, bail};
use iroh::endpoint::{RecvStream, SendStream};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::Figures;

/// The number is the protocol's version.
pub(crate) const ALPN: &[u8] = b"torflix/film/0";

/// The computer closes the connection with it when the secret is wrong.
pub(crate) const NOT_ALLOWED: u32 = 1;
/// A stream of bytes ends with it when the film cannot be read further.
pub(crate) const UNREADABLE: u32 = 2;

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Ask {
    pub secret: [u8; 16],
    pub what: What,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) enum What {
    /// The film's name and size.
    Film,
    /// Its bytes from this offset on. The `main` reader is the player's own.
    Read {
        offset: u64,
        main: bool,
    },
    Figures {
        starving: bool,
    },
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) enum Reply {
    Film { name: String, size: u64 },
    Bytes,
    Figures(Figures),
    Failed(String),
}

/// No message is near this long; it only bounds what is read.
const LONGEST: usize = 64 << 10;

pub(crate) async fn send<T: Serialize>(stream: &mut SendStream, message: &T) -> anyhow::Result<()> {
    let bytes = postcard::to_stdvec(message)?;
    if bytes.len() > LONGEST {
        bail!("a message is too long to send");
    }
    stream
        .write_all(&(bytes.len() as u32).to_le_bytes())
        .await?;
    stream.write_all(&bytes).await?;
    Ok(())
}

pub(crate) async fn receive<T: DeserializeOwned>(stream: &mut RecvStream) -> anyhow::Result<T> {
    let mut length = [0; 4];
    stream.read_exact(&mut length).await?;
    let length = u32::from_le_bytes(length) as usize;
    if length > LONGEST {
        bail!("a message is too long");
    }
    let mut bytes = vec![0; length];
    stream.read_exact(&mut bytes).await?;
    postcard::from_bytes(&bytes).context("a message makes no sense")
}
