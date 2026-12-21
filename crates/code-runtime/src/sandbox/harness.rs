// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::process::ExitStatusExt;
use std::process::ExitStatus;
use std::time::Duration;

use futures::FutureExt;
use futures::future::BoxFuture;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixListener;
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};

pub struct Sandbox {
    pub stdin: Option<ChildStdin>,
    pub stdout: Option<ChildStdout>,
    pub stderr: Option<ChildStderr>,
    process: Process,
}

enum Process {
    Local(Child),
    Hosted {
        pid: u32,
        control: tokio::net::unix::OwnedWriteHalf,
        status: BoxFuture<'static, io::Result<ExitStatus>>,
    },
}

async fn pipe(listener: &UnixListener) -> io::Result<OwnedFd> {
    Ok(listener.accept().await?.0.into_std()?.into())
}

pub async fn spawn(mut command: Command) -> io::Result<Sandbox> {
    let Some(dir) = std::env::var_os("MADOPS_HARNESS_SANDBOXES") else {
        let mut child = command.spawn()?;
        return Ok(Sandbox {
            stdin: child.stdin.take(),
            stdout: child.stdout.take(),
            stderr: child.stderr.take(),
            process: Process::Local(child),
        });
    };
    let id = format!("{:016x}", rand::random::<u64>());
    let path = std::path::Path::new(&dir).join(&id);
    let listener = UnixListener::bind(&path)?;
    let cmd = command.as_std();
    let args: Vec<_> = cmd.get_args().map(|v| v.to_string_lossy()).collect();
    let env: std::collections::BTreeMap<_, _> = cmd.get_envs()
        .filter_map(|(k, v)| Some((k.to_string_lossy(), v?.to_string_lossy())))
        .collect();
    let request = json!({ "args": args, "env": env }).to_string();
    println!("{}", json!({ "message": "sandbox", "id": id }));
    let result = tokio::time::timeout(Duration::from_secs(10), accept(listener, &request)).await;
    let _ = std::fs::remove_file(path);
    result?
}

async fn accept(listener: UnixListener, request: &str) -> io::Result<Sandbox> {
    listener.accept().await?.0.write_all(request.as_bytes()).await?;
    let mut socket = listener.accept().await?.0;
    let stdin = ChildStdin::from_std(pipe(&listener).await?.into())?;
    let stdout = ChildStdout::from_std(pipe(&listener).await?.into())?;
    let stderr = ChildStderr::from_std(pipe(&listener).await?.into())?;
    let pid = socket.read_u32_le().await?;
    let (mut reader, control) = socket.into_split();
    let status = async move { reader.read_i32_le().await.map(ExitStatus::from_raw) }.boxed();
    Ok(Sandbox {
        stdin: Some(stdin),
        stdout: Some(stdout),
        stderr: Some(stderr),
        process: Process::Hosted { pid, control, status },
    })
}

impl Sandbox {
    pub fn id(&self) -> Option<u32> {
        match &self.process {
            Process::Hosted { pid, .. } => Some(*pid),
            Process::Local(child) => child.id(),
        }
    }

    pub fn start_kill(&mut self) -> io::Result<()> {
        match &mut self.process {
            Process::Hosted { control, .. } => control.as_ref().try_write(&[1]).map(|_| ()),
            Process::Local(child) => child.start_kill(),
        }
    }

    pub async fn wait(&mut self) -> io::Result<ExitStatus> {
        match &mut self.process {
            Process::Hosted { status, .. } => status.await,
            Process::Local(child) => child.wait().await,
        }
    }
}
