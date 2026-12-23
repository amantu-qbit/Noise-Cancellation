//! The loops the network spends its time in.

use crate::lanes::Lanes;

/// A rectangular view of floats in memory.
#[derive(Clone, Copy)]
pub(crate) struct View {
    pub(crate) at: *const f32,
    /// Floats from one row to the next, and from one column to the next.
    pub(crate) row: usize,
    pub(crate) column: usize,
}

/// What a matrix product is added to.
#[derive(Clone, Copy)]
pub(crate) enum Onto {
    /// The same numbers for every row.
    Row(*const f32),
    /// One row of numbers for each row, `usize` floats apart.
    Rows(*const f32, usize),
}

impl Onto {
    #[inline(always)]
    unsafe fn row(self, r: usize) -> *const f32 {
        match self {
            Onto::Row(at) => at,
            Onto::Rows(at, stride) => at.add(r * stride),
        }
    }
}

/// `c = onto + a * b` for `rows x inner` numbers in `a` and `inner x columns`
/// numbers in `b`, whose columns lie side by side. `columns` must be a
/// multiple of 16.
///
/// # Safety
/// All the memory described must be there, `c` must not overlap the rest
/// except `onto`, and the processor must have the instructions of `S`.
#[inline(always)]
pub(crate) unsafe fn multiply<S: Lanes>(
    (rows, inner, columns): (usize, usize, usize),
    a: View,
    b: View,
    onto: Onto,
    c: *mut f32,
    c_row: usize,
) {
    debug_assert!(columns.is_multiple_of(16) && b.column == 1);
    let mut column = 0;
    while column < columns {
        let wide = ((columns - column) / S::N).min(S::WIDE);
        let mut row = 0;
        while row < rows {
            let left = rows - row;
            macro_rules! tile {
                ($rows:literal, $wide:literal) => {{
                    let a = View {
                        at: a.at.add(row * a.row),
                        ..a
                    };
                    let b = View {
                        at: b.at.add(column),
                        ..b
                    };
                    tile::<S, $rows, $wide>(inner, a, b, onto, row, column, c, c_row);
                    $rows
                }};
            }
            // The largest block whose sums, a line of factors and one
            // number of `a` fit into the registers.
            row += match (S::REGISTERS, wide) {
                (32, 1) if left >= 16 => tile!(16, 1),
                (32, 3) if left >= 8 => tile!(8, 3),
                (32, 4) if left >= 4 => tile!(4, 4),
                (16, 2) if left >= 6 && left != 8 && S::FUSED => tile!(6, 2),
                (_, 1) if left >= 8 => tile!(8, 1),
                (_, 2) if left >= 4 => tile!(4, 2),
                (_, 1) => tile!(1, 1),
                (_, 2) if left >= 2 => tile!(2, 2),
                (_, 2) => tile!(1, 2),
                (_, 3) => tile!(1, 3),
                (_, _) => tile!(1, 4),
            };
        }
        column += wide * S::N;
    }
}

/// One block of [`multiply`] whose sums all stay in registers.
#[inline(always)]
#[allow(clippy::too_many_arguments)]
unsafe fn tile<S: Lanes, const ROWS: usize, const WIDE: usize>(
    inner: usize,
    a: View,
    b: View,
    onto: Onto,
    row: usize,
    column: usize,
    c: *mut f32,
    c_row: usize,
) {
    let mut sums = [[S::splat(0.0); WIDE]; ROWS];
    for r in 0..ROWS {
        for w in 0..WIDE {
            sums[r][w] = S::load(onto.row(row + r).add(column + w * S::N));
        }
    }
    for i in 0..inner {
        let line = b.at.add(i * b.row);
        let mut factors = [S::splat(0.0); WIDE];
        for w in 0..WIDE {
            factors[w] = S::load(line.add(w * S::N));
        }
        for r in 0..ROWS {
            let x = S::splat(*a.at.add(r * a.row + i * a.column));
            for w in 0..WIDE {
                sums[r][w] = x.mul_add(factors[w], sums[r][w]);
            }
        }
    }
    for r in 0..ROWS {
        for w in 0..WIDE {
            sums[r][w].store(c.add((row + r) * c_row + column + w * S::N));
        }
    }
}

/// `out = bias + x * weights` for one row `x`. The weights have `columns`
/// numbers per input, a multiple of 16.
///
/// # Safety
/// As for [`multiply`].
#[inline(always)]
pub(crate) unsafe fn apply<S: Lanes>(
    x: &[f32],
    columns: usize,
    weights: *const f32,
    bias: *const f32,
    out: *mut f32,
) {
    let mut column = 0;
    while column < columns {
        let left = (columns - column) / S::N;
        let (w, b, o) = (weights.add(column), bias.add(column), out.add(column));
        // Several independent sums, so that none waits for the one before.
        column += S::N
            * if left >= 4 {
                strip::<S, 4, 2>(x, columns, w, b, o)
            } else if left >= 2 {
                strip::<S, 2, 4>(x, columns, w, b, o)
            } else {
                strip::<S, 1, 8>(x, columns, w, b, o)
            };
    }
}

/// Returns how many registers of output it covered.
#[inline(always)]
unsafe fn strip<S: Lanes, const WIDE: usize, const CHAINS: usize>(
    x: &[f32],
    stride: usize,
    weights: *const f32,
    bias: *const f32,
    out: *mut f32,
) -> usize {
    let mut sums = [[S::splat(0.0); WIDE]; CHAINS];
    for w in 0..WIDE {
        sums[0][w] = S::load(bias.add(w * S::N));
    }
    let whole = x.len() / CHAINS;
    for group in 0..whole {
        for chain in 0..CHAINS {
            let i = group * CHAINS + chain;
            let factor = S::splat(*x.get_unchecked(i));
            for w in 0..WIDE {
                let weight = S::load(weights.add(i * stride + w * S::N));
                sums[chain][w] = factor.mul_add(weight, sums[chain][w]);
            }
        }
    }
    for i in whole * CHAINS..x.len() {
        let factor = S::splat(*x.get_unchecked(i));
        for w in 0..WIDE {
            let weight = S::load(weights.add(i * stride + w * S::N));
            sums[0][w] = factor.mul_add(weight, sums[0][w]);
        }
    }
    for w in 0..WIDE {
        let mut sum = sums[0][w];
        for chain in 1..CHAINS {
            sum = sum.add(sums[chain][w]);
        }
        sum.store(out.add(w * S::N));
    }
    WIDE
}
