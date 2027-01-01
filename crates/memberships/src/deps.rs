// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use madops_base::Platform;
use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::front::start::url_host;
use madops_base::identity::provider::CheckedSession;
use madops_base::identity::zitadel::{PortalPlace, SignInProof, ZitadelMemberPasswords};
use madops_base::kit::cloud_storage::CloudStorage;
use madops_base::seams::rooms::LiveRooms;

use crate::video::cdn::{CdnOptions, CdnSigner};
use crate::video::serve::MediaServer;
use crate::video::storage::{CloudVideoStore, FileVideoStore, VideoStore};
use crate::video::transcode::{FfmpegTranscoder, Transcoder};
use crate::video::videos::VideoWorker;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortalSignIn {
    pub account_id: String,
    pub portal_id: String,
    pub brand_id: String,
}

#[async_trait]
pub trait MemberPasswords: Send + Sync {
    async fn set_password(&self, portal: &PortalSignIn, email: &str, password: &str) -> Result<String, Error>;
    async fn check_password(&self, portal: &PortalSignIn, email: &str, password: &str) -> Result<Option<CheckedSession>, Error>;
    async fn end_sessions(&self, account_id: &str, subject: &str) -> Result<(), Error>;
    fn finishes_sign_in(&self) -> bool;
    async fn finish_sign_in(&self, portal: &PortalSignIn, auth_request: &str, proof: SignInProof<'_>) -> Result<Option<String>, Error>;
}

struct ZitadelPasswords(Arc<ZitadelMemberPasswords>);

fn portal_place(portal: &PortalSignIn) -> PortalPlace {
    PortalPlace { account_id: portal.account_id.clone(), portal_id: portal.portal_id.clone(), brand_id: portal.brand_id.clone() }
}

#[async_trait]
impl MemberPasswords for ZitadelPasswords {
    async fn set_password(&self, portal: &PortalSignIn, email: &str, password: &str) -> Result<String, Error> {
        Ok(self.0.set_password(&portal_place(portal), email, password).await?)
    }

    async fn check_password(&self, portal: &PortalSignIn, email: &str, password: &str) -> Result<Option<CheckedSession>, Error> {
        Ok(self.0.check_password(&portal_place(portal), email, password).await?)
    }

    async fn end_sessions(&self, account_id: &str, subject: &str) -> Result<(), Error> {
        Ok(self.0.end_sessions(account_id, subject).await?)
    }

    fn finishes_sign_in(&self) -> bool {
        true
    }

    async fn finish_sign_in(&self, portal: &PortalSignIn, auth_request: &str, proof: SignInProof<'_>) -> Result<Option<String>, Error> {
        Ok(self.0.finish_sign_in(&portal_place(portal), auth_request, proof).await?)
    }
}

#[cfg(feature = "harness")]
mod bridged {
    use std::sync::Arc;

    use async_trait::async_trait;
    use madops_base::error::Error;
    use madops_base::harness::HarnessBridge;
    use madops_base::identity::provider::CheckedSession;
    use madops_base::identity::zitadel::SignInProof;
    use madops_base::seams::networks::bridge::call;
    use serde_json::{Value, json};

    use super::{MemberPasswords, PortalSignIn};

    pub struct BridgedPasswords(pub Arc<dyn HarnessBridge>);

    fn portal_json(portal: &PortalSignIn) -> Value {
        json!({ "accountId": portal.account_id, "portalId": portal.portal_id, "brandId": portal.brand_id })
    }

    impl BridgedPasswords {
        async fn ask(&self, method: &str, args: Vec<Value>) -> Result<Value, Error> {
            call(self.0.as_ref(), &format!("fakes/memberships/passwords/{method}"), args).await.map_err(|thrown| Error::other(thrown.message))
        }
    }

    #[async_trait]
    impl MemberPasswords for BridgedPasswords {
        async fn set_password(&self, portal: &PortalSignIn, email: &str, password: &str) -> Result<String, Error> {
            let answer = self.ask("setPassword", vec![portal_json(portal), json!(email), json!(password)]).await?;
            answer.get("subject").and_then(Value::as_str).map(str::to_owned).ok_or_else(|| Error::other("setPassword: the harness answered no subject"))
        }

        async fn check_password(&self, portal: &PortalSignIn, email: &str, password: &str) -> Result<Option<CheckedSession>, Error> {
            let answer = self.ask("checkPassword", vec![portal_json(portal), json!(email), json!(password)]).await?;
            Ok(answer.as_str().map(|subject| CheckedSession { id: email.to_owned(), token: String::new(), user_id: subject.to_owned() }))
        }

        async fn end_sessions(&self, account_id: &str, subject: &str) -> Result<(), Error> {
            self.ask("endSessions", vec![json!({ "accountId": account_id }), json!(subject)]).await.map(|_| ())
        }

        fn finishes_sign_in(&self) -> bool {
            true
        }

