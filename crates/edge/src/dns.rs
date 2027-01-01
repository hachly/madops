// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;

use async_trait::async_trait;
use madops_base::error::Error;
use madops_base::seams::declared::account::RoutesToAgency;
use madops_base::seams::edge::{Dns, DnsRecord, dns_unanswered};
use madops_base::shared::js::to_lower;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket};
use tokio::time::timeout;

pub struct SystemDns;

#[async_trait]
impl Dns for SystemDns {
    async fn resolve(&self, record: DnsRecord, name: &str) -> Result<Vec<String>, Error> {
        match resolve(record, name).await {
            Err(code) if code != "EBADNAME" => Err(dns_unanswered(name)),
            answer => Ok(answer.unwrap_or_default()),
        }
    }
}

pub struct AgencyTarget(pub String);

#[async_trait]
impl RoutesToAgency for AgencyTarget {
    async fn routes_to_agency(&self, host: &str) -> Result<bool, Error> {
        let names = resolve(DnsRecord::Cname, host).await.map_err(|code| Error::other(format!("queryCname {code} {host}")))?;
        Ok(names.iter().any(|name| to_lower(name.strip_suffix('.').unwrap_or(name)) == self.0))
    }
}

type Answer = Result<Vec<String>, &'static str>;
const BAD: &str = "EBADRESP";

async fn resolve(record: DnsRecord, name: &str) -> Answer {
    let config = tokio::fs::read_to_string("/etc/resolv.conf").await.unwrap_or_default();
    let mut servers = Vec::new();
    for line in config.lines() {
        let mut fields = line.split_whitespace();
        if fields.next() == Some("nameserver")
            && let Some(ip) = fields.next().and_then(|host| host.parse::<IpAddr>().ok())
        {
            servers.push(SocketAddr::new(ip, 53));
        }
    }
    if servers.is_empty() {
        servers.push(SocketAddr::from((Ipv4Addr::LOCALHOST, 53)));
    }
    lookup(record, name, &servers).await
}

async fn lookup(record: DnsRecord, name: &str, servers: &[SocketAddr]) -> Answer {
    let kind: u16 = match record {
        DnsRecord::A => 1,
        DnsRecord::Cname => 5,
        DnsRecord::Txt => 16,
    };
    let mut query = vec![0, 0, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0];
    query[..2].copy_from_slice(&rand::random::<u16>().to_be_bytes());
    let name = name.strip_suffix('.').unwrap_or(name);
    let ascii = if name.is_ascii() { name.to_ascii_lowercase() } else { madops_base::url::Host::parse(name).map_err(|_| "EBADNAME")?.to_string() };
    if !ascii.is_empty() {
        for label in ascii.split('.') {
            if label.is_empty() || label.len() > 63 || query.len() + label.len() + 2 > 12 + 255 {
                return Err("EBADNAME");
            }
            query.push(label.len() as u8);
            query.extend_from_slice(label.as_bytes());
        }
    }
    query.push(0);
    query.extend_from_slice(&kind.to_be_bytes());
    query.extend_from_slice(&1_u16.to_be_bytes());
    let mut last = "ECONNREFUSED";
    for _ in 0..2 {
        for server in servers {
            match timeout(Duration::from_secs(5), exchange(*server, &query, kind)).await {
                Ok(Ok(answer)) => return Ok(answer),
                Ok(Err(code)) => last = code,
                Err(_) => last = "ETIMEOUT",
            }
        }
    }
    Err(last)
}

