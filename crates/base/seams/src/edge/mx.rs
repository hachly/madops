// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket};

pub async fn resolve_mx(name: &str) -> Vec<String> {
    let Ok(config) = tokio::fs::read_to_string("/etc/resolv.conf").await else {
        return Vec::new();
    };
    let servers = config
        .lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            if words.next()? != "nameserver" {
                return None;
            }
            Some(SocketAddr::new(words.next()?.parse::<IpAddr>().ok()?, 53))
        })
        .collect::<Vec<_>>();
    lookup(name, &servers).await
}

async fn lookup(name: &str, servers: &[SocketAddr]) -> Vec<String> {
    for _ in 0..2 {
        for &server in servers {
            let Some(packet) = query(name) else { return Vec::new() };
            if let Ok(Some(answer)) = tokio::time::timeout(Duration::from_secs(5), exchange(server, &packet)).await {
                return answer;
            }
        }
    }
    Vec::new()
}

fn query(name: &str) -> Option<Vec<u8>> {
    let id = uuid::Uuid::new_v4();
    let mut packet = id.as_bytes()[..2].to_vec();
    packet.extend_from_slice(&[1, 0, 0, 1, 0, 0, 0, 0, 0, 0]);
    for label in name.strip_suffix('.').unwrap_or(name).split('.') {
        if label.is_empty() || label.len() > 63 {
            return None;
        }
        packet.push(label.len() as u8);
        packet.extend_from_slice(label.as_bytes());
    }
    if packet.len() > 12 + 254 {
        return None;
    }
    packet.extend_from_slice(&[0, 0, 15, 0, 1]);
    Some(packet)
}

async fn exchange(server: SocketAddr, query: &[u8]) -> Option<Vec<String>> {
    let socket = UdpSocket::bind(if server.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" }).await.ok()?;
    socket.connect(server).await.ok()?;
    socket.send(query).await.ok()?;
    let mut packet = vec![0; 65535];
    let size = socket.recv(&mut packet).await.ok()?;
    packet.truncate(size);
    if !matches_query(&packet, query) {
        return None;
    }
    if packet[2] & 2 != 0 {
        let mut stream = TcpStream::connect(server).await.ok()?;
        stream.write_u16(query.len() as u16).await.ok()?;
        stream.write_all(query).await.ok()?;
        packet.resize(stream.read_u16().await.ok()? as usize, 0);
        stream.read_exact(&mut packet).await.ok()?;
        if !matches_query(&packet, query) || packet[2] & 2 != 0 {
            return None;
        }
    }
    match packet[3] & 15 {
        0 => answers(&packet, query.len()),
        3 => Some(Vec::new()),
        _ => None,
    }
}

fn matches_query(packet: &[u8], query: &[u8]) -> bool {
    packet.len() >= query.len()
        && packet[..2] == query[..2]
        && packet[2] & 0xf8 == 0x80
        && packet[4..6] == [0, 1]
        && packet[12..query.len()].eq_ignore_ascii_case(&query[12..])
}

fn take_word(packet: &[u8], at: &mut usize) -> Option<u16> {
    let word = u16::from_be_bytes(packet.get(*at..*at + 2)?.try_into().ok()?);
    *at += 2;
    Some(word)
}

fn take_name(packet: &[u8], at: &mut usize) -> Option<String> {
    let mut pos = *at;
    let mut end = None;
    let mut text = String::new();
    for _ in 0..255 {
        let n = *packet.get(pos)?;
        if n == 0 {
            *at = end.unwrap_or(pos + 1);
            return Some(text);
        }
        if n & 0xc0 == 0xc0 {
            let pointer = ((n as usize & 0x3f) << 8) | *packet.get(pos + 1)? as usize;
            if pointer < 12 || pointer >= pos {
                return None;
            }
            end.get_or_insert(pos + 2);
            pos = pointer;
            continue;
        }
        if n > 63 {
            return None;
        }
        pos += 1;
        let label = packet.get(pos..pos + n as usize)?;
        pos += n as usize;
        if !text.is_empty() {
            text.push('.');
        }
        for &c in label {
            if c == b'.' || c == b'\\' {
                text.push('\\');
            }
            text.push(char::from(c));
        }
        if text.len() > 253 {
            return None;
        }
    }
    None
}

fn answers(packet: &[u8], mut pos: usize) -> Option<Vec<String>> {
    let mut names = Vec::new();
    for _ in 0..u16::from_be_bytes([packet[6], packet[7]]) {
        take_name(packet, &mut pos)?;
        let kind = take_word(packet, &mut pos)?;
        let class = take_word(packet, &mut pos)?;
        pos += 4;
        let length = take_word(packet, &mut pos)? as usize;
        let end = pos + length;
        if end > packet.len() {
            return None;
        }
        if kind == 15 && class == 1 {
            pos += 2;
            names.push(take_name(packet, &mut pos)?);
            if pos != end {
                return None;
            }
        }
        pos = end;
    }
    Some(names)
}
