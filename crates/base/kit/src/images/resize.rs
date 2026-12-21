// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use image::Rgba;
use std::f64::consts::PI;

use super::Pixels;

const SCALE: i32 = 4096;

struct Cubic {
    indices: [usize; 4],
    weights: [i32; 4],
}

impl Cubic {
    fn at(x: u32, width: u32, target: u32) -> Self {
        let pos = f64::from(x) * f64::from(width) / f64::from(target) - 0.5;
        let i = pos.floor() as i64;
        let t = ((pos - i as f64) * 64.0).round() / 64.0;
        let weights = [
            (-0.5 * t + 1.0) * t * t - 0.5 * t,
            1.0 + (1.5 * t - 2.5) * t * t,
            ((-1.5 * t + 2.0) * t + 0.5) * t,
            (0.5 * t - 0.5) * t * t,
        ]
        .map(|k| (k * f64::from(SCALE)) as i32);
        let indices = [-1, 0, 1, 2].map(|offset| (i + offset).clamp(0, i64::from(width) - 1) as usize);
        Self { indices, weights }
    }
}

fn cubic_row(input: &[u8], filters: &[Cubic], output: &mut [[i16; 4]]) {
    for (f, pixel) in filters.iter().zip(output) {
        let [a, b, c, d] = f.indices.map(|x| &input[x * 4..x * 4 + 4]);
        let [p, q, r, s] = f.weights;
        for k in 0..4 {
            let v = p * i32::from(a[k]) + q * i32::from(b[k]) + r * i32::from(c[k]) + s * i32::from(d[k]);
            pixel[k] = ((v + SCALE / 2) >> 12) as i16;
        }
    }
}

fn enlarge(input: &Pixels, w: u32, h: u32) -> Pixels {
    let mut out = Pixels::new(w, h);
    let stride = input.width() as usize * 4;
    for start in (0..w).step_by(2048) {
        let end = w.min(start + 2048);
        let filters: Vec<_> = (start..end).map(|x| Cubic::at(x, input.width(), w)).collect();
        let mut rows: [Vec<[i16; 4]>; 4] = std::array::from_fn(|_| vec![[0; 4]; filters.len()]);
        let mut previous = [usize::MAX; 4];
        for y in 0..h {
            let f = Cubic::at(y, input.height(), h);
            for iy in f.indices {
                let slot = iy % 4;
                if previous[slot] != iy {
                    cubic_row(&input.as_raw()[iy * stride..(iy + 1) * stride], &filters, &mut rows[slot]);
                    previous[slot] = iy;
                }
            }
            let [a, b, c, d] = f.indices.map(|row| &rows[row % 4]);
            let [p, q, r, s] = f.weights;
            let offset = (y as usize * w as usize + start as usize) * 4;
            for (x, pixel) in out.as_mut()[offset..offset + filters.len() * 4].chunks_exact_mut(4).enumerate() {
                for k in 0..4 {
                    let v = p * i32::from(a[x][k]) + q * i32::from(b[x][k]) + r * i32::from(c[x][k]) + s * i32::from(d[x][k]);
                    pixel[k] = ((v + SCALE / 2) >> 12).clamp(0, 255) as u8;
                }
            }
        }
    }
    out
}

fn lanczos(scale: f64, phase: usize) -> Vec<i32> {
    let radius = (3. * scale).ceil() as i32;
    let weights: Vec<_> = (-radius..=radius)
        .map(|i| {
            let x = (f64::from(i) - phase as f64 / 64.) / scale;
            if x == 0. {
                1.
            } else if x.abs() >= 3. {
                0.
            } else {
                let v = x * PI;
                v.sin() / v * (v / 3.).sin() / (v / 3.)
            }
        })
        .collect();
    let total: f64 = weights.iter().sum();
    weights.into_iter().map(|k| (k / total * f64::from(SCALE)) as i32).collect()
}

fn shrink(mut image: Pixels, target: u32, vertical: bool) -> Pixels {
    let (w, h) = image.dimensions();
    let size = if vertical { h } else { w };
    let group = (size / target / 2).max(1);
    let length = size.div_ceil(group);
    let dims = |n| if vertical { (w, n) } else { (n, h) };
    let at = |x, y, i| if vertical { (x, i) } else { (i, y) };
    if group > 1 {
        let (next_w, next_h) = dims(length);
        image = Pixels::from_fn(next_w, next_h, |x, y| {
            let bias = group / 2 - u32::from(!group.is_power_of_two());
            let mut sum = [u64::from(bias); 4];
            let start = if vertical { y } else { x } * group;
            for i in start..start + group {
                let (ix, iy) = at(x, y, i.min(size - 1));
                let pixel = image.get_pixel(ix, iy);
                for c in 0..4 {
                    sum[c] += u64::from(pixel[c]);
                }
            }
            Rgba(sum.map(|n| (n / u64::from(group)) as u8))
        });
    }
    let scale = f64::from(size) / f64::from(target) / f64::from(group);
    let table: Vec<_> = (0..=64).map(|i| lanczos(scale, i)).collect();
    let (next_w, next_h) = dims(target);
    let mut out = Pixels::new(next_w, next_h);
    for n in 0..target {
        let center = (f64::from(n) + 0.5) * scale - 0.5;
        let weights = &table[(center.fract() * 64.0).round() as usize];
        let first = center.floor() as i64 - (weights.len() / 2) as i64;
        for pos in 0..if vertical { w } else { h } {
            let mut sum = [SCALE / 2; 4];
            for (j, k) in weights.iter().enumerate() {
                let ix = (first + j as i64).clamp(0, i64::from(length) - 1) as u32;
                let (x, y) = at(pos, pos, ix);
                let p = image.get_pixel(x, y);
                for c in 0..4 {
                    sum[c] += i32::from(p[c]) * k;
                }
            }
            let (x, y) = at(pos, pos, n);
            out.put_pixel(x, y, Rgba(sum.map(|n| (n >> 12).clamp(0, 255) as u8)));
        }
    }
    out
}

pub(super) fn resize(mut image: Pixels, width: u32, height: u32) -> Pixels {
    if image.dimensions() == (width, height) {
        return image;
    }
    if image.width() == 0 || image.height() == 0 {
        return Pixels::new(width, height);
    }
    for p in image.chunks_exact_mut(4) {
        let alpha = f32::from(p[3]) / 255.0;
        for ch in &mut p[..3] {
            *ch = (f32::from(*ch) * alpha) as u8;
        }
    }
    if height < image.height() {
        image = shrink(image, height, true);
    }
    if width < image.width() {
        image = shrink(image, width, false);
    }
    if image.dimensions() != (width, height) {
        image = enlarge(&image, width, height);
    }
    for p in image.chunks_exact_mut(4) {
        let inv = if p[3] == 0 { 0. } else { 255.0 / f32::from(p[3]) };
        for ch in &mut p[..3] {
            *ch = (f32::from(*ch) * inv) as u8;
        }
    }
    image
}