async fn exchange(server: SocketAddr, query: &[u8], kind: u16) -> Answer {
    let socket = UdpSocket::bind(if server.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" }).await.map_err(|_| "ECONNREFUSED")?;
    socket.connect(server).await.map_err(|_| "ECONNREFUSED")?;
    socket.send(query).await.map_err(|_| "ECONNREFUSED")?;
    let mut packet = vec![0; 65535];
    loop {
        let n = socket.recv(&mut packet).await.map_err(|_| "ECONNREFUSED")?;
        if n < 12 || packet[..2] != query[..2] {
            continue;
        }
        packet.truncate(n);
        break;
    }
    if packet[2] & 2 != 0 {
        let mut tcp = TcpStream::connect(server).await.map_err(|_| "ECONNREFUSED")?;
        tcp.write_u16(query.len() as u16).await.map_err(|_| BAD)?;
        tcp.write_all(query).await.map_err(|_| BAD)?;
        packet.resize(usize::from(tcp.read_u16().await.map_err(|_| BAD)?), 0);
        tcp.read_exact(&mut packet).await.map_err(|_| BAD)?;
    }
    answers(&packet, query, kind)
}

fn word(packet: &[u8], at: usize) -> Result<u16, &'static str> {
    Ok(u16::from_be_bytes([*packet.get(at).ok_or(BAD)?, *packet.get(at + 1).ok_or(BAD)?]))
}

fn domain(packet: &[u8], start: usize) -> Result<(String, usize), &'static str> {
    let mut at = start;
    let mut end = None;
    let mut limit = start;
    let mut name = String::new();
    let mut length = 1;
    loop {
        let size = usize::from(*packet.get(at).ok_or(BAD)?);
        if size == 0 {
            return Ok((name, end.unwrap_or(at + 1)));
        }
        if size >= 192 {
            let offset = usize::from(word(packet, at)? & 0x3fff);
            if offset < 12 || offset >= limit {
                return Err(BAD);
            }
            end.get_or_insert(at + 2);
            at = offset;
            limit = offset;
            continue;
        }
        length += 1 + size;
        if size > 63 || length > 255 {
            return Err(BAD);
        }
        at += 1;
        if !name.is_empty() {
            name.push('.');
        }
        for &byte in packet.get(at..at + size).ok_or(BAD)? {
            match byte {
                b'"' | b'.' | b';' | b'\\' | b'(' | b')' | b'@' | b'$' => {
                    name.push('\\');
                    name.push(char::from(byte));
                }
                32..=126 => name.push(char::from(byte)),
                _ => name.push_str(&format!("\\{byte:03}")),
            }
        }
        at += size;
    }
}

fn txt(mut bytes: &[u8]) -> Result<String, &'static str> {
    let mut value = String::new();
    while let Some((&size, rest)) = bytes.split_first() {
        let (part, next) = rest.split_at_checked(usize::from(size)).ok_or(BAD)?;
        value.extend(part.iter().copied().map(char::from));
        bytes = next;
    }
    Ok(value)
}

fn answers(packet: &[u8], query: &[u8], kind: u16) -> Answer {
    if packet.len() < query.len() || packet[..2] != query[..2] || packet[2] & 0xfa != 0x80
        || word(packet, 4)? != 1 || !packet[12..query.len()].eq_ignore_ascii_case(&query[12..])
    {
        return Err(BAD);
    }
    match packet[3] & 15 {
        0 => {}
        1 => return Err("EFORMERR"),
        2 => return Err("ESERVFAIL"),
        3 => return Ok(vec![]),
        4 => return Err("ENOTIMP"),
        5 => return Err("EREFUSED"),
        _ => return Err(BAD),
    }
    let mut at = query.len();
    let mut values = Vec::new();
    let mut has_address = false;
    for _ in 0..word(packet, 6)? {
        at = domain(packet, at)?.1;
        let tag = word(packet, at)?;
        let class = word(packet, at + 2)?;
        let size = usize::from(word(packet, at + 8)?);
        at += 10;
        let data = packet.get(at..at + size).ok_or(BAD)?;
        if class == 1 && tag == kind {
            match kind {
                1 => {
                    let address: [u8; 4] = data.try_into().map_err(|_| BAD)?;
                    values.push(Ipv4Addr::from(address).to_string());
                }
                5 => {
                    let (name, end) = domain(packet, at)?;
                    if end != at + size {
                        return Err(BAD);
                    }
                    if values.is_empty() {
                        values.push(name);
                    }
                }
                16 => values.push(txt(data)?),
                _ => return Err(BAD),
            }
        }
        has_address |= class == 1 && tag == 1 && size == 4;
        at += size;
    }
    if kind == 5 && values.is_empty() && has_address {
        values.push(domain(packet, 12)?.0);
    }
    Ok(values)
}
