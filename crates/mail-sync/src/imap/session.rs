// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use futures::future::{BoxFuture, FutureExt, Shared, join_all};
use madops_base::error::Error;
use madops_base::front::imap::{FolderCursor, ImapConnection, ImapError};
use madops_base::front::log::report_error;
use madops_base::js::date_parse;
use madops_base::json::{iso_ms, stringify};
use madops_base::params;
use madops_base::seams::mail_sync::{MailFile, MailFolder};
use madops_base::shared::js::len16;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

use super::{SESSION_RETRY, imap_failure};
use crate::http::{Failure, Kind, Result as Work};
use crate::mime::{arrived_at, files, read};
use crate::provider::{HOUR, Pulled};
use crate::service::{Service, SignIn};

const PER_PULL: usize = 200;

struct Cursor {
    at: i64,
    inbox: Option<FolderCursor>,
    sent: Option<FolderCursor>,
}

fn folder_state(state: &Value) -> Option<FolderCursor> {
    Some(FolderCursor { validity: state["v"].as_str()?.into(), uid: state["u"].as_f64()? as u32, since_ms: state["since"].as_f64().map(|n| n as i64) })
}

fn read_cursor(cursor: Option<&str>) -> Option<Cursor> {
    let c: Value = serde_json::from_str(cursor?).ok()?;
    let f = &c["f"];
    if c["p"] != "imap" || !(f.is_object() || f.is_array()) {
        return None;
    }
    Some(Cursor { at: c["t"].as_f64()? as i64, inbox: folder_state(&f["inbox"]), sent: folder_state(&f["sent"]) })
}

async fn pull(client: &mut ImapConnection, cursor: Option<Cursor>, now: i64, from: i64) -> Result<Pulled, ImapError> {
    let sent = client.sent().await?;
    let since = cursor.as_ref().map_or(from, |c| c.at.saturating_sub(HOUR));
    let mut folders = json!({});
    let mut mail = Vec::new();
    let mut more = false;
    for (key, path, folder, state) in [
        ("inbox", Some("INBOX"), MailFolder::Inbox, cursor.as_ref().and_then(|c| c.inbox.as_ref())),
        ("sent", sent.as_deref(), MailFolder::Sent, cursor.as_ref().and_then(|c| c.sent.as_ref())),
    ] {
        let Some(path) = path else { continue };
        let page = client.pull(path, state, PER_PULL.saturating_sub(mail.len()), since).await?;
        let next = page.state;
        for message in page.messages {
            let mut m = read(message.source.as_deref().unwrap_or_default(), folder, now, || format!("{}:{}:{path}", next.validity, message.uid));
            m.message_id = m.message_id.filter(|id| len16(id) <= 400);
            m.id = match &m.message_id {
                Some(id) => format!("{key}:{id}"),
                None => format!("{key}:{}:{}", next.validity, message.uid),
            };
            m.authentication = None;
            m.at = iso_ms(message.internal_date_ms.map_or(now, |ms| arrived_at(ms, now)));
            mail.push(m);
        }
        folders[key] = json!({"v":next.validity,"u":next.uid});
        if let Some(since) = next.since_ms {
            folders[key]["since"] = json!(since);
        }
        more |= page.more;
    }
    mail.sort_by_key(|m| date_parse(&m.at));
    Ok(Pulled { mail, cursor: stringify(&json!({"p":"imap","t":now,"f":folders})), more, backlog: i64::from(more) })
}

async fn source(client: &mut ImapConnection, at: &str, now: i64) -> Result<Option<Vec<u8>>, ImapError> {
    let mut parts = at.splitn(3, ':');
    let (Some(validity), Some(uid), Some(path)) = (parts.next(), parts.next().and_then(|n| n.parse::<u32>().ok()), parts.next()) else { return Ok(None) };
    let before = FolderCursor { validity: validity.into(), uid: uid.saturating_sub(1), since_ms: None };
    let page = client.pull(path, Some(&before), 1, now).await?;
    Ok(page.messages.into_iter().find(|m| m.uid == uid && page.state.validity == validity).and_then(|m| m.source))
}

