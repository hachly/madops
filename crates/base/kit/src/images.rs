// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

mod dimensions;
mod edit;
mod png;
mod resize;

use std::fmt;
use std::io::Cursor;

use image::codecs::gif::GifEncoder;
use image::{DynamicImage, ExtendedColorType, ImageDecoder, ImageFormat, ImageReader};
use libjpeg_turbo_rs::{DecodeLimits, Decoder, PixelFormat, Subsampling, compress_optimized};
use moxcms::{ColorProfile, DataColorSpace, Layout, TransformOptions};

use crate::photo::{jpeg_ends, orientation_of};

pub use dimensions::image_size;
pub(super) use dimensions::svg as svg_dimensions;
pub use edit::{Axis, ImageOperation, OperationError, apply_operations, parse_colour};
pub use image::RgbaImage as Pixels;

pub const EDITABLE_TEXT: &str = "PNG, JPEG and GIF";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageError(pub String);

impl fmt::Display for ImageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ImageError {}

fn format_of(content_type: &str) -> Result<&'static str, ImageError> {
    match content_type {
        "image/png" => Ok("PNG"),
        "image/jpeg" => Ok("JPEG"),
        "image/gif" => Ok("GIF"),
        _ => Err(ImageError(format!("The editor cannot open {content_type} images."))),
    }
}

pub fn editable(content_type: &str) -> bool {
    format_of(content_type).is_ok()
}

fn srgb(pixels: &mut Pixels, icc: &[u8]) {
    let Ok(profile) = ColorProfile::new_from_slice(icc) else { return };
    if profile.color_space != DataColorSpace::Rgb {
        return;
    }
    let Ok(transform) = profile.create_transform_8bit(
        Layout::Rgba,
        &ColorProfile::new_srgb(),
        Layout::Rgba,
        TransformOptions {
            prefer_fixed_point: false,
            ..Default::default()
        },
    ) else {
        return;
    };
    let mut out = vec![0; pixels.len().min(65536)];
    for chunk in pixels.chunks_mut(out.len()) {
        let row = &mut out[..chunk.len()];
        if transform.transform(chunk, row).is_err() {
            return;
        }
        chunk.copy_from_slice(row);
    }
}

fn millions(pixels: u64) -> u64 {
    (pixels as f64 / 1_000_000.0).round() as u64
}

