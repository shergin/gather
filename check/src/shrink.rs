//! A failing case made smaller.

use std::cell::Cell;

/// The smallest string of bytes that was found for which `fails` still holds, starting from
/// `bytes`. Blocks are deleted or set to zero, then single bytes are lowered, over and over. When
/// that does not help any more, a byte is lowered and a few after it are deleted at once: a byte
/// is often a count, and the bytes of what it counts follow it. The search ends when nothing helps
/// or `fails` was asked `budget` times.
pub fn shrink(bytes: &[u8], budget: usize, mut fails: impl FnMut(&[u8]) -> bool) -> Vec<u8> {
    let mut best = bytes.to_vec();
    let left = Cell::new(budget);
    let mut attempt = |best: &mut Vec<u8>, candidate: Vec<u8>| {
        if left.get() == 0 || candidate == *best {
            return false;
        }
        left.set(left.get() - 1);
        let better = fails(&candidate);
        if better {
            *best = candidate;
        }
        better
    };
    loop {
        let before = best.clone();
        let mut size = best.len().div_ceil(2);
        while size > 0 {
            // From the back, so that a deletion does not move what is still to be looked at.
            let mut end = best.len();
            while end > 0 {
                let start = end.saturating_sub(size);
                let mut shorter = best.clone();
                shorter.drain(start..end);
                if !attempt(&mut best, shorter) {
                    let mut zeroed = best.clone();
                    zeroed[start..end].fill(0);
                    attempt(&mut best, zeroed);
                }
                end = start.min(best.len());
            }
            size /= 2;
        }
        for at in 0..best.len() {
            let mut step = best[at];
            while step > 0 {
                let mut lower = best.clone();
                lower[at] -= step;
                if attempt(&mut best, lower) {
                    step = step.min(best[at]);
                } else {
                    step /= 2;
                }
            }
        }
        if best == before {
            'pairs: for at in 0..best.len() {
                for lower in [0, best[at] / 2, best[at].saturating_sub(1)] {
                    for (from, size) in (at + 1..best.len()).flat_map(|from| (1..=MOST_DELETED).map(move |size| (from, size))) {
                        if left.get() == 0 {
                            return best;
                        }
                        if best[at] == 0 || from + size > best.len() {
                            continue;
                        }
                        let mut candidate = best.clone();
                        candidate[at] = lower;
                        candidate.drain(from..from + size);
                        if attempt(&mut best, candidate) {
                            break 'pairs;
                        }
                    }
                }
            }
        }
        if best == before {
            return best;
        }
    }
}

/// How many bytes are deleted together with lowering another one.
const MOST_DELETED: usize = 12;
