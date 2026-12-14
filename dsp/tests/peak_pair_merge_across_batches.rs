// SPDX-License-Identifier: GPL-2.0-or-later

//! A peak envelope of aligned records retains each column's lowest and highest
//! native code. Reduction across record batches must not change either rail.

use oos_dsp::kernels::lane_extremes;

type Planes = (Vec<u16>, Vec<u16>);

// Records contain alternating low/high codes for each column, in record order.
// Reduce the same lanes with the portable native-code kernel for each batch.
fn batch(words: &[u16], columns: usize, first: usize, past: usize) -> Planes {
    let stride = 2 * columns;
    let (mut lo, mut hi) = (vec![0; stride], vec![0; stride]);
    lane_extremes(words, stride, first, past, &mut lo, &mut hi);
    (lo.into_iter().step_by(2).collect(), hi.into_iter().skip(1).step_by(2).collect())
}

// The proposed batch composition law, not a separate production kernel.
fn merge(mut a: Planes, b: &Planes) -> Planes {
    for (x, y) in a.0.iter_mut().zip(&b.0) {
        *x = (*x).min(*y);
    }
    for (x, y) in a.1.iter_mut().zip(&b.1) {
        *x = (*x).max(*y);
    }
    a
}

// Independent scalar oracle: visit each pair, not the kernel's lanes.
fn single_pass(words: &[u16], columns: usize) -> Planes {
    let mut rails = (vec![u16::MAX; columns], vec![u16::MIN; columns]);
    for record in words.chunks_exact(2 * columns) {
        for (column, pair) in record.as_chunks::<2>().0.iter().enumerate() {
            rails.0[column] = rails.0[column].min(pair[0]);
            rails.1[column] = rails.1[column].max(pair[1]);
        }
    }
    rails
}

fn next(seed: &mut u32) -> u32 {
    *seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
    *seed
}

#[test]
fn every_record_boundary_preserves_both_rails() {
    let mut seed = 0x2b82_c901;
    for columns in [1, 2, 4, 17, 63] {
        for records in [0, 1, 2, 7, 8, 9, 33] {
            let mut words = Vec::new();
            for _ in 0..records * columns {
                let a = (next(&mut seed) >> 16) as u16;
                let b = (next(&mut seed) >> 16) as u16;
                words.extend([a.min(b), a.max(b)]);
            }
            if records > 1 {
                // Extremes in different records and columns must survive the merge.
                words[0] = u16::MIN;
                let last = words.len() - 1;
                words[last] = u16::MAX;
            }
            let expected = single_pass(&words, columns);
            assert_eq!(batch(&words, columns, 0, records), expected);
            for split in 0..=records {
                let a = batch(&words, columns, 0, split);
                let b = batch(&words, columns, split, records);
                assert_eq!(merge(a.clone(), &b), expected, "columns={columns}, records={records}, split={split}");
                assert_eq!(merge(b, &a), expected);
            }
            // Repeated boundaries are intentional: the empty plane is the identity.
            for _ in 0..32 {
                let x = next(&mut seed) as usize % (records + 1);
                let y = next(&mut seed) as usize % (records + 1);
                let (x, y) = (x.min(y), x.max(y));
                let parts =
                    [batch(&words, columns, 0, x), batch(&words, columns, x, y), batch(&words, columns, y, records)];
                for [i, j, k] in [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]] {
                    let (a, b, c) = (&parts[i], &parts[j], &parts[k]);
                    assert_eq!(merge(merge(a.clone(), b), c), expected);
                    assert_eq!(merge(a.clone(), &merge(b.clone(), c)), expected);
                }
            }
        }
    }
}
