use crate::{api::TorrentIdOrHash, bitv::BitV, type_aliases::BF};

#[async_trait::async_trait]
pub trait BitVFactory: Send + Sync {
    async fn load(&self, id: TorrentIdOrHash) -> anyhow::Result<Option<Box<dyn BitV>>>;
    async fn clear(&self, id: TorrentIdOrHash) -> anyhow::Result<()>;
    async fn store_initial_check(
        &self,
        id: TorrentIdOrHash,
        b: BF,
    ) -> anyhow::Result<Box<dyn BitV>>;
}

pub struct NonPersistentBitVFactory {}

#[async_trait::async_trait]
impl BitVFactory for NonPersistentBitVFactory {
    async fn load(&self, _: TorrentIdOrHash) -> anyhow::Result<Option<Box<dyn BitV>>> {
        Ok(None)
    }

    async fn clear(&self, _id: TorrentIdOrHash) -> anyhow::Result<()> {
        Ok(())
    }

    async fn store_initial_check(
        &self,
        _id: TorrentIdOrHash,
        b: BF,
    ) -> anyhow::Result<Box<dyn BitV>> {
        Ok(Box::new(b))
    }
}

/// Torflix: the pieces a torrent had when its files were last closed, as the
/// embedder kept them (see `vendor/README.md`). A torrent whose bitfield was
/// offered is not hashed from end to end when it is added: the bitfield is
/// taken, and a few of the pieces it claims are checked. An offer is used
/// once. Nothing is stored here: the embedder reads a stopped torrent's
/// pieces with `ManagedTorrent::paused_have`.
#[derive(Default)]
pub struct OfferedBitVFactory {
    offered: std::sync::Mutex<std::collections::HashMap<librqbit_core::Id20, Vec<u8>>>,
}

impl OfferedBitVFactory {
    /// The bitfield's bytes for the torrent that is added next under this
    /// info hash.
    pub fn offer(&self, info_hash: librqbit_core::Id20, have: Vec<u8>) {
        self.offered.lock().unwrap().insert(info_hash, have);
    }

    /// Take an offer back, if the torrent has not used it.
    pub fn withdraw(&self, info_hash: librqbit_core::Id20) -> Option<Vec<u8>> {
        self.offered.lock().unwrap().remove(&info_hash)
    }
}

#[async_trait::async_trait]
impl BitVFactory for OfferedBitVFactory {
    async fn load(&self, id: TorrentIdOrHash) -> anyhow::Result<Option<Box<dyn BitV>>> {
        let TorrentIdOrHash::Hash(info_hash) = id else {
            return Ok(None);
        };
        let Some(bytes) = self.withdraw(info_hash) else {
            return Ok(None);
        };
        let have: BF = bitvec::vec::BitVec::from_vec(bytes).into_boxed_bitslice();
        Ok(Some(Box::new(have)))
    }

    async fn clear(&self, id: TorrentIdOrHash) -> anyhow::Result<()> {
        if let TorrentIdOrHash::Hash(info_hash) = id {
            self.withdraw(info_hash);
        }
        Ok(())
    }

    async fn store_initial_check(
        &self,
        _id: TorrentIdOrHash,
        b: BF,
    ) -> anyhow::Result<Box<dyn BitV>> {
        Ok(Box::new(b))
    }
}
