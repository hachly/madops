// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::io::Cursor;
use std::sync::LazyLock;

use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::metadata::Orientation;
use image::{DynamicImage, GrayImage, ImageDecoder, ImageFormat, ImageReader, RgbImage, RgbaImage};
use libjpeg_turbo_rs::{Decoder, PixelFormat, Subsampling};
use resvg::{tiny_skia, usvg};
use tiff::decoder::DecodingResult;
use tiff::tags::Tag;

use crate::images;
use PhotoFailure::Damaged;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PhotoOptions {
    pub max_pixels: u64,
    pub side: u32,
    pub quality: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PhotoFailure {
    TooLarge,
    Damaged,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Photo {
    pub content: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

fn shrink_inside(width: u32, height: u32, side: u32) -> (f64, f64) {
    let (h, v) = (f64::from(width) / f64::from(side), f64::from(height) / f64::from(side));
    let shrink = h.max(v).max(1.0);
    (shrink.min(f64::from(width)), shrink.min(f64::from(height)))
}

fn jpeg_shrink_on_load(width: u32, height: u32, side: u32) -> u32 {
    let (h, v) = shrink_inside(width, height, side);
    let shrink = h.min(v);
    let mut on_load = if shrink >= 8.0 {
        8
    } else if shrink >= 4.0 {
        4
    } else if shrink >= 2.0 {
        2
    } else {
        1
    };
    if on_load > 1 && shrink as u32 == on_load {
        on_load /= 2;
    }
    on_load
}

fn target_size(format: Option<ImageFormat>, width: u32, height: u32, side: u32) -> (u32, u32) {
    if format == Some(ImageFormat::WebP) {
        let (h, v) = shrink_inside(width, height, side);
        let target = |size: u32, shrink: f64| ((f64::from(size) / shrink).round_ties_even() as u32).max(1);
        return (target(width, h), target(height, v));
    }
    let on_load = if format == Some(ImageFormat::Jpeg) {
        jpeg_shrink_on_load(width, height, side)
    } else {
        1
    };
    let (width, height) = ((width / on_load).max(1), (height / on_load).max(1));
    let (h, v) = shrink_inside(width, height, side);
    let target = |size: u32, shrink: f64| ((f64::from(size) / shrink + 0.5).floor() as u32).max(1);
    (target(width, h), target(height, v))
}

pub(super) fn turns(orientation: Orientation) -> bool {
    matches!(
        orientation,
        Orientation::Rotate90 | Orientation::Rotate270 | Orientation::Rotate90FlipH | Orientation::Rotate270FlipH
    )
}

pub(super) fn jpeg_ends(bytes: &[u8]) -> bool {
    let mut at = 2;
    while at + 1 < bytes.len() {
        if bytes[at] != 0xFF {
            at += 1;
            continue;
        }
        let marker = bytes[at + 1];
        if marker == 0xFF {
            at += 1;
            continue;
        }
        if marker == 0xDA {
            return bytes[at + 2..].windows(2).any(|pair| pair == [0xFF, 0xD9]);
        }
        if marker == 0x01 || (0xD0..=0xD8).contains(&marker) {
            at += 2;
            continue;
        }
        let Some(length) = bytes.get(at + 2..at + 4).map(|l| usize::from(u16::from_be_bytes([l[0], l[1]]))) else {
            return false;
        };
        at += 2 + length;
    }
    false
}

pub(super) fn orientation_of(exif: Option<Vec<u8>>) -> Orientation {
    exif.as_deref()
        .map(|chunk| chunk.strip_prefix(b"Exif\0\0").unwrap_or(chunk))
        .and_then(Orientation::from_exif_chunk)
        .unwrap_or(Orientation::NoTransforms)
}

fn flattened(image: DynamicImage) -> DynamicImage {
    let grey = !image.color().has_color();
    if !image.color().has_alpha() {
        return if grey {
            DynamicImage::ImageLuma8(image.into_luma8())
        } else {
            DynamicImage::ImageRgb8(image.into_rgb8())
        };
    }
    if let DynamicImage::ImageRgba8(rgba) = image {
        return DynamicImage::ImageRgb8(RgbImage::from_fn(rgba.width(), rgba.height(), |x, y| {
            let [r, g, b, a] = rgba.get_pixel(x, y).0;
            let alpha = u32::from(a);
            image::Rgb([r, g, b].map(|c| ((u32::from(c) * alpha + 127) / 255 + 255 - alpha) as u8))
        }));
    }
    let over = |c: u16, a: u16| -> u8 {
        let (c, a) = (f64::from(c) / 65535.0, f64::from(a) / 65535.0);
        ((c * a + (1.0 - a)) * 255.0).round().clamp(0.0, 255.0) as u8
    };
    if grey {
        let luma = image.to_luma_alpha16();
        return DynamicImage::ImageLuma8(GrayImage::from_fn(luma.width(), luma.height(), |x, y| {
            let p = luma.get_pixel(x, y);
            image::Luma([over(p[0], p[1])])
        }));
    }
    let rgba = image.into_rgba16();
    DynamicImage::ImageRgb8(RgbImage::from_fn(rgba.width(), rgba.height(), |x, y| {
        let p = rgba.get_pixel(x, y);
        image::Rgb([over(p[0], p[3]), over(p[1], p[3]), over(p[2], p[3])])
    }))
}

fn check_size((width, height): (u32, u32), limit: u64) -> Result<(), PhotoFailure> {
    if width == 0 || height == 0 {
        Err(Damaged)
    } else if u64::from(width) * u64::from(height) > limit {
        Err(PhotoFailure::TooLarge)
    } else {
        Ok(())
    }
}

fn avif(bytes: &[u8], limit: u64) -> Result<DynamicImage, PhotoFailure> {
    let info = heifer::read_info(bytes).map_err(|_| Damaged)?;
    check_size((info.width, info.height), limit)?;
    let options = heifer::Options::new().with_max_pixels(limit).with_max_threads(1);
    let img = heifer::decode_srgb_rgba8(bytes, &options).map_err(|_| Damaged)?;
    let pixels = RgbaImage::from_raw(img.width, img.height, img.data).ok_or(Damaged)?;
    Ok(DynamicImage::ImageRgba8(pixels))
}

fn fonts() -> usvg::FontdbResolver {
    usvg::FontdbResolver::new(|| {
        let mut db = usvg::fontdb::Database::new();
        db.load_system_fonts();
        let family = |suffix: &str| {
            ["Liberation", "DejaVu", "Noto"]
                .into_iter()
                .map(|base| format!("{base} {suffix}"))
                .find(|name| db.faces().any(|face| face.families.iter().any(|family| family.0 == *name)))
        };
        let (serif, sans) = (family("Serif"), family("Sans"));
        if let Some(name) = serif {
            db.set_serif_family(name);
        }
        if let Some(name) = sans {
            db.set_sans_serif_family(name);
        }
        db
    })
}

fn check_patterns(group: &usvg::Group, transform: tiny_skia::Transform, limit: u64) -> Result<(), PhotoFailure> {
    for node in group.children() {
        match node {
            usvg::Node::Group(child) => check_patterns(child, transform, limit)?,
            usvg::Node::Path(path) => {
                let paints = [path.fill().map(|f| f.paint()), path.stroke().map(|s| s.paint())];
                for paint in paints.into_iter().flatten() {
                    let usvg::Paint::Pattern(tile) = paint else { continue };
                    let (sx, sy) = transform.pre_concat(path.abs_transform()).pre_concat(tile.transform()).get_scale();
                    let w = (tile.rect().width() * sx).round() as u32;
                    let h = (tile.rect().height() * sy).round() as u32;
                    if u64::from(w) * u64::from(h) > limit {
                        return Err(PhotoFailure::TooLarge);
                    }
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn svg(bytes: &[u8], options: &PhotoOptions) -> Result<DynamicImage, PhotoFailure> {
    static FONTS: LazyLock<usvg::FontdbResolver> = LazyLock::new(fonts);
    let dimensions = images::svg_dimensions(bytes);
    if let Some(size) = dimensions {
        check_size(size, options.max_pixels)?;
    }
    let settings = usvg::Options {
        dpi: 72.,
        max_depth: 128,
        ..Default::default()
    };
    let image_href = usvg::ImageHrefResolver {
        resolve_string: Box::new(|_, _, _| None),
        resolve_data: Box::new(|_, data, _, _| {
            let format = image::guess_format(&data).ok()?;
            let size = ImageReader::with_format(Cursor::new(&*data), format).into_dimensions().ok()?;
            check_size(size, options.max_pixels).ok()?;
            match format {
                ImageFormat::Jpeg => Some(usvg::ImageKind::JPEG(data)),
                ImageFormat::Png => Some(usvg::ImageKind::PNG(data)),
                ImageFormat::WebP => Some(usvg::ImageKind::WEBP(data)),
                ImageFormat::Gif => Some(usvg::ImageKind::GIF(data)),
                _ => None,
            }
        }),
    };
    let resolvers = usvg::Resolvers { font: &*FONTS, image_href };
    let tree = usvg::Tree::from_data(bytes, &settings, &resolvers).map_err(|_| Damaged)?;
    let (width, height) = dimensions
        .or_else(|| {
            let bounds = tree.root().bounding_box()?;
            Some((bounds.width().round() as u32, bounds.height().round() as u32))
        })
        .ok_or(Damaged)?;
    check_size((width, height), options.max_pixels)?;
    let (h, v) = shrink_inside(width, height, options.side);
    let scale = h.min(v);
    let w = (f64::from(width) / scale).round() as u32;
    let h = (f64::from(height) / scale).round() as u32;
    if w > 32767 || h > 32767 {
        return Err(Damaged);
    }
    let mut canvas = tiny_skia::Pixmap::new(w, h).ok_or(Damaged)?;
    canvas.fill(tiny_skia::Color::WHITE);
    let transform = tiny_skia::Transform::from_scale(1. / scale as f32, 1. / scale as f32);
    if !tree.patterns().is_empty() {
        check_patterns(tree.root(), transform, options.max_pixels)?;
        for tile in tree.patterns() {
            check_patterns(tile.root(), tile.transform(), options.max_pixels)?;
        }
    }
    resvg::render(&tree, transform, &mut canvas.as_mut());
    let pixels = RgbaImage::from_raw(w, h, canvas.take()).ok_or(Damaged)?;
    Ok(DynamicImage::ImageRgba8(pixels))
}

fn tiff_pixels(bytes: &[u8], limit: u64) -> Result<Option<(DynamicImage, Orientation)>, PhotoFailure> {
    let mut decoder = tiff::decoder::Decoder::new(Cursor::new(bytes)).map_err(|_| Damaged)?;
    let (w, h) = decoder.dimensions().map_err(|_| Damaged)?;
    check_size((w, h), limit)?;
    let colour = decoder.colortype().map_err(|_| Damaged)?;
    if !matches!(colour, tiff::ColorType::YCbCr(8) | tiff::ColorType::Gray(2 | 4)) {
        return Ok(None);
    }
    let orientation = decoder
        .find_tag_unsigned::<u8>(Tag::Orientation)
        .map_err(|_| Damaged)?
        .and_then(Orientation::from_exif)
        .unwrap_or(Orientation::NoTransforms);
    let DecodingResult::U8(mut data) = decoder.read_image().map_err(|_| Damaged)? else {
        return Err(Damaged);
    };
    if let tiff::ColorType::Gray(bits) = colour {
        let stride = (w as usize * usize::from(bits)).div_ceil(8);
        if data.len() < stride * h as usize {
            return Err(Damaged);
        }
        let mask = (1u8 << bits) - 1;
        let grey = GrayImage::from_fn(w, h, |x, y| {
            let offset = x as usize * usize::from(bits);
            let byte = data[y as usize * stride + offset / 8];
            let value = (byte >> (8 - bits - (offset % 8) as u8)) & mask;
            image::Luma([value * (255 / mask)])
        });
        return Ok(Some((DynamicImage::ImageLuma8(grey), orientation)));
    }
    for pixel in data.chunks_exact_mut(3) {
        let y = f32::from(pixel[0]);
        let cb = f32::from(pixel[1]) - 128.;
        let cr = f32::from(pixel[2]) - 128.;
        pixel[0] = (y + 1.402 * cr).round() as u8;
        pixel[1] = (y - 0.344136 * cb - 0.714136 * cr).round() as u8;
        pixel[2] = (y + 1.772 * cb).round() as u8;
    }
    let rgb = RgbImage::from_raw(w, h, data).ok_or(Damaged)?;
    Ok(Some((DynamicImage::ImageRgb8(rgb), orientation)))
}

fn read(bytes: &[u8], format: Option<ImageFormat>, options: &PhotoOptions, strict: bool) -> Result<(DynamicImage, Orientation), PhotoFailure> {
    if bytes.get(4..8) == Some(b"ftyp") {
        return Ok((avif(bytes, options.max_pixels)?, Orientation::NoTransforms));
    }
    let Some(format) = format else {
        return Ok((svg(bytes, options)?, Orientation::NoTransforms));
    };
    if format == ImageFormat::Tiff
        && let Some(image) = tiff_pixels(bytes, options.max_pixels)?
    {
        return Ok(image);
    }
    if format == ImageFormat::Gif || format == ImageFormat::Png {
        let mime = if format == ImageFormat::Gif { "image/gif" } else { "image/png" };
        check_size(images::image_size(bytes, mime).ok_or(Damaged)?, options.max_pixels)?;
        let pixels = images::decode(mime, bytes, options.max_pixels).map_err(|_| Damaged)?;
        return Ok((DynamicImage::ImageRgba8(pixels), Orientation::NoTransforms));
    }
    if format == ImageFormat::Jpeg {
        let decoder = Decoder::new(bytes)
            .map_err(|_| Damaged)?
            .with_lenient(!strict)
            .with_stop_on_warning(strict)
            .with_output_format(PixelFormat::Rgb);
        let (w, h) = (u32::from(decoder.header().width), u32::from(decoder.header().height));
        check_size((w, h), options.max_pixels)?;
        if !jpeg_ends(bytes) {
            return Err(Damaged);
        }
        let orientation = decoder.exif_orientation().and_then(Orientation::from_exif).unwrap_or(Orientation::NoTransforms);
        let data = decoder.decode_image().map_err(|_| Damaged)?;
        let rgb = RgbImage::from_raw(w, h, data.data).ok_or(Damaged)?;
        return Ok((DynamicImage::ImageRgb8(rgb), orientation));
    }
    if format == ImageFormat::WebP {
        let size = u32::from_le_bytes(bytes.get(4..8).ok_or(Damaged)?.try_into().map_err(|_| Damaged)?);
        if u64::from(size) + 8 > bytes.len() as u64 {
            return Err(Damaged);
        }
    }
    let mut decoder = ImageReader::with_format(Cursor::new(bytes), format).into_decoder().map_err(|_| Damaged)?;
    let (width, height) = decoder.dimensions();
    check_size((width, height), options.max_pixels)?;
    let orientation = if format == ImageFormat::Tiff {
        decoder.orientation().map_err(|_| Damaged)?
    } else {
        orientation_of(decoder.exif_metadata().ok().flatten())
    };
    let image = DynamicImage::from_decoder(decoder).map_err(|_| Damaged)?;
    Ok((image, orientation))
}

pub fn photo_jpeg(bytes: &[u8], options: &PhotoOptions) -> Result<Photo, PhotoFailure> {
    convert(bytes, options, false)
}

pub fn photo_variant_jpeg(bytes: &[u8], options: &PhotoOptions) -> Result<Photo, PhotoFailure> {
    convert(bytes, options, true)
}

fn convert(bytes: &[u8], options: &PhotoOptions, strict: bool) -> Result<Photo, PhotoFailure> {
    let format = if bytes.starts_with(b"\xff\xd8") {
        Some(ImageFormat::Jpeg)
    } else {
        image::guess_format(bytes).ok()
    };
    let (image, orientation) = read(bytes, format, options, strict)?;
    let (width, height) = (image.width(), image.height());
    let (mut target_width, mut target_height) = target_size(format, width, height, options.side);
    let mut image = flattened(image);
    if (target_width, target_height) != (width, height) {
        image = image.resize_exact(target_width, target_height, FilterType::Lanczos3);
    }
    image.apply_orientation(orientation);
    if turns(orientation) {
        std::mem::swap(&mut target_width, &mut target_height);
    }
    let content = if strict {
        images::jpeg(&image.into_rgba8(), options.quality, Subsampling::S420).ok_or(Damaged)?
    } else {
        let mut content = Vec::new();
        JpegEncoder::new_with_quality(&mut content, options.quality)
            .encode_image(&image)
            .map_err(|_| Damaged)?;
        content
    };
    Ok(Photo {
        content,
        width: target_width,
        height: target_height,
    })
}
