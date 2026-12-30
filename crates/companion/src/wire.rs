//! What the two sides say. The phone opens a stream for each question: a
//! length and an [`Ask`], answered by lengths and [`Answer`]s. After
//! [`Answer::Bytes`] the film's bytes follow until its end, as fast as the
//! phone takes them; it stops the stream when it wants another place.
use anyhow::{Context, bail};
use iroh::endpoint::{RecvStream, SendStream};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::{Computer, Figures, Subtitle};

/// The number is the protocol's version.
pub(crate) const ALPN: &[u8] = b"torflix/home/1";

/// The computer closes the connection with it to a phone it does not know,
/// or no longer.
pub(crate) const NOT_ALLOWED: u32 = 1;
/// A stream of bytes ends with it when the film cannot be read further.
pub(crate) const UNREADABLE: u32 = 2;

#[derive(Debug, Serialize, Deserialize)]
pub(crate) enum Ask {
    /// The only question a phone may ask that is not paired yet.
    Pair {
        secret: [u8; 16],
        name: String,
    },
    /// Where the computer is now, and its name.
    Hello,
    /// The app's own question.
    Talk(Vec<u8>),
    /// Open a film, in the app's own words.
    Open(Vec<u8>),
    /// Its bytes from this offset on. The `main` reader is the player's own.
    Read {
        film: u64,
        offset: u64,
        main: bool,
    },
    Figures {
        film: u64,
        starving: bool,
    },
    /// The subtitle files that came with it, answered by one `Subtitle` for
    /// each and then `Done`.
    Subtitles {
        film: u64,
    },
    /// Nobody reads the film any more.
    Leave {
        film: u64,
    },
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) enum Answer {
    /// To `Pair` and `Hello`.
    Computer(Computer),
    /// One of the app's own answers to `Talk`. More may follow.
    Part(Vec<u8>),
    /// There is no more to say, and nothing went wrong.
    Done,
    Film {
        film: u64,
        name: String,
        size: u64,
    },
    Bytes,
    Figures(Figures),
    Subtitle(Subtitle),
    /// The computer let go of this film, or was started anew.
    NotOpen,
    Failed(String),
}

/// What anyone at all may make the computer read.
pub(crate) const SHORT: usize = 4 << 10;
/// What a paired phone and the computer may say at once: a torrent's
/// metadata is up to 16 MiB.
pub(crate) const LONG: usize = 24 << 20;

pub(crate) async fn send<T: Serialize>(stream: &mut SendStream, message: &T) -> anyhow::Result<()> {
    let bytes = postcard::to_stdvec(message)?;
    if bytes.len() > LONG {
        bail!("a message is too long to send");
    }
    stream
        .write_all(&(bytes.len() as u32).to_le_bytes())
        .await?;
    stream.write_all(&bytes).await?;
    Ok(())
}

pub(crate) async fn receive<T: DeserializeOwned>(
    stream: &mut RecvStream,
    longest: usize,
) -> anyhow::Result<T> {
    let mut length = [0; 4];
    stream.read_exact(&mut length).await?;
    let length = u32::from_le_bytes(length) as usize;
    if length > longest {
        bail!("a message is too long");
    }
    let mut bytes = vec![0; length];
    stream.read_exact(&mut bytes).await?;
    postcard::from_bytes(&bytes).context("a message makes no sense")
}