async fn probe(client: &mut ImapConnection, cursor: Cursor) -> Result<bool, ImapError> {
    let sent = client.sent().await?;
    for (path, state) in [(sent.as_deref(), cursor.sent), (Some("INBOX"), cursor.inbox)] {
        let Some(path) = path else { continue };
        let Some(state) = state.filter(|s| s.since_ms.is_none()) else { return Ok(true) };
        let status = client.status(path).await?;
        let Some(next) = status.uid_next else { continue };
        let validity = status.uid_validity.map_or_else(|| "undefined".into(), |v| v.to_string());
        if validity != state.validity || next.saturating_sub(1) > state.uid {
            return Ok(true);
        }
    }
    Ok(false)
}

type Reply<T> = oneshot::Sender<Work<T>>;

enum Command {
    Pull(Option<Cursor>, i64, i64, Reply<Pulled>),
    Probe(Cursor, Reply<bool>),
    Source(String, i64, Reply<Option<Vec<u8>>>),
    Sent(Reply<Option<String>>),
    Append(String, Vec<u8>, i64, Reply<()>),
    Close,
}

fn reply<T>(to: Reply<T>, result: Result<T, ImapError>, host: &str) -> bool {
    let connected = result.as_ref().err().is_none_or(|e| matches!(e.code, "CommandFailed" | "AppendLimit"));
    let _ = to.send(result.map_err(|e| imap_failure(e, host)));
    connected
}

fn closed() -> Failure {
    Failure::new(Kind::Unavailable, "The IMAP connection closed.")
}

#[derive(Clone)]
pub(crate) struct Session {
    commands: mpsc::UnboundedSender<Command>,
    ready: Shared<BoxFuture<'static, Work<()>>>,
}

impl Session {
    async fn call<T>(&self, command: impl FnOnce(Reply<T>) -> Command) -> Work<T> {
        let (to, result) = oneshot::channel();
        self.commands.send(command(to)).map_err(|_| closed())?;
        result.await.map_err(|_| closed())?
    }

    pub async fn pull(&self, cursor: Option<&str>, now: i64, from: i64) -> Work<Pulled> {
        self.call(|to| Command::Pull(read_cursor(cursor), now, from, to)).await
    }

    pub async fn probe(&self, cursor: Option<&str>) -> Work<bool> {
        let Some(cursor) = read_cursor(cursor) else { return Ok(true) };
        self.call(|to| Command::Probe(cursor, to)).await
    }

    pub async fn files(&self, at: &str, now: i64) -> Work<Vec<MailFile>> {
        let source = self.call(|to| Command::Source(at.into(), now, to)).await?;
        Ok(files(&source.ok_or_else(|| Failure::new(Kind::Gone, "The mail is no longer in its folder."))?)?)
    }

    pub(super) async fn sent(&self) -> Work<Option<String>> {
        self.call(Command::Sent).await
    }

    pub(super) async fn append(&self, path: String, raw: Vec<u8>, now: i64) -> Work<()> {
        self.call(|to| Command::Append(path, raw, now, to)).await
    }
}

pub struct Running {
    session: Session,
    task: JoinHandle<()>,
}

impl Running {
    fn start(service: Service, row: SignIn) -> Self {
        let (commands, receive) = mpsc::unbounded_channel();
        let (ready, wait) = oneshot::channel();
        let sender = commands.clone();
        let task = tokio::spawn(async move {
            service.serve_session(&row, ready, receive).await;
            let mut state = service.state.lock().unwrap();
            if state.sessions.get(&row.reference).is_some_and(|s| s.session.commands.same_channel(&sender)) {
                state.sessions.remove(&row.reference);
            }
        });
        let session = Session { commands, ready: async move { wait.await.unwrap_or_else(|_| Err(closed())) }.boxed().shared() };
        Self { session, task }
    }

    async fn close(self) {
        let _ = self.session.commands.send(Command::Close);
        let _ = self.task.await;
    }
}

impl Service {
    async fn open_session(&self, row: &SignIn) -> Work<(ImapConnection, String)> {
        let login = self.imap_login(row).await?;
        let mut client = self.connect_imap(&login).await?;
        client.select("INBOX").await.map_err(|e| imap_failure(e, &login.host))?;
        Ok((client, login.host))
    }

