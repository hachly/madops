// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

type Matrix = Vec<Vec<bool>>;

struct Blocks {
    data: usize,
    count: usize,
    check: usize,
}

const MEDIUM: [(usize, usize, usize); 12] = [
    (16, 1, 10),
    (28, 1, 16),
    (44, 1, 26),
    (64, 2, 18),
    (86, 2, 24),
    (108, 4, 16),
    (124, 4, 18),
    (154, 4, 22),
    (182, 5, 22),
    (216, 5, 26),
    (254, 5, 30),
    (290, 8, 22),
];

const HIGH: [(usize, usize, usize); 18] = [
    (9, 1, 17),
    (16, 1, 28),
    (26, 2, 22),
    (36, 4, 16),
    (46, 4, 22),
    (60, 4, 28),
    (66, 5, 26),
    (86, 6, 26),
    (100, 8, 24),
    (122, 8, 28),
    (140, 11, 24),
    (158, 11, 28),
    (180, 16, 22),
    (197, 16, 24),
    (223, 18, 24),
    (253, 16, 30),
    (283, 19, 28),
    (313, 21, 28),
];

fn multiply(mut a: u8, mut b: u8) -> u8 {
    let mut product = 0;
    while b != 0 {
        if b & 1 != 0 {
            product ^= a;
        }
        a = (a << 1) ^ if a & 0x80 != 0 { 0x1d } else { 0 };
        b >>= 1;
    }
    product
}

fn polynomial(degree: usize) -> Vec<u8> {
    let mut generator = vec![1u8];
    let mut root = 1;
    for _ in 0..degree {
        generator.push(0);
        for i in (1..generator.len()).rev() {
            generator[i] ^= multiply(generator[i - 1], root);
        }
        root = multiply(root, 2);
    }
    generator
}

fn parity(bytes: &[u8], polynomial: &[u8]) -> Vec<u8> {
    let mut remainder = vec![0; polynomial.len() - 1];
    for byte in bytes {
        let leading = remainder[0] ^ byte;
        remainder.rotate_left(1);
        *remainder.last_mut().unwrap() = 0;
        for (r, coeff) in remainder.iter_mut().zip(&polynomial[1..]) {
            *r ^= multiply(*coeff, leading);
        }
    }
    remainder
}

fn codewords(text: &[u8], version: usize, blocks: Blocks) -> Vec<u8> {
    let mut bytes = vec![];
    let mut carry = 0x40;
    if version >= 10 {
        bytes.push(carry | (text.len() >> 12) as u8);
        carry = (text.len() >> 4) as u8 & 0xf0;
    }
    bytes.push(carry | (text.len() >> 4) as u8 & 0x0f);
    carry = (text.len() as u8) << 4;
    for &byte in text {
        bytes.push(carry | (byte >> 4));
        carry = byte << 4;
    }
    bytes.push(carry);
    bytes.extend(
        [0xec, 0x11]
            .into_iter()
            .cycle()
            .take(blocks.data - bytes.len()),
    );
    let generator = polynomial(blocks.check);
    let short = blocks.data / blocks.count;
    let first_long = blocks.count - blocks.data % blocks.count;
    let mut data = Vec::new();
    let mut checks = Vec::new();
    let mut pos = 0;
    for i in 0..blocks.count {
        let end = pos + short + usize::from(i >= first_long);
        data.push(&bytes[pos..end]);
        checks.push(parity(&bytes[pos..end], &generator));
        pos = end;
    }
    let mut out = Vec::new();
    for i in 0..=short {
        out.extend(data.iter().filter_map(|part| part.get(i)).copied());
    }
    for i in 0..blocks.check {
        out.extend(checks.iter().map(|part| part[i]));
    }
    out
}

fn bch(data: usize, shift: usize, divisor: usize) -> usize {
    let mut rest = data << shift;
    while rest >= 1 << shift {
        rest ^= divisor << (rest.ilog2() as usize - shift);
    }
    (data << shift) | rest
}

fn masked(pattern: usize, r: usize, c: usize) -> bool {
    match pattern {
        0 => (r + c) % 2 == 0,
        1 => r % 2 == 0,
        2 => c % 3 == 0,
        3 => (r + c) % 3 == 0,
        4 => (r / 2 + c / 3) % 2 == 0,
        5 => r * c % 2 + r * c % 3 == 0,
        6 => (r * c % 2 + r * c % 3) % 2 == 0,
        _ => (r * c % 3 + (r + c) % 2) % 2 == 0,
    }
}

