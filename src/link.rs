//! Lock-free path from the input callback to the output callback, for playing live.

use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering::*};

const SIZE: usize = 1 << 14;

/// Single producer (input stream), single consumer (output stream). Positions only ever grow.
pub struct Link {
    slots: Vec<AtomicU32>,
    written: AtomicUsize,
    read: AtomicUsize,
    /// Largest input block seen: how much the input delivers at once.
    block: AtomicUsize,
    /// Input peak since the UI last asked, f32 bits.
    peak: AtomicU32,
}

impl Link {
    pub fn new() -> Self {
        Link {
            slots: (0..SIZE).map(|_| AtomicU32::new(0)).collect(),
            written: AtomicUsize::new(0),
            read: AtomicUsize::new(0),
            block: AtomicUsize::new(0),
            peak: AtomicU32::new(0),
        }
    }

    /// Input callback.
    pub fn push(&self, samples: impl ExactSizeIterator<Item = f32>) {
        let n = samples.len();
        self.block.fetch_max(n, Relaxed);
        let w = self.written.load(Relaxed);
        // Full means nobody is listening: drop the block, the reader resyncs on its own.
        if n > SIZE - w.wrapping_sub(self.read.load(Acquire)) {
            return;
        }
        let mut peak = 0f32;
        for (i, x) in samples.enumerate() {
            self.slots[w.wrapping_add(i) % SIZE].store(x.to_bits(), Relaxed);
            peak = peak.max(x.abs());
        }
        self.written.store(w.wrapping_add(n), Release);
        // Positive floats order like their bits.
        self.peak.fetch_max(peak.to_bits(), Relaxed);
    }

    pub fn take_peak(&self) -> f32 {
        f32::from_bits(self.peak.swap(0, Relaxed))
    }
}

/// Output side. Waits for a small cushion before playing, and drops old audio if it falls behind,
/// so the delay stays short even when input and output run on different clocks.
#[derive(Default)]
pub struct Reader {
    primed: bool,
}

impl Reader {
    /// Call once per output callback with its length; returns how many samples `next` may take.
    pub fn begin(&mut self, link: &Link, n: usize) -> usize {
        let cushion = (n.max(link.block.load(Relaxed)) * 2).min(SIZE / 2);
        let r = link.read.load(Relaxed);
        let mut ready = link.written.load(Acquire).wrapping_sub(r);
        if ready > cushion * 2 || (!self.primed && ready > cushion) {
            link.read.store(r.wrapping_add(ready - cushion), Release);
            ready = cushion;
        }
        self.primed = ready >= if self.primed { n } else { cushion.max(1) };
        if self.primed { n } else { 0 }
    }

    pub fn next(&self, link: &Link) -> f32 {
        let r = link.read.load(Relaxed);
        let x = f32::from_bits(link.slots[r % SIZE].load(Relaxed));
        link.read.store(r.wrapping_add(1), Release);
        x
    }

    /// Not listening: throw away what arrived.
    pub fn skip(&mut self, link: &Link) {
        self.primed = false;
        link.read.store(link.written.load(Acquire), Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Input counts 1, 2, 3…; returns the output blocks.
    fn play(rounds: usize, in_len: impl Fn(usize) -> usize, out_len: usize) -> Vec<f32> {
        let (link, mut reader) = (Link::new(), Reader::default());
        let (mut t, mut out) = (0, vec![]);
        for i in 0..rounds {
            let n = in_len(i);
            link.push((0..n).map(|k| (t + k + 1) as f32));
            t += n;
            let ready = reader.begin(&link, out_len);
            out.extend((0..out_len).map(|k| if k < ready { reader.next(&link) } else { 0.0 }));
        }
        out
    }

    #[test]
    fn passes_every_sample_in_order() {
        // Different block sizes, same average rate, and enough rounds to wrap the buffer.
        for (a, b, out_len) in [(128, 128, 128), (256, 0, 128), (100, 156, 128), (480, 480, 480)] {
            let out = play(1000, |i| if i % 2 == 0 { a } else { b }, out_len);
            let start = out.iter().position(|&x| x > 0.0).unwrap();
            assert!(start <= 4 * out_len, "starts at {start}");
            assert!(out[start..].windows(2).all(|w| w[1] == w[0] + 1.0), "{a}/{b}/{out_len}");
        }
    }

    #[test]
    fn delay_stays_bounded_when_clocks_drift() {
        // Input 5% faster than output: it must skip ahead, not lag more and more.
        let out = play(5000, |_| 134, 128);
        let behind = 5000.0 * 134.0 - out.last().unwrap();
        assert!(behind < 134.0 * 5.0, "{behind} samples behind");
        // Input 5% slower: gaps, then recovery.
        let out = play(5000, |_| 122, 128);
        assert!(5000.0 * 122.0 - out.iter().copied().fold(0.0, f32::max) < 122.0 * 5.0);
    }

    #[test]
    fn recovers_after_nobody_listened() {
        let (link, mut reader) = (Link::new(), Reader::default());
        for _ in 0..1000 {
            link.push([0.5; 128].into_iter());
        }
        assert_eq!(link.take_peak(), 0.5);
        reader.skip(&link);
        assert_eq!(reader.begin(&link, 128), 0);
        link.push([0.25; 128].into_iter());
        link.push([0.25; 128].into_iter());
        assert_eq!(reader.begin(&link, 128), 128);
        assert_eq!(reader.next(&link), 0.25);
    }
}