    async fn serve_session(&self, row: &SignIn, ready: Reply<()>, mut commands: mpsc::UnboundedReceiver<Command>) {
        let (mut client, host) = match self.open_session(row).await {
            Ok(open) => open,
            Err(e) => {
                let _ = ready.send(Err(e));
                return;
            }
        };
        self.enqueue(&row.reference);
        let _ = ready.send(Ok(()));
        loop {
            let mut received = None;
            let changed = client.idle_until(async { received = commands.recv().await }).await;
            match changed {
                Ok(true) => self.enqueue(&row.reference),
                Ok(false) => {}
                Err(_) => return,
            }
            let connected = match received {
                None => continue,
                Some(Command::Close) => {
                    client.logout().await;
                    return;
                }
                Some(Command::Pull(cursor, now, from, to)) => reply(to, pull(&mut client, cursor, now, from).await, &host),
                Some(Command::Probe(cursor, to)) => reply(to, probe(&mut client, cursor).await, &host),
                Some(Command::Source(at, now, to)) => reply(to, source(&mut client, &at, now).await, &host),
                Some(Command::Sent(to)) => reply(to, client.sent().await, &host),
                Some(Command::Append(path, raw, now, to)) => reply(to, client.append_sent(&path, &raw, now).await, &host),
            };
            if !connected {
                return;
            }
        }
    }

    fn session(&self, row: &SignIn) -> Session {
        let mut state = self.state.lock().unwrap();
        let running = state.sessions.entry(row.reference.clone()).or_insert_with(|| Running::start(self.clone(), row.clone()));
        running.session.clone()
    }

    pub(crate) async fn imap_session(&self, row: &SignIn) -> Work<Session> {
        let session = self.session(row);
        session.ready.clone().await?;
        Ok(session)
    }

    pub async fn close_session(&self, reference: &str) {
        let session = self.state.lock().unwrap().sessions.remove(reference);
        if let Some(session) = session {
            session.close().await;
        }
    }

    pub async fn close_sessions(&self) {
        let sessions = std::mem::take(&mut self.state.lock().unwrap().sessions);
        join_all(sessions.into_values().map(Running::close)).await;
    }

    pub async fn imap_sessions(&self, t: i64) -> Result<(), Error> {
        let open: Vec<_> = self.state.lock().unwrap().sessions.keys().cloned().collect();
        if !open.is_empty() {
            let gone = self
                .system()
                .await?
                .query("SELECT ref FROM mail_sync.sign_ins WHERE ref = ANY ($1::text[]) AND NOT tenancy.sub_account_live(account_id, sub_account_id)", params![open])
                .await?;
            for row in gone {
                self.close_session(&row.string("ref")).await;
            }
        }
        let rows = self.system().await?.query(
            "SELECT * FROM mail_sync.sign_ins WHERE provider = 'imap' AND status = 'live' AND (limited_until IS NULL OR limited_until <= $1) AND tenancy.sub_account_live(account_id, sub_account_id)",
            params![iso_ms(t)],
        ).await?;
        for row in rows.into_iter().map(SignIn::from) {
            let mut state = self.state.lock().unwrap();
            if state.sessions.contains_key(&row.reference) || state.session_retry.get(&row.reference).copied().unwrap_or_default() > t {
                continue;
            }
            let running = Running::start(self.clone(), row.clone());
            let ready = running.session.ready.clone();
            state.sessions.insert(row.reference.clone(), running);
            let service = self.clone();
            state.tasks.retain(|task| !task.is_finished());
            state.tasks.push(tokio::spawn(async move {
                if let Err(e) = ready.await {
                    service.state.lock().unwrap().session_retry.insert(row.reference.clone(), t + SESSION_RETRY);
                    if let Err(e) = service.failed(&row, e).await {
                        report_error("mail-sync", &e.to_string());
                    }
                } else {
                    service.state.lock().unwrap().session_retry.remove(&row.reference);
                }
            }));
        }
        Ok(())
    }
}