        async fn finish_sign_in(&self, portal: &PortalSignIn, auth_request: &str, proof: SignInProof<'_>) -> Result<Option<String>, Error> {
            let (email, how) = match proof {
                SignInProof::Checked(session) => (session.id.as_str(), None),
                SignInProof::Link(email) => (email, Some("link")),
            };
            let args = [portal_json(portal), json!(auth_request), json!(email)].into_iter().chain(how.map(|how| json!(how))).collect();
            let answer = self.ask("finishSignIn", args).await?;
            Ok(answer.get("callbackUrl").and_then(Value::as_str).map(str::to_owned))
        }
    }
}

pub const HARNESS_MEDIA_ORIGIN: &str = "https://media.mados-cdn.test";

pub struct Deps {
    pub platform: Platform,
    pub store: Arc<dyn VideoStore>,
    pub signer: Arc<CdnSigner>,
    pub transcoder: Arc<dyn Transcoder>,
    pub player_key: Vec<u8>,
    pub videos: VideoWorker,
    pub media: Option<MediaServer>,
    harness: bool,
    own_rooms: Option<Arc<dyn LiveRooms>>,
    own_passwords: Option<Arc<dyn MemberPasswords>>,
}

impl Deps {
    pub fn new(platform: &Platform) -> Result<Self, Error> {
        #[cfg(feature = "harness")]
        if let Some(bridge) = madops_base::harness::bridge(&platform.seams) {
            use madops_base::seams::rooms::bridged::BridgedRooms;

            let store: Arc<dyn VideoStore> = Arc::new(crate::video::storage::MemoryVideoStore::default());
            let signer = Arc::new(CdnSigner::new(CdnOptions { origin: HARNESS_MEDIA_ORIGIN.to_owned(), key_name: "harness".to_owned(), key: URL_SAFE_NO_PAD.encode(madops_base::identity::crypto::random_bytes(16)) })?);
            let transcoder: Arc<dyn Transcoder> = Arc::new(crate::video::transcode::StubTranscoder);
            return Ok(Self {
                platform: platform.clone(),
                videos: VideoWorker::new(store.clone(), transcoder.clone()),
                media: Some(MediaServer { store: store.clone(), signer: signer.clone(), platform: platform.clone() }),
                store,
                signer,
                transcoder,
                player_key: madops_base::identity::crypto::random_bytes(32),
                harness: true,
                own_rooms: Some(Arc::new(BridgedRooms::at(bridge.clone(), true, "fakes/memberships/rooms"))),
                own_passwords: Some(Arc::new(bridged::BridgedPasswords(bridge))),
            });
        }
        let file_host = url_host(&platform.settings()?.file_origin).ok_or_else(|| Error::other("Invalid URL"))?;
        let origin = platform.env.get("MADOS_MEDIA_ORIGIN").cloned().unwrap_or_else(|| format!("https://media.{file_host}"));
        let dir = platform.env.get("MADOS_MEDIA_DIR");
        let store: Arc<dyn VideoStore> = match dir {
            Some(dir) => Arc::new(FileVideoStore { dir: dir.clone() }),
            None => {
                let bucket = platform.env.get("MADOS_MEDIA_BUCKET").cloned().unwrap_or_else(|| {
                    let environment = platform.env.get("MADOS_ENVIRONMENT").map_or("local", String::as_str);
                    format!("{environment}-media")
                });
                Arc::new(CloudVideoStore(CloudStorage::new(&bucket)))
            }
        };
        let key = match platform.env.get("MADOS_MEDIA_CDN_KEY") {
            Some(key) => key.to_owned(),
            None => URL_SAFE_NO_PAD.encode(&platform.key("media-cdn")?[..16]),
        };
        let signer = Arc::new(CdnSigner::new(CdnOptions { origin, key_name: platform.env.get("MADOS_MEDIA_CDN_KEY_NAME").cloned().unwrap_or_else(|| "media".to_owned()), key })?);
        let transcoder: Arc<dyn Transcoder> = Arc::new(FfmpegTranscoder::new());
        Ok(Self {
            platform: platform.clone(),
            videos: VideoWorker::new(store.clone(), transcoder.clone()),
            media: dir.map(|_| MediaServer { store: store.clone(), signer: signer.clone(), platform: platform.clone() }),
            store,
            signer,
            transcoder,
            player_key: platform.key("video-player")?.to_vec(),
            harness: false,
            own_rooms: None,
            own_passwords: None,
        })
    }

    pub fn passwords(&self) -> Option<Arc<dyn MemberPasswords>> {
        if self.harness {
            return self.own_passwords.clone();
        }
        self.platform.seams.find::<ZitadelMemberPasswords>().map(|p| Arc::new(ZitadelPasswords(p)) as Arc<dyn MemberPasswords>)
    }

    pub fn rooms(&self) -> Option<Arc<dyn LiveRooms>> {
        if self.harness {
            return self.own_rooms.clone();
        }
        madops_base::seams::rooms::live_rooms(&self.platform.seams)
    }

    pub fn rooms_url(&self) -> Option<String> {
        if self.harness {
            return Some("wss://rooms.harness.example".to_owned());
        }
        self.rooms().and(self.platform.env("LIVEKIT_URL").filter(|url| !url.is_empty()).map(str::to_owned))
    }
}

pub fn deps(ctx: &Ctx) -> Result<Arc<Deps>, Error> {
    ctx.services.seams().find::<Deps>().ok_or_else(|| Error::other("The memberships module was not given its parts at start-up."))
}
