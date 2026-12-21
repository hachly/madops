// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;

use madops_base::error::Error;
use madops_base::front::compression::deflate;
use madops_base::identity::crypto::sha1;

pub struct BundleCommit<'a> {
    pub files: Vec<(String, Vec<u8>)>,
    pub author_name: &'a str,
    pub author_email: &'a str,
    pub at_ms: i64,
    pub message: &'a str,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Commit,
    Tree,
    Blob,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Self::Commit => "commit",
            Self::Tree => "tree",
            Self::Blob => "blob",
        }
    }

    fn number(self) -> u8 {
        match self {
            Self::Commit => 1,
            Self::Tree => 2,
            Self::Blob => 3,
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(text: &str) -> Vec<u8> {
    (0..text.len() / 2).filter_map(|i| u8::from_str_radix(&text[i * 2..i * 2 + 2], 16).ok()).collect()
}

fn object_id(kind: Kind, body: &[u8]) -> String {
    let mut bytes = format!("{} {}\0", kind.name(), body.len()).into_bytes();
    bytes.extend_from_slice(body);
    hex(&sha1(&bytes))
}

enum Entry {
    Folder(Tree),
    File(String),
}

#[derive(Default)]
struct Tree {
    entries: Vec<(String, Entry)>,
}

impl Tree {
    fn folder(&mut self, name: &str) -> &mut Tree {
        let at = self.entries.iter().position(|(n, e)| n == name && matches!(e, Entry::Folder(_)));
        let at = match at {
            Some(at) => at,
            None => {
                match self.entries.iter().position(|(n, _)| n == name) {
                    Some(old) => self.entries[old].1 = Entry::Folder(Tree::default()),
                    None => self.entries.push((name.to_owned(), Entry::Folder(Tree::default()))),
                }
                self.entries.iter().position(|(n, _)| n == name).unwrap_or(0)
            }
        };
        match &mut self.entries[at].1 {
            Entry::Folder(tree) => tree,
            Entry::File(_) => unreachable!("a folder was just made"),
        }
    }

    fn set_file(&mut self, name: &str, id: String) {
        match self.entries.iter().position(|(n, _)| n == name) {
            Some(at) => self.entries[at].1 = Entry::File(id),
            None => self.entries.push((name.to_owned(), Entry::File(id))),
        }
    }
}

#[derive(Default)]
pub struct BundleWriter {
    objects: Vec<(String, Kind, Vec<u8>)>,
    seen: BTreeMap<String, ()>,
    bytes: usize,
    parent: Option<String>,
}

impl BundleWriter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn bytes(&self) -> usize {
        self.bytes
    }

    fn add(&mut self, kind: Kind, body: Vec<u8>) -> String {
        let id = object_id(kind, &body);
        if !self.seen.contains_key(&id) {
            self.seen.insert(id.clone(), ());
            self.bytes += body.len();
            self.objects.push((id.clone(), kind, body));
        }
        id
    }

    fn write_tree(&mut self, tree: &Tree) -> String {
        let mut entries: Vec<(&String, &Entry, Vec<u8>)> = tree
            .entries
            .iter()
            .map(|(name, entry)| {
                let key = match entry {
                    Entry::File(_) => name.as_bytes().to_vec(),
                    Entry::Folder(_) => format!("{name}/").into_bytes(),
                };
                (name, entry, key)
            })
            .collect();
        entries.sort_by(|a, b| a.2.cmp(&b.2));
        let mut body = Vec::new();
        for (name, entry, _) in entries {
            match entry {
                Entry::Folder(inner) => {
                    let id = self.write_tree(inner);
                    body.extend_from_slice(format!("40000 {name}\0").as_bytes());
                    body.extend_from_slice(&unhex(&id));
                }
                Entry::File(id) => {
                    body.extend_from_slice(format!("100644 {name}\0").as_bytes());
                    body.extend_from_slice(&unhex(id));
                }
            }
        }
        self.add(Kind::Tree, body)
    }

    pub fn commit(&mut self, commit: &BundleCommit<'_>) -> String {
        let mut root = Tree::default();
        for (path, content) in &commit.files {
            let mut parts: Vec<&str> = path.split('/').collect();
            let name = parts.pop().unwrap_or(path);
            let blob = self.add(Kind::Blob, content.clone());
            let mut folder = &mut root;
            for part in parts {
                folder = folder.folder(part);
            }
            folder.set_file(name, blob);
        }
        let when = format!("{} +0000", commit.at_ms.div_euclid(1000));
        let clean = |text: &str| text.chars().filter(|c| !matches!(c, '<' | '>' | '\n')).collect::<String>();
        let person = format!("{} <{}> {when}", clean(commit.author_name), clean(commit.author_email), when = when);
        let tree = self.write_tree(&root);
        let mut lines = vec![format!("tree {tree}")];
        if let Some(parent) = &self.parent {
            lines.push(format!("parent {parent}"));
        }
        lines.push(format!("author {person}"));
        lines.push(format!("committer {person}"));
        lines.push(String::new());
        lines.push(madops_base::shared::js::trim(commit.message).to_owned());
        lines.push(String::new());
        let id = self.add(Kind::Commit, lines.join("\n").into_bytes());
        self.parent = Some(id.clone());
        id
    }

    pub fn finish(&self) -> Result<Option<Vec<u8>>, Error> {
        let Some(parent) = &self.parent else { return Ok(None) };
        let mut out = format!("# v2 git bundle\n{parent} HEAD\n{parent} refs/heads/main\n\n").into_bytes();
        out.extend(pack(&self.objects)?);
        Ok(Some(out))
    }
}

fn pack(objects: &[(String, Kind, Vec<u8>)]) -> Result<Vec<u8>, Error> {
    let mut body = b"PACK".to_vec();
    body.extend_from_slice(&2u32.to_be_bytes());
    body.extend_from_slice(&(objects.len() as u32).to_be_bytes());
    for (_, kind, content) in objects {
        let mut size = content.len();
        let mut bytes = vec![(kind.number() << 4) | (size & 0x0f) as u8];
        size >>= 4;
        while size > 0 {
            if let Some(last) = bytes.last_mut() {
                *last |= 0x80;
            }
            bytes.push((size & 0x7f) as u8);
            size >>= 7;
        }
        body.extend_from_slice(&bytes);
        body.extend(deflate(content).map_err(|e| Error::other(e.to_string()))?);
    }
    let sum = sha1(&body);
    body.extend_from_slice(&sum);
    Ok(body)
}
