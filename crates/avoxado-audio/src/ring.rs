// SPDX-License-Identifier: AGPL-3.0-or-later
//! Lock-free single-producer/single-consumer sample ring.
//!
//! The producer is the cpal audio callback; the consumer is the session
//! thread. The contract that justifies this type:
//!
//! - the **callback never allocates, locks or blocks** — `push` copies at
//!   most once through the ring and, on overrun, drops the whole chunk
//!   and counts it (the same drop-and-count honesty the channel had, now
//!   named precisely);
//! - positions are **monotonic frame indices**, never wrapped pointers:
//!   free space and contiguity fall out of a comparison, the buffer index
//!   is `position & mask` over a power-of-two capacity, and there is no
//!   ABA case to guard;
//! - exactly one producer thread and one consumer thread touch each
//!   cursor: the writer only advances `write_pos`, the reader only
//!   advances `read_pos`.

use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

/// One atomic cursor, padded to its own cache line so the producer's and
/// the consumer's writes never share (and thereby invalidate) a line.
#[repr(align(64))]
struct Cursor(AtomicUsize);

fn load(cursor: &Cursor, order: Ordering) -> usize {
    cursor.0.load(order)
}

fn store(cursor: &Cursor, value: usize, order: Ordering) {
    cursor.0.store(value, order);
}

/// A preallocated f32 ring shared by one audio-callback thread (producer)
/// and one pipeline thread (consumer). Capacity is rounded up to a power
/// of two so indexing is a mask.
///
/// The sample buffer sits in an [`UnsafeCell`] because both sides act
/// through `&self`. That is sound under this type's own contract, and
/// only under it: exactly one thread runs [`SpscRing::push`], exactly one
/// runs [`SpscRing::read`], and the cursor orderings below guarantee the
/// two threads' index windows never overlap — the consumer's window ends
/// at the `write_pos` it acquired (a producer release-store, taken after
/// those bytes were fully written), and the producer's window starts past
/// the `read_pos` it acquired (a consumer release-store, taken after
/// those bytes were fully copied out).
pub struct SpscRing {
    buf: UnsafeCell<Box<[f32]>>,
    /// Frames the buffer holds (next power of two ≥ the request). A
    /// plain field: reading it never needs to touch the cell.
    capacity: usize,
    mask: usize,
    write_pos: Cursor,
    read_pos: Cursor,
    /// Whole-chunk drops: `push` found the ring full and refused. Counted
    /// by the producer, read by the consumer.
    dropped: AtomicU64,
}

// Safety: per the contract on the struct — single producer, single
// consumer, slot access fenced by the acquire/release cursor pair.
unsafe impl Send for SpscRing {}
unsafe impl Sync for SpscRing {}

impl SpscRing {
    /// Allocate a ring holding at least `min_frames` samples. The actual
    /// capacity is the next power of two (masking needs it); a frame is
    /// one 16 kHz mono sample.
    pub fn new(min_frames: usize) -> Self {
        let capacity = min_frames.max(2).next_power_of_two();
        Self {
            buf: UnsafeCell::new(vec![0.0; capacity].into_boxed_slice()),
            capacity,
            mask: capacity - 1,
            write_pos: Cursor(AtomicUsize::new(0)),
            read_pos: Cursor(AtomicUsize::new(0)),
            dropped: AtomicU64::new(0),
        }
    }

    /// Ring capacity in frames (read side; the producer uses the field).
    #[allow(dead_code)] // part of the ring's own API; exercised by tests
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Frames currently buffered and not yet read (queue-depth telemetry).
    pub fn available(&self) -> usize {
        load(&self.write_pos, Ordering::Acquire) - load(&self.read_pos, Ordering::Relaxed)
    }

    /// How many `push` calls were refused because the ring was full.
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    /// Producer side: copy `samples` into the ring, all or nothing.
    /// Returns `false` (and counts a drop) when fewer than `samples.len()`
    /// frames are free. Never blocks, never allocates, never partial.
    pub fn push(&self, samples: &[f32]) -> bool {
        let write = load(&self.write_pos, Ordering::Relaxed);
        let read = load(&self.read_pos, Ordering::Acquire);
        if self.capacity - (write - read) < samples.len() {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            return false;
        }
        // Safety: [write, write+len) is ours — the acquired read_pos
        // proves the consumer has released everything below `write`.
        let buf = unsafe { &mut *self.buf.get() };
        for (offset, sample) in samples.iter().enumerate() {
            buf[(write + offset) & self.mask] = *sample;
        }
        store(&self.write_pos, write + samples.len(), Ordering::Release);
        true
    }

