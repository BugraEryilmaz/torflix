//! Reading what is on disk already of a file that is being streamed, beside
//! the stream. The stream's own reader waits for the pieces it lacks and has
//! them fetched; this one fails there instead, so looking at another part of
//! the file never changes what the swarm is asked for.
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::Weak;

use librqbit::ManagedTorrent;

use crate::webseed::{Layout, Tree, WebSeed};

/// Who knows which pieces are written and checked. The stream's engine owns
/// both: once it has stopped, there is nothing left to read by.
#[derive(Clone)]
pub(crate) enum Pieces {
    Swarm(Weak<ManagedTorrent>),
    Web(Weak<WebSeed>),
}

impl Pieces {
    pub fn has(&self, piece: u32) -> bool {
        match self {
            Self::Swarm(torrent) => torrent.upgrade().is_some_and(|t| t.has_piece(piece)),
            Self::Web(seed) => seed.upgrade().is_some_and(|s| s.has(piece)),
        }
    }
}

/// One file of a torrent, as far as it is on disk. See [`crate::Engine::held`].
pub struct Held {
    pieces: Pieces,
    layout: Layout,
    index: usize,
    folder: Tree,
    position: u64,
}

impl Held {
    pub(crate) fn new(pieces: Pieces, layout: Layout, index: usize, folder: &Path) -> Self {
        Self {
            pieces,
            layout,
            index,
            folder: Tree::new(folder, false),
            position: 0,
        }
    }

    /// The file's own name.
    pub fn name(&self) -> String {
        let path = &self.layout.files[self.index].path;
        path.last().cloned().unwrap_or_default()
    }

    /// The file's whole length, whatever is here of it.
    pub fn size(&self) -> u64 {
        self.layout.files[self.index].len
    }
}

impl Read for Held {
    /// Up to the end of the piece at the read position. Fails when that
    /// piece is not here.
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let left = self.size().saturating_sub(self.position);
        if left == 0 || buf.is_empty() {
            return Ok(0);
        }
        let at = self.layout.files[self.index].offset + self.position;
        let piece = (at / self.layout.piece_length) as u32;
        if !self.pieces.has(piece) {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "this part of the file is not here yet",
            ));
        }
        let (_, end) = self.layout.piece_range(piece);
        let count = (end - at).min(left).min(buf.len() as u64) as usize;
        self.folder
            .read_at(&self.layout, self.index, self.position, &mut buf[..count])?;
        self.position += count as u64;
        Ok(count)
    }
}

impl Seek for Held {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let to = match to {
            SeekFrom::Start(at) => Some(at),
            SeekFrom::End(by) => self.size().checked_add_signed(by),
            SeekFrom::Current(by) => self.position.checked_add_signed(by),
        };
        self.position = to.ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
        Ok(self.position)
    }
}
