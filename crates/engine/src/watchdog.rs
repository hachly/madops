// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::ffi::OsStr;
use std::io::{self, ErrorKind};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::{
    net::UnixDatagram,
    process::{CommandExt, parent_id},
};
use std::process::{self, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use madops_base::clock::{Clock, SystemClock};
use madops_base::error::Error;
use madops_base::json::iso_ms;
use serde_json::json;

use crate::lock;

const CHILD: &str = "madops-send-watchdog";
const TICK: Duration = Duration::from_millis(250);

pub fn enter() {
    if std::env::args_os().next().as_deref() == Some(OsStr::new(CHILD)) {
        process::exit(if monitor().is_ok() { 0 } else { 2 })
    }
}

fn monitor() -> io::Result<()> {
    let parent = parent_id();
    let socket = UnixDatagram::from(io::stdin().as_fd().try_clone_to_owned()?);
    let mut buf = [0; 1024];
    socket.set_read_timeout(Some(Duration::from_secs(10)))?;
    let size = socket.recv(&mut buf)?;
    let (pid, limit, worker): (u32, i64, String) = serde_json::from_slice(&buf[..size])?;
    if pid != parent || pid <= 1 || limit <= 1000 {
        return Err(ErrorKind::InvalidInput.into());
    }
    #[cfg(target_os = "linux")]
    if std::fs::read_link(format!("/proc/{pid}/exe"))? != std::env::current_exe()? {
        return Err(ErrorKind::PermissionDenied.into());
    }
    let mut wall = SystemClock.now();
    let mut beat = Instant::now();
    socket.send(b"ready")?;
    socket.set_read_timeout(Some(TICK))?;
    loop {
        match socket.recv(&mut buf) {
            Ok(8) => {
                beat = Instant::now();
                wall = wall.max(i64::from_be_bytes(buf[..8].try_into().unwrap()));
            }
            Ok(_) => {}
            Err(e)
                if matches!(
                    e.kind(),
                    ErrorKind::WouldBlock | ErrorKind::Interrupted | ErrorKind::TimedOut
                ) => {}
            Err(e) => return Err(e),
        }
        if parent_id() != pid {
            return Ok(());
        }
        let now = SystemClock.now();
        let elapsed = (beat.elapsed().as_millis() as i64).max(now - wall);
        if elapsed > limit {
            eprintln!(
                "{}",
                json!({"t":iso_ms(now),"worker":worker,"ev":"watchdog_kill","silentMs":elapsed,"limitMs":limit})
            );
            if parent_id() == pid {
                terminate(pid);
            }
            return Ok(());
        }
    }
}

pub fn terminate(pid: u32) {
    unsafe extern "C" {
        fn kill(pid: i32, signal: i32) -> i32;
    }
    if let Ok(id) = i32::try_from(pid)
        && id > 0
    {
        unsafe {
            kill(id, 9);
        }
    }
}

struct Worker {
    process: tokio::process::Child,
    socket: UnixDatagram,
}

impl Worker {
    fn launch(limit: i64, worker: &str) -> io::Result<Self> {
        let (socket, child) = UnixDatagram::pair()?;
        let mut command = Command::new(std::env::current_exe()?);
        command.arg0(CHILD).env("TOKIO_WORKER_THREADS", "1").stdin(Stdio::from(OwnedFd::from(child)));
        let process = tokio::process::Command::from(command).kill_on_drop(true).spawn()?;
        let guard = Self { process, socket };
        guard
            .socket
            .send(&serde_json::to_vec(&(process::id(), limit, worker))?)?;
        let mut buf = [0; 5];
        let until = Instant::now() + Duration::from_secs(10);
        loop {
            let remaining = until.checked_duration_since(Instant::now()).ok_or(ErrorKind::TimedOut)?;
            guard.socket.set_read_timeout(Some(remaining))?;
            match guard.socket.recv(&mut buf) {
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Ok(_) => break,
                Err(e) => return Err(e),
            };
        }
        if &buf != b"ready" {
            return Err(ErrorKind::InvalidData.into());
        }
        guard.socket.set_nonblocking(true)?;
        Ok(guard)
    }

    fn send(&mut self, bytes: &[u8]) -> bool {
        matches!(self.process.try_wait(), Ok(None))
            && self
                .socket
                .send(bytes)
                .map_or_else(|e| e.kind() == ErrorKind::WouldBlock, |_| true)
    }
}

pub struct Watchdog(Mutex<Option<Worker>>);

impl Watchdog {
    pub async fn start(limit: i64, worker: String) -> Result<Arc<Self>, Error> {
        let name = worker.clone();
        let child = tokio::task::spawn_blocking(move || Worker::launch(limit, &name))
            .await
            .map_err(|e| Error::other(e.to_string()))?
            .map_err(|_| Error::other("the stall watchdog did not start"))?;
        let watch = Arc::new(Self(Mutex::new(Some(child))));
        let task = Arc::downgrade(&watch);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_millis(500)).await;
                let Some(watch) = task.upgrade() else { break };
                if watch.send(&SystemClock.now().to_be_bytes()) {
                    continue;
                }
                lock(&watch.0).take();
                tokio::time::sleep(Duration::from_secs(1)).await;
                let name = worker.clone();
                if let Ok(Ok(next)) =
                    tokio::task::spawn_blocking(move || Worker::launch(limit, &name)).await
                {
                    *lock(&watch.0) = Some(next);
                }
            }
        });
        Ok(watch)
    }

    fn send(&self, data: &[u8]) -> bool {
        lock(&self.0).as_mut().is_some_and(|c| c.send(data))
    }

    pub fn live(&self) -> bool {
        self.send(&[0])
    }
}