    /// Consumer side: copy up to `out.len()` buffered frames into `out`.
    /// Returns the number of frames copied (0 = nothing buffered).
    pub fn read(&self, out: &mut [f32]) -> usize {
        let read = load(&self.read_pos, Ordering::Relaxed);
        let write = load(&self.write_pos, Ordering::Acquire);
        let n = (write - read).min(out.len());
        // Safety: [read, read+n) is published by the producer's
        // release-store of write_pos, which we acquired above.
        let buf = unsafe { &*self.buf.get() };
        for (offset, slot) in out.iter_mut().take(n).enumerate() {
            *slot = buf[(read + offset) & self.mask];
        }
        store(&self.read_pos, read + n, Ordering::Release);
        n
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use std::sync::Arc;
    use std::thread;

    /// Capacity rounds up to a power of two and is honored exactly.
    #[test]
    fn capacity_is_power_of_two() {
        let ring = SpscRing::new(1000);
        assert_eq!(ring.capacity(), 1024);
        assert_eq!(SpscRing::new(1).capacity(), 2);
        assert_eq!(SpscRing::new(32_768).capacity(), 32_768);
    }

    /// Reads return the pushed sequence intact, including across the
    /// wrap-around boundary of the underlying buffer.
    #[test]
    fn sequence_survives_wraparound() {
        let ring = SpscRing::new(64);
        let mut pushed = Vec::new();
        let mut scratch = [0.0f32; 7]; // deliberately coprime with pushes
        let mut read_back = Vec::new();
        for round in 0..200 {
            let chunk: Vec<f32> = (round * 3..round * 3 + 3).map(|v| v as f32).collect();
            assert!(ring.push(&chunk));
            pushed.extend_from_slice(&chunk);
            loop {
                let n = ring.read(&mut scratch);
                if n == 0 {
                    break;
                }
                read_back.extend_from_slice(&scratch[..n]);
            }
        }
        assert_eq!(read_back, pushed);
        assert_eq!(ring.dropped(), 0);
    }

    /// A full ring refuses (and counts) the push instead of blocking or
    /// writing a partial chunk; the consumer still drains what fits.
    #[test]
    fn full_ring_drops_and_counts() {
        let ring = SpscRing::new(8);
        let ones = [1.0f32; 6];
        assert!(ring.push(&ones)); // 6/8 used
        assert!(!ring.push(&ones)); // 12 > 8: dropped, nothing written
        assert_eq!(ring.dropped(), 1);
        assert_eq!(ring.available(), 6);
        let mut out = [0.0f32; 8];
        assert_eq!(ring.read(&mut out), 6);
        assert!(out[..6].iter().all(|s| *s == 1.0));
        // Space is reclaimed once the reader advances.
        assert!(ring.push(&ones));
        assert_eq!(ring.dropped(), 1);
    }

    /// Reads never exceed what is buffered; an empty ring yields zero.
    #[test]
    fn read_never_overruns_available() {
        let ring = SpscRing::new(16);
        assert_eq!(ring.read(&mut [0.0f32; 16]), 0);
        assert!(ring.push(&[0.5f32; 3]));
        let mut out = [0.0f32; 16];
        assert_eq!(ring.read(&mut out), 3);
        assert_eq!(ring.read(&mut out), 0);
    }

    /// The real topology: one callback thread pushing, one pipeline
    /// thread reading — the concatenated stream must match, and drops
    /// only happen when the consumer deliberately stalls.
    #[test]
    fn two_threads_transfer_in_order() {
        let ring = Arc::new(SpscRing::new(1024));
        let producer = Arc::clone(&ring);
        let writer = thread::spawn(move || {
            for frame in 0..20_000u32 {
                let sample = frame as f32;
                // Small busy-wait: some pushes will hit a full ring only if
                // the consumer is slower; in-order transfer is the property.
                while !producer.push(&[sample]) {
                    thread::yield_now();
                }
            }
        });
        let reader = thread::spawn({
            let ring = Arc::clone(&ring);
            move || {
                let mut expected = 0.0f32;
                let mut out = [0.0f32; 100];
                let mut frames = 0usize;
                while frames < 20_000 {
                    let n = ring.read(&mut out);
                    for slot in &out[..n] {
                        assert_eq!(*slot, expected, "stream desynced at frame {frames}");
                        expected += 1.0;
                        frames += 1;
                    }
                    if n == 0 {
                        thread::yield_now();
                    }
                }
            }
        });
        writer.join().expect("writer panicked");
        reader.join().expect("reader panicked");
        assert_eq!(ring.available(), 0);
    }
}
