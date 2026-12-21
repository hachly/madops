// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use flate2::{Compression, write::GzEncoder};
use hyper::body::Bytes;
use napi::bindgen_prelude::{AsyncTask, Buffer, Utf16String};
use napi::{Env, Task};
use napi_derive::napi;
use std::collections::HashMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;

fn files(directory: &Path) -> io::Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_file()
            && matches!(
                path.extension().and_then(|s| s.to_str()),
                Some("js" | "css")
            )
        {
            files.push(path);
        }
    }
    Ok(files)
}

fn compress(path: &Path) -> io::Result<()> {
    let body = fs::read(path)?;
    if body.len() < 512 {
        return Ok(());
    }
    fs::write(path.with_added_extension("br"), brotli_bytes(&body, 11)?)?;
    fs::write(
        path.with_added_extension("gz"),
        gzip_bytes(&body, Compression::best())?,
    )?;
    Ok(())
}

fn brotli_bytes(body: &[u8], quality: u32) -> io::Result<Vec<u8>> {
    // Brotli reserves 16 bytes in its history window.
    let window = if quality == 2 && (16 * 1024..4 * 1024 * 1024).contains(&body.len()) {
        (body.len() + 16).next_power_of_two().ilog2().clamp(18, 22)
    } else {
        22
    };
    let mut out = Vec::new();
    {
        let mut writer = brotli::CompressorWriter::new(&mut out, 4096, quality, window);
        writer.write_all(body)?;
    }
    Ok(out)
}

fn gzip_bytes(body: &[u8], level: Compression) -> io::Result<Vec<u8>> {
    let mut writer = GzEncoder::new(Vec::new(), level);
    writer.write_all(body)?;
    writer.finish()
}

#[napi]
pub fn pack_assets(directory: String) -> napi::Result<()> {
    let mut paths = files(Path::new(&directory))?;
    paths.sort_by_cached_key(|path| std::cmp::Reverse(fs::metadata(path).map_or(0, |m| m.len())));
    let workers = thread::available_parallelism()
        .map_or(1, usize::from)
        .min(8);
    thread::scope(|scope| {
        let jobs = (0..workers)
            .map(|i| {
                let paths = &paths;
                scope.spawn(move || {
                    paths
                        .iter()
                        .skip(i)
                        .step_by(workers)
                        .try_for_each(|p| compress(p))
                })
            })
            .collect::<Vec<_>>();
        for job in jobs {
            job.join()
                .map_err(|_| napi::Error::from_reason("Asset compression failed"))??;
        }
        Ok(())
    })
}

#[derive(Debug, Eq, PartialEq)]
enum Encoding {
    Brotli,
    Gzip,
}

fn preferred(header: &str) -> Option<Encoding> {
    let mut br = None;
    let mut gzip = None;
    let mut other = 0.0;
    let mut identity = 0.0;
    for choice in header.split(',') {
        let mut parts = choice.split(';');
        let name = parts.next()?.trim();
        let q = parts
            .find_map(|part| {
                let (key, value) = part.split_once('=')?;
                key.trim().eq_ignore_ascii_case("q").then(|| {
                    value
                        .trim()
                        .parse::<f32>()
                        .ok()
                        .filter(|v| (0.0..=1.0).contains(v))
                        .unwrap_or(0.0)
                })
            })
            .unwrap_or(1.0);
        if name.eq_ignore_ascii_case("br") {
            br = Some(q);
        } else if name.eq_ignore_ascii_case("gzip") {
            gzip = Some(q);
        } else if name == "*" {
            other = q;
        } else if name.eq_ignore_ascii_case("identity") {
            identity = q;
        }
    }
    let br = br.unwrap_or(other);
    let gzip = gzip.unwrap_or(other);
    if br > 0.0 && br >= gzip && br >= identity {
        Some(Encoding::Brotli)
    } else if gzip > 0.0 && gzip >= identity {
        Some(Encoding::Gzip)
    } else {
        None
    }
}

struct Versions {
    br: Bytes,
    gzip: Bytes,
}

#[napi]
#[derive(Clone)]
pub struct Assets {
    versions: Arc<HashMap<String, Versions>>,
}

#[napi(object)]
pub struct Encoded {
    pub encoding: String,
    pub data: Buffer,
}