pub fn decode(content_type: &str, bytes: &[u8], max_pixels: u64) -> Result<Pixels, ImageError> {
    let name = format_of(content_type)?;
    let damaged = || ImageError(format!("This {name} is damaged and cannot be read."));
    let check_size = |width: u32, height: u32| {
        if width == 0 || height == 0 {
            return Err(damaged());
        }
        if u64::from(width) * u64::from(height) > max_pixels {
            return Err(ImageError(format!(
                "This image is too large to edit here (at most {} million pixels).",
                millions(max_pixels)
            )));
        }
        Ok(())
    };
    let format = image::guess_format(bytes).map_err(|_| damaged())?;
    let adjusted = match format {
        ImageFormat::Gif => {
            let (width, height) = dimensions::gif(bytes).ok_or_else(damaged)?;
            check_size(width, height)?;
            let w = u16::try_from(width).map_err(|_| damaged())?.to_le_bytes();
            let h = u16::try_from(height).map_err(|_| damaged())?.to_le_bytes();
            if bytes[6..8] != w || bytes[8..10] != h {
                let mut copy = bytes.to_vec();
                copy[6..8].copy_from_slice(&w);
                copy[8..10].copy_from_slice(&h);
                Some(copy)
            } else {
                None
            }
        }
        ImageFormat::Png => png::complete(bytes),
        _ => None,
    };
    let bytes = adjusted.as_deref().unwrap_or(bytes);
    let mut decoder = ImageReader::with_format(Cursor::new(bytes), format).into_decoder().map_err(|_| damaged())?;
    let (width, height) = decoder.dimensions();
    check_size(width, height)?;
    if format == ImageFormat::Jpeg && !jpeg_ends(bytes) {
        return Err(damaged());
    }
    let orientation = orientation_of(decoder.exif_metadata().ok().flatten());
    let profile = decoder.icc_profile().ok().flatten();
    let jpeg = if format == ImageFormat::Jpeg {
        Decoder::new_with_limits(bytes, DecodeLimits { max_pixels, ..Default::default() }).ok()
    } else {
        None
    };
    let mut image = match jpeg {
        Some(jpeg) if jpeg.header().components.len() == 3 => {
            let loaded = jpeg.with_output_format(PixelFormat::Rgba).decode_image().map_err(|_| damaged())?;
            if (loaded.width, loaded.height) != (width as usize, height as usize) {
                return Err(damaged());
            }
            DynamicImage::ImageRgba8(Pixels::from_raw(width, height, loaded.data).ok_or_else(damaged)?)
        }
        _ => DynamicImage::from_decoder(decoder).map_err(|_| damaged())?,
    };
    image.apply_orientation(orientation);
    let mut pixels = match image {
        DynamicImage::ImageRgb16(_) | DynamicImage::ImageRgba16(_) | DynamicImage::ImageLuma16(_) | DynamicImage::ImageLumaA16(_) => {
            let samples = image.into_rgba16();
            let data = samples.iter().map(|x| (x >> 8) as u8).collect();
            Pixels::from_raw(samples.width(), samples.height(), data).ok_or_else(damaged)?
        }
        _ => image.into_rgba8(),
    };
    if let Some(icc) = profile {
        srgb(&mut pixels, &icc);
    }
    if format == ImageFormat::Gif {
        for p in pixels.pixels_mut() {
            if p[3] == 0 {
                p.0 = [0; 4];
            }
        }
    }
    Ok(pixels)
}

pub fn encode(content_type: &str, image: &Pixels) -> Result<Vec<u8>, ImageError> {
    let name = format_of(content_type)?;
    let (w, h) = image.dimensions();
    let failed = || ImageError(format!("Cannot encode {name} image."));
    if w == 0 || h == 0 || image.len() != w as usize * h as usize * 4 {
        return Err(failed());
    }
    let mut out = Vec::new();
    match content_type {
        "image/png" => return png::encode(image).ok_or_else(failed),
        "image/jpeg" => return jpeg(image, 80, Subsampling::S420).ok_or_else(failed),
        "image/gif" => {
            let mut rgba = image.clone();
            for pixel in rgba.pixels_mut() {
                if pixel[3] < 128 {
                    pixel.0 = [0; 4];
                } else {
                    pixel[3] = 255;
                }
            }
            GifEncoder::new(&mut out).encode(&rgba, w, h, ExtendedColorType::Rgba8).map_err(|_| failed())?;
        }
        _ => unreachable!(),
    }
    Ok(out)
}

pub(super) fn jpeg(image: &Pixels, quality: u8, sampling: Subsampling) -> Option<Vec<u8>> {
    let (width, height) = image.dimensions();
    if width == 0 || height == 0 || width > 65535 || height > 65535 || image.len() != width as usize * height as usize * 4 {
        return None;
    }
    let mut rgb = Vec::with_capacity(image.len() / 4 * 3);
    for p in image.pixels() {
        let alpha = u32::from(p[3]);
        for value in &p.0[..3] {
            rgb.push((u32::from(*value) * alpha / 255 + 255 - alpha) as u8);
        }
    }
    let mut bytes = compress_optimized(&rgb, width as usize, height as usize, PixelFormat::Rgb, quality, sampling).ok()?;
    if bytes.starts_with(b"\xff\xd8\xff\xe0\x00\x10JFIF\0") {
        bytes.drain(2..20);
    }
    Some(bytes)
}

pub fn encode_editor_jpeg(image: &Pixels) -> Result<Vec<u8>, ImageError> {
    jpeg(image, 90, Subsampling::S444).ok_or_else(|| ImageError("Cannot encode JPEG image.".into()))
}
