//! Cola de trozos pendientes de transcribir (F5-U07): sale el de menor desfase y, a igual desfase,
//! el que llegó antes. Tiene un tope de memoria: lo que no cabe se tira y se apunta su desfase.

use std::cmp::{Ordering, Reverse};
use std::collections::BinaryHeap;
use std::time::Duration;

use super::Segment;

/// Tope de audio en la cola: 200 MiB contados como muestras × 4 (≈ 55 min de audio a 16 kHz).
pub const CAP_BYTES: usize = 200 * 1024 * 1024;

/// Un trozo que no cupo; su desfase es para la línea `dropped_line`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Dropped {
    pub offset: Duration,
}

struct Entry {
    seq: u64,
    seg: Segment,
}

impl Entry {
    fn key(&self) -> (Duration, u64) {
        (self.seg.offset, self.seq)
    }
}

impl PartialEq for Entry {
    fn eq(&self, other: &Self) -> bool {
        self.key() == other.key()
    }
}

impl Eq for Entry {}

impl PartialOrd for Entry {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Entry {
    fn cmp(&self, other: &Self) -> Ordering {
        self.key().cmp(&other.key())
    }
}

/// Montículo de mínimos por `(offset, orden de llegada)`.
pub struct MeetQueue {
    heap: BinaryHeap<Reverse<Entry>>,
    seq: u64,
    bytes: usize,
    cap: usize,
}

impl Default for MeetQueue {
    fn default() -> MeetQueue {
        MeetQueue::with_cap(CAP_BYTES)
    }
}

fn size(seg: &Segment) -> usize {
    seg.audio.len().saturating_mul(4)
}

impl MeetQueue {
    #[must_use]
    pub fn new() -> MeetQueue {
        MeetQueue::default()
    }

    /// Con otro tope de bytes (las pruebas; en producción, `new`).
    #[must_use]
    pub fn with_cap(cap: usize) -> MeetQueue {
        MeetQueue {
            heap: BinaryHeap::new(),
            seq: 0,
            bytes: 0,
            cap,
        }
    }

    /// Guarda el trozo; si con él se pasa del tope (`CAP_BYTES`), lo suelta y devuelve `Dropped`.
    pub fn push(&mut self, seg: Segment) -> Result<(), Dropped> {
        let bytes = self.bytes.saturating_add(size(&seg));
        if bytes > self.cap {
            return Err(Dropped { offset: seg.offset });
        }
        self.bytes = bytes;
        self.heap.push(Reverse(Entry { seq: self.seq, seg }));
        self.seq = self.seq.wrapping_add(1);
        Ok(())
    }

    /// El trozo de menor desfase.
    pub fn pop(&mut self) -> Option<Segment> {
        let Reverse(entry) = self.heap.pop()?;
        self.bytes = self.bytes.saturating_sub(size(&entry.seg));
        Some(entry.seg)
    }

    /// Trozos guardados.
    #[must_use]
    pub fn pending(&self) -> usize {
        self.heap.len()
    }

    /// Bytes de audio guardados (muestras × 4).
    #[must_use]
    pub fn bytes(&self) -> usize {
        self.bytes
    }
}
