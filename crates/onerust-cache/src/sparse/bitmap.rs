use std::collections::HashMap;
use std::sync::Arc;
use bitvec::prelude::*;
use onerust_graph::QuickXorPartial;
use tokio::sync::watch;

use crate::store::ChunkBitmapRecord;

pub type ChunkWatchRx = watch::Receiver<Option<Result<(), String>>>;
pub type ChunkWatchTx = watch::Sender<Option<Result<(), String>>>;

/// Per-file chunk hydration state + singleflight inflight map + incremental QuickXorHash accumulator.
pub struct ChunkBitmapState {
    pub e_tag: String,
    pub file_size: u64,
    pub chunk_size: u64,
    pub total_chunks: u64,
    pub verified: bool,
    pub bits: BitVec<u8, Lsb0>,
    pub partial_qxh: [u8; 20],
    pub dirty_updates: u64,
    pub inflight: HashMap<u64, Arc<ChunkWatchTx>>,
}

impl ChunkBitmapState {
    pub fn new(e_tag: String, file_size: u64, chunk_size: u64) -> Self {
        let total_chunks = if file_size == 0 {
            0
        } else {
            file_size.div_ceil(chunk_size)
        };
        let bits = bitvec![u8, Lsb0; 0; total_chunks as usize];
        Self {
            e_tag,
            file_size,
            chunk_size,
            total_chunks,
            verified: file_size == 0,
            bits,
            partial_qxh: [0u8; 20],
            dirty_updates: 0,
            inflight: HashMap::new(),
        }
    }

    pub fn from_record(
        e_tag: String,
        file_size: u64,
        chunk_size: u64,
        rec: ChunkBitmapRecord,
    ) -> Self {
        let total_chunks = if file_size == 0 {
            0
        } else {
            file_size.div_ceil(chunk_size)
        };
        let mut bits = BitVec::<u8, Lsb0>::from_vec(rec.bitmap_bytes);
        bits.resize(total_chunks as usize, false);
        Self {
            e_tag,
            file_size,
            chunk_size,
            total_chunks,
            verified: rec.verified,
            bits,
            partial_qxh: rec.partial_qxh,
            dirty_updates: 0,
            inflight: HashMap::new(),
        }
    }

    pub fn to_record(&self) -> ChunkBitmapRecord {
        ChunkBitmapRecord {
            verified: self.verified,
            total_chunks: self.total_chunks,
            partial_qxh: self.partial_qxh,
            bitmap_bytes: self.bits.as_raw_slice().to_vec(),
        }
    }

    pub fn is_ready(&self, chunk_idx: u64) -> bool {
        chunk_idx < self.total_chunks && self.bits[chunk_idx as usize]
    }

    pub fn all_ready(&self) -> bool {
        self.total_chunks == 0 || self.bits.count_ones() as u64 == self.total_chunks
    }

    pub fn resident_bytes(&self) -> u64 {
        let ones = self.bits.count_ones() as u64;
        if ones == 0 || self.total_chunks == 0 {
            return 0;
        }
        let last_idx = self.total_chunks - 1;
        if self.bits[last_idx as usize] {
            let full_chunks = ones - 1;
            let tail = self.file_size - last_idx * self.chunk_size;
            full_chunks * self.chunk_size + tail
        } else {
            ones * self.chunk_size
        }
    }

    pub fn chunk_bounds(&self, chunk_idx: u64) -> (u64, u64) {
        let start = chunk_idx * self.chunk_size;
        let end = ((chunk_idx + 1) * self.chunk_size)
            .min(self.file_size)
            .saturating_sub(1);
        (start, end)
    }

    /// Marks `chunk_idx` as ready and folds its partial QuickXorHash into `self.partial_qxh`
    /// exactly once (idempotent if already marked ready).
    pub fn mark_ready(&mut self, chunk_idx: u64, chunk_partial: Option<&QuickXorPartial>) {
        if chunk_idx >= self.total_chunks {
            return;
        }
        if !self.bits[chunk_idx as usize] {
            self.bits.set(chunk_idx as usize, true);
            self.dirty_updates += 1;
            if let Some(p) = chunk_partial {
                let raw = p.raw_state();
                for (dst, src) in self.partial_qxh.iter_mut().zip(raw.iter()) {
                    *dst ^= *src;
                }
            }
        }
        if let Some(tx) = self.inflight.remove(&chunk_idx) {
            let _ = tx.send(Some(Ok(())));
        }
    }

    /// Marks an inflight chunk as failed and wakes waiters.
    pub fn mark_failed(&mut self, chunk_idx: u64, err: String) {
        if let Some(tx) = self.inflight.remove(&chunk_idx) {
            let _ = tx.send(Some(Err(err)));
        }
    }

    /// Invalidates all chunks (e.g., on remote ETag change or hash mismatch).
    pub fn reset(&mut self, new_e_tag: String, new_size: u64) {
        self.e_tag = new_e_tag;
        self.file_size = new_size;
        self.total_chunks = if new_size == 0 {
            0
        } else {
            new_size.div_ceil(self.chunk_size)
        };
        self.verified = new_size == 0;
        self.bits.clear();
        self.bits.resize(self.total_chunks as usize, false);
        self.partial_qxh = [0u8; 20];
        self.dirty_updates = 0;
        for (_, tx) in self.inflight.drain() {
            let _ = tx.send(Some(Err("file version invalidated".to_string())));
        }
    }

    /// Computes final Base64 QuickXorHash from accumulated partial state (zero disk re-read).
    pub fn finalized_base64_qxh(&self) -> String {
        let mut out = self.partial_qxh;
        let len_bytes = self.file_size.to_le_bytes();
        for (dst, src) in out[12..20].iter_mut().zip(len_bytes.iter()) {
            *dst ^= *src;
        }
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD.encode(out)
    }

    /// Registers an inflight watcher for `chunk_idx`. Returns `(is_leader, receiver)`.
    pub fn acquire_inflight(&mut self, chunk_idx: u64) -> (bool, ChunkWatchRx) {
        if let Some(tx) = self.inflight.get(&chunk_idx) {
            return (false, tx.subscribe());
        }
        let (tx, rx) = watch::channel(None);
        self.inflight.insert(chunk_idx, Arc::new(tx));
        (true, rx)
    }
}
