// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::path::Path;
use std::{env, fs};

fn main() {
    let lists_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../features");
    println!("cargo:rerun-if-changed={}", lists_dir.display());
    let mut lists: Vec<_> = fs::read_dir(&lists_dir)
        .expect("the feature lists sit in features/ at the workspace root")
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .collect();
    lists.sort();
    let texts: Vec<String> = lists.iter().map(|path| fs::read_to_string(path).expect("a feature list reads as text")).collect();
    let out = Path::new(&env::var("OUT_DIR").expect("cargo sets OUT_DIR")).join("feature-lists.json");
    fs::write(out, format!("[{}]", texts.join(","))).expect("OUT_DIR takes the feature lists");
}