fn layout(version: usize, high: bool, mask: usize, data: &[u8], trial: bool) -> Matrix {
    let n = version * 4 + 17;
    let mut cells = vec![vec![None; n]; n];
    for (y, x) in [(3, 3), (3, n - 4), (n - 4, 3)] {
        for r in y.saturating_sub(4)..=(y + 4).min(n - 1) {
            for c in x.saturating_sub(4)..=(x + 4).min(n - 1) {
                cells[r][c] = Some(matches!(r.abs_diff(y).max(c.abs_diff(x)), 0 | 1 | 3));
            }
        }
    }
    if version > 1 {
        let count = 2 + version / 7;
        let step = ((n - 13).div_ceil(2 * (count - 1))) * 2;
        let centers: Vec<_> = std::iter::once(6)
            .chain((0..count - 1).rev().map(|i| n - 7 - i * step))
            .collect();
        for &y in &centers {
            for &x in &centers {
                if cells[y][x].is_some() {
                    continue;
                }
                for r in y - 2..=y + 2 {
                    for c in x - 2..=x + 2 {
                        cells[r][c] = Some(r.abs_diff(y).max(c.abs_diff(x)) != 1);
                    }
                }
            }
        }
    }
    for i in 8..n - 8 {
        cells[6][i].get_or_insert(i % 2 == 0);
        cells[i][6].get_or_insert(i % 2 == 0);
    }
    let format = bch(if high { 16 | mask } else { mask }, 10, 0x537) ^ 0x5412;
    for i in 0..15 {
        let bit = Some(!trial && format >> i & 1 != 0);
        let r = match i {
            0..=5 => i,
            6..=7 => i + 1,
            _ => n - 15 + i,
        };
        let c = match i {
            0..=7 => n - i - 1,
            8 => 7,
            _ => 14 - i,
        };
        cells[r][8] = bit;
        cells[8][c] = bit;
    }
    cells[n - 8][8] = Some(!trial);
    if version >= 7 {
        let bits = bch(version, 12, 0x1f25);
        for i in 0..18 {
            let bit = Some(!trial && bits >> i & 1 != 0);
            cells[i / 3][n - 11 + i % 3] = bit;
            cells[n - 11 + i % 3][i / 3] = bit;
        }
    }
    let mut index = 0;
    let mut up = true;
    let mut col = n - 1;
    while col > 0 {
        if col == 6 {
            col -= 1;
        }
        for i in 0..n {
            let r = if up { n - 1 - i } else { i };
            for c in [col, col - 1] {
                if cells[r][c].is_none() {
                    let dark = data
                        .get(index / 8)
                        .is_some_and(|b| (b >> (7 - index % 8)) & 1 != 0);
                    cells[r][c] = Some(dark ^ masked(mask, r, c));
                    index += 1;
                }
            }
        }
        up = !up;
        col = col.saturating_sub(2);
    }
    cells
        .into_iter()
        .map(|row| row.into_iter().map(Option::unwrap).collect())
        .collect()
}

fn penalty(cells: &Matrix) -> f64 {
    let n = cells.len();
    let mut score = 0;
    let mut dark = 0;
    let finder = [true, false, true, true, true, false, true];
    for r in 0..n {
        for c in 0..n {
            let bit = cells[r][c];
            dark += usize::from(bit);
            let mut same = 0;
            for row in &cells[r.saturating_sub(1)..=(r + 1).min(n - 1)] {
                same += row[c.saturating_sub(1)..=(c + 1).min(n - 1)]
                    .iter()
                    .filter(|&&v| v == bit)
                    .count();
            }
            if same > 6 {
                score += same - 3;
            }
            if r + 1 < n
                && c + 1 < n
                && cells[r + 1][c] == bit
                && cells[r][c + 1] == bit
                && cells[r + 1][c + 1] == bit
            {
                score += 3;
            }
            if c + 7 <= n && cells[r][c..c + 7] == finder {
                score += 40;
            }
            if r + 7 <= n && (0..7).all(|i| cells[r + i][c] == finder[i]) {
                score += 40;
            }
        }
    }
    score as f64 + (100.0 * dark as f64 / n as f64 / n as f64 - 50.0).abs() / 5.0 * 10.0
}

pub fn encode(text: &str, high: bool) -> Option<Matrix> {
    let levels = if high { &HIGH[..] } else { &MEDIUM[..] };
    let (i, &(data, count, check)) = levels
        .iter()
        .enumerate()
        .find(|(i, level)| text.len() + if *i < 9 { 2 } else { 3 } <= level.0)?;
    let version = i + 1;
    let bytes = codewords(text.as_bytes(), version, Blocks { data, count, check });
    let (mask, _) = (0..8)
        .map(|m| (m, penalty(&layout(version, high, m, &bytes, true))))
        .min_by(|a, b| a.1.total_cmp(&b.1))?;
    Some(layout(version, high, mask, &bytes, false))
}

pub fn svg(cells: &[Vec<bool>], foreground: &str, background: &str) -> Vec<u8> {
    use std::fmt::Write;
    const SIZE: usize = 512;
    let span = cells.len() + 8;
    let mut path = String::new();
    for (y, row) in cells.iter().enumerate() {
        for (x, &dark) in row.iter().enumerate() {
            if !dark {
                continue;
            }
            let (x, y) = (x + 4, y + 4);
            write!(path, "M{x} {y}h1v1h-1z").unwrap();
        }
    }
    format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="{SIZE}" height="{SIZE}" viewBox="0 0 {span} {span}" shape-rendering="crispEdges"><rect width="{span}" height="{span}" fill="{}"/><path d="{path}" fill="{}"/></svg>"#,background,foreground).into_bytes()
}