#[napi]
impl Assets {
    #[napi(constructor)]
    pub fn new(directory: String) -> napi::Result<Self> {
        let mut versions = HashMap::new();
        let root = Path::new(&directory);
        if root.is_dir() {
            for path in files(root)? {
                let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
                    continue;
                };
                let Ok(br) = fs::read(path.with_added_extension("br")) else {
                    continue;
                };
                let Ok(gzip) = fs::read(path.with_added_extension("gz")) else {
                    continue;
                };
                versions.insert(
                    format!("/assets/{name}"),
                    Versions {
                        br: br.into(),
                        gzip: gzip.into(),
                    },
                );
            }
        }
        Ok(Self {
            versions: Arc::new(versions),
        })
    }

    #[napi]
    pub fn describe(&self, pathname: String, accept: String) -> Option<AssetInfo> {
        let encoding = match preferred(&accept)? {
            Encoding::Brotli => "br",
            Encoding::Gzip => "gzip",
        };
        let size = self.bytes(&pathname, encoding)?.len();
        Some(AssetInfo {
            encoding: encoding.to_owned(),
            length: u32::try_from(size).ok()?,
        })
    }

    #[napi]
    pub fn get(&self, pathname: String, accept: String) -> Option<Encoded> {
        let info = self.describe(pathname.clone(), accept)?;
        let data = self.bytes(&pathname, &info.encoding)?;
        Some(Encoded {
            encoding: info.encoding,
            data: data.to_vec().into(),
        })
    }
}

#[napi(object, object_from_js = false)]
pub struct AssetInfo {
    pub encoding: String,
    pub length: u32,
}

impl Assets {
    pub(crate) fn bytes(&self, path: &str, codec: &str) -> Option<&Bytes> {
        let versions = self.versions.get(path)?;
        match codec {
            "br" => Some(&versions.br),
            "gzip" => Some(&versions.gzip),
            _ => None,
        }
    }
}

pub struct EncodeJson {
    encoding: Encoding,
    body: Utf16String,
}

impl Task for EncodeJson {
    type Output = Option<Vec<u8>>;
    type JsValue = Option<Encoded>;

    fn compute(&mut self) -> napi::Result<Self::Output> {
        // ASCII needs no surrogate decoding.
        let body: Vec<u8> = if self.body.iter().fold(0u16, |bits, unit| bits | unit) < 128 {
            self.body.iter().map(|&unit| unit as u8).collect()
        } else {
            String::from_utf16_lossy(&self.body).into_bytes()
        };
        self.body = Utf16String::from(Vec::new());
        let data = match self.encoding {
            Encoding::Brotli => brotli_bytes(&body, 2)?,
            Encoding::Gzip => gzip_bytes(&body, Compression::fast())?,
        };
        Ok((data.len() < body.len()).then_some(data))
    }

    fn resolve(&mut self, _env: Env, data: Self::Output) -> napi::Result<Self::JsValue> {
        let Some(data) = data else {
            return Ok(None);
        };
        let encoding = match self.encoding {
            Encoding::Brotli => "br",
            Encoding::Gzip => "gzip",
        };
        Ok(Some(Encoded {
            encoding: encoding.to_owned(),
            data: data.into(),
        }))
    }
}

#[napi]
pub fn encode_json(body: Utf16String, accept: String) -> Option<AsyncTask<EncodeJson>> {
    preferred(&accept).map(|encoding| AsyncTask::new(EncodeJson { body, encoding }))
}

#[cfg(test)]
mod tests {
    use super::{Encoding::*, preferred};

    #[test]
    fn negotiate() {
        assert_eq!(preferred("br, gzip, deflate"), Some(Brotli));
        assert_eq!(preferred("br;q=0.2, GZip;Q=0.5"), Some(Gzip));
        assert_eq!(preferred("gzip, br;q=0"), Some(Gzip));
        assert_eq!(preferred("gzip;q=0, *;q=0.1"), Some(Brotli));
        assert_eq!(preferred("identity, gzip;q=0.5"), None);
        assert_eq!(preferred("gzip;q=0, br;q=0, *"), None);
        assert_eq!(preferred(""), None);
        assert_eq!(preferred("deflate, zstd"), None);
    }
}
