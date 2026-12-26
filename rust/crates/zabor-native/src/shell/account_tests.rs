use super::account::{Error, Operation, Outcome, PrivacyAction, ProfileAction, RosterAction, VoiceAction};
use super::{Application, ApplicationError, Command, UiEvent};
use crate::auth::{AuthError, Credentials, Registration};
use crate::critical_intents::{CriticalAction, IntentScope};
use crate::protocol::{encode, Decoder};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, oneshot, Notify};
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message;
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

#[path = "account_achievement_tests.rs"]
mod achievements;
#[path = "account_chat_tests.rs"]
mod chat;
#[path = "account_incoming_tests.rs"]
mod incoming;
#[path = "account_logout_tests.rs"]
mod logout;
#[path = "account_resume_tests.rs"]
mod resume;
#[cfg(windows)]
#[path = "account_stream_tests.rs"]
mod stream;

struct Fixture {
    endpoint: String,
    held: Arc<Notify>,
    release: Arc<Notify>,
    methods: mpsc::Receiver<String>,
    settings_payloads: Arc<Mutex<Vec<Value>>>,
    roster_requests: Arc<Mutex<Vec<(String, Value)>>>,
    stream_requests: Arc<Mutex<Vec<Value>>>,
    injected: mpsc::Sender<(Value, oneshot::Sender<()>)>,
    stop: CancellationToken,
    server: tokio::task::JoinHandle<()>,
}

impl Fixture {
    async fn emit(&self, target: &str, arguments: Value) {
        let (sender, receiver) = oneshot::channel();
        self.injected
            .send((
                json!({"type":1,"target":target,"arguments":arguments}),
                sender,
            ))
            .await
            .unwrap();
        timeout(Duration::from_secs(3), receiver)
            .await
            .unwrap()
            .unwrap();
    }

    async fn finish(self) {
        self.stop.cancel();
        timeout(Duration::from_secs(3), self.server)
            .await
            .unwrap()
            .unwrap();
    }
}

fn response(method: &str) -> Value {
    match method {
        "CheckUserExists" | "EnableCallResume" => json!(true),
        "Ping" => json!(0),
        "Login" | "Register" => json!({"id":"owner","username":"fixture","displayName":"Fixture"}),
        "GetChannels" | "GetFriends" | "GetFriendRequests" | "GetChannelInvites" => json!([]),
        "GetAudioSettings" => json!(
            "{\"inputVolume\":75,\"speechAnalyzer\":false,\"nativeOnly\":{\"fixture\":\"private\"}}"
        ),
        "SaveAudioSettings" => json!(true),
        "GetJokeOfTheDay" | "GetJokeOfTheDayLocalized" => json!("fixture"),
        "GetIceServers" => json!({"iceServers":[]}),
        "LeaveChannel" | "ReportTimeZone" => Value::Null,
        "GetRegistrationCaptcha" => json!({"id":"challenge","imageBase64":"fixture-image"}),
        "GetMyAchievements" | "GetUserAchievements" => json!("{}"),
        _ => panic!("unexpected account fixture method: {method}"),
    }
}

#[derive(Default)]
struct RosterFixture {
    channels: Vec<Value>,
    friends: Vec<Value>,
    requests: Vec<Value>,
    members: Vec<Value>,
}

impl RosterFixture {
    fn event(&mut self, event: &Value) {
        let first = &event["arguments"][0];
        match event["target"].as_str().unwrap() {
            "FriendRequestReceived" => self.requests.push(first.clone()),
            "FriendAdded" => self.friends.push(first.clone()),
            _ => {}
        }
    }

    fn reply(&mut self, request: &Value) -> Value {
        let method = request["target"].as_str().unwrap();
        let args = &request["arguments"];
        match method {
            "GetChannels" => json!(self.channels),
            "GetFriends" => json!(self.friends),
            "GetFriendRequests" => json!(self.requests),
            "CreateChannel" => {
                let channel = json!({"id":"created","name":args[0],"ownerId":"owner"});
                self.channels.push(channel.clone());
                self.members = vec![
                    json!({"id":"member","username":"member","displayName":"Member","password":"fixture-only"}),
                ];
                channel
            }
            "UpdateChannel" => {
                if let Some(channel) = self
                    .channels
                    .iter_mut()
                    .find(|channel| channel["id"] == args[0]["channelId"])
                {
                    channel["name"] = args[0]["name"].clone();
                    json!(true)
                } else {
                    json!(false)
                }
            }
            "QuitAccessChannel" => {
                self.channels.retain(|channel| channel["id"] != args[0]);
                Value::Null
            }
            "SendFriendRequest" => json!(true),
            "AcceptFriendRequest" | "DeclineFriendRequest" => {
                if let Some(index) = self.requests.iter().position(|user| user["id"] == args[0]) {
                    let user = self.requests.remove(index);
                    if method == "AcceptFriendRequest" {
                        self.friends.push(user);
                    }
                }
                Value::Null
            }
            "RemoveFriend" => {
                self.friends.retain(|user| user["id"] != args[0]);
                json!(true)
            }
            "DeclineChannelInvite" => json!(true),
            "GetChannelMembersList" => json!(self.members),
            "KickFromChannel" => {
                let previous = self.members.len();
                self.members.retain(|user| user["id"] != args[1]);
                json!(self.members.len() < previous)
            }
            "UpdateProfile" | "SetShowLastOnline" => Value::Null,
            "UpdateUserPassword" | "DeleteMyAccount" => json!(true),
            "GetUserByUsername" => {
                if args[0] == "missing" {
                    Value::Null
                } else {
                    json!({"id":"peer","username":args[0],"displayName":"Peer","password":"fixture-only"})
                }
            }
            _ => response(method),
        }
    }
}

async fn fixture(hold: &'static str, result: Option<Result<Value, &'static str>>) -> Fixture {
    fixture_mode(hold, result, false).await
}

async fn fixture_mode(hold: &'static str, result: Option<Result<Value, &'static str>>, terminal_stream: bool) -> Fixture {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/zabor_v3", listener.local_addr().unwrap());
    let held = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let stop = CancellationToken::new();
    let server_stop = stop.clone();
    let server_held = held.clone();
    let server_release = release.clone();
    let (sender, methods) = mpsc::channel(32);
    let settings_payloads = Arc::new(Mutex::new(Vec::new()));
    let payload_sink = settings_payloads.clone();
    let roster_requests = Arc::new(Mutex::new(Vec::new()));
    let request_sink = roster_requests.clone();
    let stream_requests = Arc::new(Mutex::new(Vec::new()));
    let stream_sink = stream_requests.clone();
    let (injected, mut inject_events) = mpsc::channel::<(Value, oneshot::Sender<()>)>(32);
    let server = tokio::spawn(async move {
        let work = async {
            let (mut http, _) = listener.accept().await.unwrap();
            let mut header = Vec::new();
            while !header.ends_with(b"\r\n\r\n") {
                header.push(http.read_u8().await.unwrap());
                assert!(header.len() < 8192);
            }
            let body = json!({"connectionToken":"account-fixture","negotiateVersion":1,"availableTransports":[{"transport":"WebSockets","transferFormats":["Text"]}]}).to_string();
            http.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
            drop(http);
            let (tcp, _) = listener.accept().await.unwrap();
            let mut socket = tokio_tungstenite::accept_async(tcp).await.unwrap();
            assert_eq!(
                socket.next().await.unwrap().unwrap().into_text().unwrap(),
                "{\"protocol\":\"json\",\"version\":1}\u{1e}"
            );
            if hold == "handshake" {
                server_held.notify_one();
                server_release.notified().await;
            }
            if socket.send(Message::text("{}\u{1e}")).await.is_err() {
                return;
            }
            let mut decoder = Decoder::default();
            let mut waiting = None;
            let mut roster = RosterFixture::default();
            loop {
                tokio::select! {
                    Some((event, received)) = inject_events.recv() => {
                        roster.event(&event);
                        if socket.send(Message::text(encode(&event).unwrap())).await.is_err() { break; }
                        let _ = received.send(());
                    },
                    _ = server_release.notified(), if waiting.is_some() => {
                        let request: Value = waiting.take().unwrap();
                        let reply = match result.clone().unwrap_or_else(|| Ok(roster.reply(&request))) {
                            Ok(value) => json!({"type":3,"invocationId":request["invocationId"],"result":value}),
                            Err(error) => json!({"type":3,"invocationId":request["invocationId"],"error":error}),
                        };
                        if socket.send(Message::text(encode(&reply).unwrap())).await.is_err() { break; }
                    }
                    message = socket.next() => {
                        let Some(Ok(Message::Text(text))) = message else { break; };
                        for request in decoder.push(text.as_bytes()).unwrap() {
                            if request["type"] == 6 { continue; }
                            let method = request["target"].as_str().unwrap();
                            if matches!(method, "CreateChannel" | "UpdateChannel" | "QuitAccessChannel" | "SendFriendRequest" | "AcceptFriendRequest" | "DeclineFriendRequest" | "RemoveFriend" | "DeclineChannelInvite" | "GetUserByUsername" | "GetChannelMembersList" | "KickFromChannel" | "UpdateProfile" | "SetShowLastOnline") {
                                request_sink.lock().unwrap().push((method.into(), request["arguments"].clone()));
                            }
                            if method == "SaveAudioSettings" {
                                assert_eq!(request["arguments"].as_array().unwrap().len(), 1);
                                let payload: Value = serde_json::from_str(request["arguments"][0].as_str().unwrap()).unwrap();
                                assert!(payload.is_object());
                                assert!(payload.get("nativeAudioSync").is_none());
                                assert!(payload.get("nativeDesktop").is_none());
                                payload_sink.lock().unwrap().push(payload);
                            }
                            if matches!(method, "StartStream" | "StopStream") {
                                stream_sink.lock().unwrap().push(request.clone());
                            }
                            if method == "Ping" {
                                assert_eq!(request["arguments"], json!([]));
                                assert!(request["invocationId"].as_str().is_some_and(|id| !id.is_empty()));
                            } else {
                                sender.send(method.into()).await.unwrap();
                            }
                            if terminal_stream && method == "UpdateUserState" {
                                assert!(request.get("invocationId").is_none());
                                assert_eq!(request["arguments"].as_array().unwrap().len(), 1);
                                assert_eq!(request["arguments"][0]["userId"], "owner");
                                continue;
                            }
                            if method == "SendChatRelay" {
                                assert!(request.get("invocationId").is_none());
                                assert_eq!(request["arguments"].as_array().unwrap().len(), 2);
                                continue;
                            }
                            if matches!(method, "LeaveChannel" | "EndCall" | "StopStream") {
                                assert_eq!(request["arguments"], json!([]));
                                if request.get("invocationId").is_none() { continue; }
                            }
                            if matches!(method, "SendWebRTCOffer" | "SendWebRTCAnswer" | "SendIceCandidate" | "SendStreamViewState") {
                                assert!(request.get("invocationId").is_none());
                                assert_eq!(request["arguments"].as_array().unwrap().len(), 2);
                                assert!(request["arguments"][0].as_str().is_some());
                                assert!(request["arguments"][1].as_str().is_some());
                                continue;
                            }
                            if method == hold {
                                waiting = Some(request);
                                server_held.notify_one();
                            } else {
                                let reply = json!({"type":3,"invocationId":request["invocationId"],"result":roster.reply(&request)});
                                if socket.send(Message::text(encode(&reply).unwrap())).await.is_err() { return; }
                            }
                        }
                    }
                }
            }
        };
        tokio::select! {
            biased;
            _ = server_stop.cancelled() => {},
            _ = work => {},
        }
    });
    Fixture {
        endpoint,
        held,
        release,
        methods,
        settings_payloads,
        roster_requests,
        stream_requests,
        injected,
        stop,
        server,
    }
}

fn authenticate(registration: Option<Registration>) -> Operation {
    Operation::Authenticate {
        credentials: Credentials {
            username: "fixture".into(),
            password: Zeroizing::new("fixture-only".into()),
        },
        registration,
    }
}

fn application(fixture: &Fixture) -> (Application, Arc<Mutex<Vec<&'static str>>>) {
    application_with_profile(fixture, None)
}

fn application_with_profile(
    fixture: &Fixture,
    profile: Option<Arc<crate::profile::Profile>>,
) -> (Application, Arc<Mutex<Vec<&'static str>>>) {
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = events.clone();
    let application = Application::start(
        fixture.endpoint.clone(),
        profile,
        Arc::new(move |mut event| {
            while let UiEvent::Guarded(_, _, inner) = event {
                event = *inner;
            }
            if let Some(name) = match event {
                UiEvent::SignedIn(_) => Some("signed-in"),
                UiEvent::SignedOut => Some("signed-out"),
                _ => None,
            } {
                sink.lock().unwrap().push(name);
            }
        }),
        Arc::new(|_| panic!("account fixture must not capture media")),
    )
    .unwrap();
    (application, events)
}

async fn authenticate_before_held_voice(application: &Application, fixture: &Fixture) {
    let authentication = application.account(authenticate(None));
    tokio::pin!(authentication);
    tokio::select! {
        result = &mut authentication => { let _ = result; panic!("fixture login did not wait for native ICE bootstrap"); },
        result = timeout(Duration::from_secs(3), fixture.held.notified()) => result.unwrap(),
    }
    fixture.release.notify_one();
    assert!(matches!(authentication.await, Ok(Outcome::SignedIn(_))));
}

#[tokio::test]
async fn voice_requests_require_native_authentication_and_original_voice_scope_without_acquiring_audio(
) {
    let fixture = fixture("unused", None).await;
    let (application, _) = application(&fixture);
    assert!(matches!(
        application
            .account(Operation::Voice(VoiceAction::Join { id: String::new() }))
            .await,
        Err(Error::Auth(AuthError::Validation(_)))
    ));
    assert!(matches!(
        application
            .account(Operation::Voice(VoiceAction::Join {
                id: "channel".into()
            }))
            .await,
        Err(Error::Auth(AuthError::Network))
    ));
    assert!(fixture.methods.is_empty());
    assert!(!application.audio_runtime.demand.has_voice());
    assert_eq!(application.shutdown().await, Ok(()));
    fixture.finish().await;
}

#[tokio::test]
async fn voice_evidence_is_original_worker_voice_work_and_cannot_authenticate_or_start_missing_media(
) {
    let fixture = fixture("unused", None).await;
    let (application, _) = application(&fixture);
    assert!(matches!(
        application
            .account(Operation::VoiceEvidence(String::new()))
            .await,
        Err(Error::Auth(AuthError::Validation(_)))
    ));
    assert!(matches!(
        application
            .account(Operation::VoiceEvidence("peer".into()))
            .await,
        Err(Error::Auth(AuthError::Network))
    ));
    assert!(fixture.methods.is_empty());
    assert!(!application.audio_runtime.demand.has_voice());
    assert_eq!(application.shutdown().await, Ok(()));
    fixture.finish().await;
}

#[tokio::test]
async fn voice_terminal_reply_waits_for_original_worker_ice_operation_and_preserves_native_rejection(
) {
    let fixture = fixture("GetIceServers", Some(Ok(json!({"iceServers":false})))).await;
    let (application, events) = application(&fixture);
    authenticate_before_held_voice(&application, &fixture).await;
    let request = application.account(Operation::Voice(VoiceAction::Join {
        id: "channel".into(),
    }));
    tokio::pin!(request);
    tokio::select! {
        result = &mut request => { let _ = result; panic!("voice admission was mistaken for completion"); },
        result = timeout(Duration::from_secs(3), fixture.held.notified()) => result.unwrap(),
    }
    assert!(!application.audio_runtime.demand.has_voice());
    fixture.release.notify_one();
    assert!(matches!(
        request.await,
        Err(Error::Auth(AuthError::Network))
    ));
    assert!(!application.audio_runtime.demand.has_voice());
    assert!(matches!(
        application.account(Operation::ReadSettings).await,
        Ok(Outcome::Settings(_))
    ));
    assert!(!events.lock().unwrap().contains(&"signed-out"));
    assert_eq!(application.shutdown().await, Ok(()));
    fixture.finish().await;
}

#[tokio::test]
async fn priority_leave_cancels_held_voice_reply_without_logging_out_or_reticketing_its_request() {
    let fixture = fixture("GetIceServers", None).await;
    let (application, events) = application(&fixture);
    authenticate_before_held_voice(&application, &fixture).await;
    let original = application.intents().ticket();
    let request = application.account_with_ticket(
        Operation::Voice(VoiceAction::Join {
            id: "channel".into(),
        }),
        Duration::from_secs(10),
        original,
    );
    tokio::pin!(request);
    tokio::select! {
        result = &mut request => { let _ = result; panic!("held voice completed before leave"); },
        result = timeout(Duration::from_secs(3), fixture.held.notified()) => result.unwrap(),
    }
    assert_eq!(application.submit(Command::Leave), Ok(()));
    assert!(matches!(request.await, Err(Error::Cancelled)));
    assert!(application
        .intents()
        .is_current(original, IntentScope::Session));
    assert!(!application
        .intents()
        .is_current(original, IntentScope::Voice));
    fixture.release.notify_one();
    assert!(matches!(
        application.account(Operation::ReadSettings).await,
        Ok(Outcome::Settings(_))
    ));
    assert!(matches!(
        application
            .account_with_ticket(
                Operation::Voice(VoiceAction::Call { id: "peer".into() }),
                Duration::from_secs(10),
                original
            )
            .await,
        Err(Error::Application(ApplicationError::Stale))
    ));
    assert!(!events.lock().unwrap().contains(&"signed-out"));
    assert_eq!(application.shutdown().await, Ok(()));
    fixture.finish().await;
}

#[tokio::test]
async fn dropping_a_held_voice_waiter_keeps_original_worker_and_account_alive() {
    let fixture = fixture("GetIceServers", None).await;
    let (application, events) = application(&fixture);
    authenticate_before_held_voice(&application, &fixture).await;
    let original = application.intents().ticket();
    {
        let request = application.account(Operation::Voice(VoiceAction::Join {
            id: "channel".into(),
        }));
        tokio::pin!(request);
        tokio::select! {
            result = &mut request => { let _ = result; panic!("held voice waiter did not wait"); },
            result = timeout(Duration::from_secs(3), fixture.held.notified()) => result.unwrap(),
        }
    }
    fixture.release.notify_one();
    assert!(application
        .intents()
        .is_current(original, IntentScope::Session));
    assert!(!application
        .intents()
        .is_current(original, IntentScope::Voice));
    assert!(matches!(
        application.account(Operation::ReadSettings).await,
        Ok(Outcome::Settings(_))
    ));
    assert!(!events.lock().unwrap().contains(&"signed-out"));
    assert_eq!(application.shutdown().await, Ok(()));
    fixture.finish().await;
}

#[tokio::test]
async fn connect_reply_waits_for_actual_handshake_without_login_or_audio_acknowledgement() {
    let fixture = fixture("handshake", None).await;
    let (application, _) = application(&fixture);
    let request = application.account(Operation::Connect);
    tokio::pin!(request);
    tokio::select! {
        result = &mut request => { let _ = result; panic!("admission was reported as connection"); }
        result = timeout(Duration::from_secs(3), fixture.held.notified()) => result.unwrap(),
    }
    fixture.release.notify_one();
    assert!(matches!(request.await, Ok(Outcome::Connected)));
    assert!(fixture.methods.is_empty());
    assert_eq!(application.shutdown().await, Ok(()));
    fixture.finish().await;
}

#[tokio::test]
async fn account_check_and_captcha_use_original_auth_operations_and_do_not_authenticate() {
    let mut fixture = fixture("unused", None).await;
    let (application, _) = application(&fixture);
    assert!(matches!(
        application
            .account(Operation::CheckUserExists("fixture".into()))
            .await,
        Ok(Outcome::UserExists(true))
    ));
    assert!(
        matches!(application.account(Operation::Captcha).await, Ok(Outcome::Captcha(captcha)) if captcha.id == "challenge")
    );
    assert_eq!(
        fixture.methods.recv().await.as_deref(),
        Some("CheckUserExists")
    );
    assert_eq!(
        fixture.methods.recv().await.as_deref(),
        Some("GetRegistrationCaptcha")
    );
    assert!(fixture.methods.is_empty());
    assert_eq!(application.shutdown().await, Ok(()));
    fixture.finish().await;
}

#[tokio::test]
async fn authentication_reply_waits_for_bootstrap_and_original_worker_commit() {
    let fixture = fixture("GetFriends", None).await;
    let (application, events) = application(&fixture);
    let request = application.account(authenticate(None));
    tokio::pin!(request);
    tokio::select! {
        result = &mut request => { let _ = result; panic!("login acknowledgement preceded bootstrap"); }
        result = timeout(Duration::from_secs(3), fixture.held.notified()) => result.unwrap(),
    }
    assert!(!events.lock().unwrap().contains(&"signed-in"));
    fixture.release.notify_one();
    assert!(matches!(request.await, Ok(Outcome::SignedIn(data)) if data.user.id == "owner"));
    assert!(events.lock().unwrap().contains(&"signed-in"));
    assert_eq!(application.shutdown().await, Ok(()));
    fixture.finish().await;
}

#[tokio::test]
async fn account_check_preserves_false_invalid_payload_and_throttled_results() {
    for (value, expected) in [
        (Ok(json!(false)), Ok(false)),
        (Ok(Value::Null), Err(AuthError::Network)),
        (
            Err("ZABOR_AUTH_THROTTLED:121"),
            Err(AuthError::Throttled(3)),
        ),
    ] {
        let fixture = fixture("CheckUserExists", Some(value)).await;
        let (application, _) = application(&fixture);
        let request = application.account(Operation::CheckUserExists("fixture".into()));
        tokio::pin!(request);
        tokio::select! {
            result = &mut request => { let _ = result; panic!("account check did not wait"); }
            result = timeout(Duration::from_secs(3), fixture.held.notified()) => result.unwrap(),
        }
        fixture.release.notify_one();
        let actual = match request.await {
            Ok(Outcome::UserExists(value)) => Ok(value),
            Err(Error::Auth(error)) => Err(error),
            _ => panic!("wrong account result kind"),
        };
        assert_eq!(actual, expected);
        assert_eq!(application.shutdown().await, Ok(()));
        fixture.finish().await;
    }
}

#[tokio::test]
async fn priority_logout_revokes_in_flight_login_and_late_server_results() {
    let fixture = fixture("Login", None).await;
    let (application, events) = application(&fixture);
    let original = application.intents().ticket();
    let request = application.account(authenticate(None));
    tokio::pin!(request);
    tokio::select! {
        result = &mut request => { let _ = result; panic!("login did not wait"); }
        result = timeout(Duration::from_secs(3), fixture.held.notified()) => result.unwrap(),
    }
    assert!(matches!(
        application.account(Operation::Captcha).await,
        Err(Error::Busy)
    ));
    assert!(matches!(
        application.account(Operation::Connect).await,
        Err(Error::Busy)
    ));
    assert_eq!(application.submit(Command::Logout), Ok(()));
    fixture.release.notify_one();
    assert!(matches!(request.await, Err(Error::Cancelled)));
    assert!(!application
        .intents()
        .is_current(original, IntentScope::Session));
    assert_eq!(application.shutdown().await, Ok(()));
    assert!(!events.lock().unwrap().contains(&"signed-in"));
    fixture.finish().await;
}

#[tokio::test]
async fn timed_out_authentication_retires_its_original_session_without_a_late_commit() {
    let fixture = fixture("Login", None).await;
    let (application, events) = application(&fixture);
    let original = application.intents().ticket();
    let request = application.account_with_timeout(authenticate(None), Duration::from_millis(500));
    tokio::pin!(request);
    tokio::select! {
        result = &mut request => { let _ = result; panic!("login timeout did not exercise a held invocation"); }
        result = timeout(Duration::from_secs(3), fixture.held.notified()) => result.unwrap(),
    }
    assert!(matches!(request.await, Err(Error::Timeout)));
    assert!(!application
        .intents()
        .is_current(original, IntentScope::Session));
    fixture.release.notify_one();
    assert_eq!(application.shutdown().await, Ok(()));
    assert!(!events.lock().unwrap().contains(&"signed-in"));
    fixture.finish().await;
}

#[tokio::test]
async fn dropped_request_cancels_worker_and_cannot_log_out_a_replacement_owner() {
    let fixture = fixture("Login", None).await;
    let (application, events) = application(&fixture);
    let original = application.intents().ticket();
    {
        let request = application.account(authenticate(None));
        tokio::pin!(request);
        tokio::select! {
            result = &mut request => { let _ = result; panic!("login did not wait"); }
            result = timeout(Duration::from_secs(3), fixture.held.notified()) => result.unwrap(),
        }
        application.intents().request(CriticalAction::Logout);
    }
    let replacement = application.intents().ticket();
    assert!(!application
        .intents()
        .request_if_current(original, CriticalAction::Logout));
    assert_eq!(application.intents().ticket(), replacement);
    fixture.release.notify_one();
    assert_eq!(application.shutdown().await, Ok(()));
    assert!(!events.lock().unwrap().contains(&"signed-in"));
    fixture.finish().await;
}

#[tokio::test]
async fn dropped_current_request_retires_the_session_before_any_late_server_commit() {
    let fixture = fixture("Login", None).await;
    let (application, events) = application(&fixture);
    let original = application.intents().ticket();
    {
        let request = application.account(authenticate(None));
        tokio::pin!(request);
        tokio::select! {
            result = &mut request => { let _ = result; panic!("login did not wait"); }
            result = timeout(Duration::from_secs(3), fixture.held.notified()) => result.unwrap(),
        }
    }
    assert!(!application
        .intents()
        .is_current(original, IntentScope::Session));
    fixture.release.notify_one();
    assert_eq!(application.shutdown().await, Ok(()));
    assert!(!events.lock().unwrap().contains(&"signed-in"));
    fixture.finish().await;
}

#[tokio::test]
async fn active_application_close_drains_the_request_without_authentication_or_media() {
    let fixture = fixture("Login", None).await;
    let (application, events) = application(&fixture);
    let request = application.account(authenticate(None));
    tokio::pin!(request);
    tokio::select! {
        result = &mut request => { let _ = result; panic!("login did not wait"); }
        result = timeout(Duration::from_secs(3), fixture.held.notified()) => result.unwrap(),
    }
    assert_eq!(application.shutdown().await, Ok(()));
    assert!(matches!(
        request.await,
        Err(Error::Application(ApplicationError::Closed))
    ));
    assert!(!events.lock().unwrap().contains(&"signed-in"));
    fixture.finish().await;
}

#[tokio::test]
async fn priority_leave_preserves_account_operation_and_its_original_session_ticket() {
    let fixture = fixture("CheckUserExists", None).await;
    let (application, _) = application(&fixture);
    let original = application.intents().ticket();
    let request = application.account(Operation::CheckUserExists("fixture".into()));
    tokio::pin!(request);
    tokio::select! {
        result = &mut request => { let _ = result; panic!("account check did not wait"); }
        result = timeout(Duration::from_secs(3), fixture.held.notified()) => result.unwrap(),
    }
    assert_eq!(application.submit(Command::Leave), Ok(()));
    fixture.release.notify_one();
    assert!(matches!(request.await, Ok(Outcome::UserExists(true))));
    assert!(application
        .intents()
        .is_current(original, IntentScope::Session));
    assert!(!application
        .intents()
        .is_current(original, IntentScope::Voice));
    assert_eq!(application.shutdown().await, Ok(()));
    fixture.finish().await;
}

#[tokio::test]
async fn tracked_leave_bypasses_full_dispatch_and_never_renews_old_voice_or_logs_out() {
    let fixture = fixture("unused", None).await;
    let (application, events) = application(&fixture);
    let original = application.intents().ticket();
    for _ in 0..16 {
        assert_eq!(
            application.submit(Command::Join("old-channel".into())),
            Ok(())
        );
    }
    assert_eq!(
        application.submit(Command::Join("overflow".into())),
        Err(ApplicationError::Full)
    );
    let completed = timeout(Duration::from_secs(3), application.leave_voice())
        .await
        .unwrap()
        .unwrap();
    assert!(application
        .intents()
        .is_current(original, IntentScope::Session));
    assert!(!application
        .intents()
        .is_current(original, IntentScope::Voice));
    assert_eq!(completed.ticket, application.intents().ticket());
    assert!(!completed.channel_hint_sent && !completed.stream_hint_sent);
    assert!(matches!(
        application
            .leave_voice_with_ticket(original, Duration::from_secs(1))
            .await,
        Err(Error::Application(ApplicationError::Stale))
    ));
    let repeated = application.leave_voice().await.unwrap();
    assert_ne!(repeated.ticket, completed.ticket);
    assert!(!events.lock().unwrap().contains(&"signed-out"));
    for duration in [Duration::ZERO, Duration::from_secs(181)] {
        assert_eq!(
            application
                .leave_voice_with_ticket(repeated.ticket, duration)
                .await,
            Err(Error::InvalidTimeout)
        );
        assert_eq!(application.intents().ticket(), repeated.ticket);
    }
    assert_eq!(application.shutdown().await, Ok(()));
    assert_eq!(
        application.leave_voice().await,
        Err(Error::Application(ApplicationError::Closed))
    );
    fixture.finish().await;
}

#[tokio::test]
async fn dropping_tracked_leave_waiter_keeps_priority_cleanup_and_original_account_worker() {
    let fixture = fixture("unused", None).await;
    let (application, events) = application(&fixture);
    let original = application.intents().ticket();
    {
        let mut request = Box::pin(application.leave_voice());
        assert!(futures_util::poll!(request.as_mut()).is_pending());
    }
    let replacement = application.intents().ticket();
    assert!(application
        .intents()
        .is_current(original, IntentScope::Session));
    assert!(!application
        .intents()
        .is_current(original, IntentScope::Voice));
    assert!(matches!(
        application
            .account(Operation::CheckUserExists("fixture".into()))
            .await,
        Ok(Outcome::UserExists(true))
    ));
    assert_eq!(application.intents().ticket(), replacement);
    assert!(!events.lock().unwrap().contains(&"signed-out"));
    assert_eq!(application.shutdown().await, Ok(()));
    fixture.finish().await;
}

#[tokio::test]
async fn missing_account_and_local_validation_never_issue_a_login() {
    let mut fixture = fixture("CheckUserExists", Some(Ok(json!(false)))).await;
    let (application, _) = application(&fixture);
    let request = application.account(authenticate(None));
    tokio::pin!(request);
    tokio::select! {
        result = &mut request => { let _ = result; panic!("account check did not wait"); }
        result = timeout(Duration::from_secs(3), fixture.held.notified()) => result.unwrap(),
    }
    fixture.release.notify_one();
    assert!(matches!(request.await, Ok(Outcome::NeedsRegistration)));
    assert_eq!(
        fixture.methods.recv().await.as_deref(),
        Some("CheckUserExists")
    );
    assert!(matches!(
        application
            .account(Operation::CheckUserExists("имяuser".into()))
            .await,
        Err(Error::Auth(AuthError::Validation("validation.latinOnly")))
    ));
    assert!(fixture.methods.is_empty());
    assert_eq!(application.shutdown().await, Ok(()));
    fixture.finish().await;
}

#[tokio::test]
async fn bounded_admission_and_deadlines_never_become_successful_account_replies() {
    let fixture = fixture("unused", None).await;
    let (application, _) = application(&fixture);
    for _ in 0..16 {
        assert_eq!(application.submit(Command::ChatOpen("peer".into())), Ok(()));
    }
    assert!(matches!(
        application.account(Operation::Connect).await,
        Err(Error::Application(ApplicationError::Full))
    ));
    for duration in [Duration::ZERO, Duration::from_secs(181)] {
        assert!(matches!(
            application
                .account_with_timeout(Operation::Connect, duration)
                .await,
            Err(Error::InvalidTimeout)
        ));
    }
    assert_eq!(application.shutdown().await, Ok(()));
    assert!(matches!(
        application.account(Operation::Connect).await,
        Err(Error::Application(ApplicationError::Closed))
    ));
    fixture.finish().await;
}

#[tokio::test]
async fn original_ipc_account_ticket_is_never_renewed_after_owner_retirement() {
    let fixture = fixture("unused", None).await;
    let (application, _) = application(&fixture);
    let original = application.intents().ticket();
    assert_eq!(application.submit(Command::Logout), Ok(()));
    assert!(matches!(
        application
            .account_with_ticket(Operation::Connect, Duration::from_secs(1), original)
            .await,
        Err(Error::Application(ApplicationError::Stale))
    ));
    assert_eq!(application.shutdown().await, Ok(()));
    fixture.finish().await;
}

#[tokio::test]
async fn registration_and_invalid_password_keep_distinct_terminal_results() {
    let fixture = fixture("unused", None).await;
    let (application, _) = application(&fixture);
    assert!(
        matches!(application.account(authenticate(Some(Registration {
        name: "Fixture".into(), avatar: None, color: "#123abc".into(), captcha_id: "challenge".into(), answer: "1234".into(),
    }))).await, Ok(Outcome::SignedIn(data)) if data.user.id == "owner")
    );
    assert_eq!(application.shutdown().await, Ok(()));
    fixture.finish().await;
    let fixture = self::fixture("Login", Some(Ok(Value::Null))).await;
    let (application, _) = self::application(&fixture);
    let request = application.account(authenticate(None));
    tokio::pin!(request);
    tokio::select! {
        result = &mut request => { let _ = result; panic!("login did not wait"); }
        result = timeout(Duration::from_secs(3), fixture.held.notified()) => result.unwrap(),
    }
    fixture.release.notify_one();
    assert!(matches!(
        request.await,
        Err(Error::Auth(AuthError::InvalidPassword))
    ));
    assert_eq!(application.shutdown().await, Ok(()));
    fixture.finish().await;
}

#[tokio::test]
async fn settings_read_is_authenticated_effective_allowlisted_state_without_another_server_fetch() {
    let mut fixture = fixture("unused", None).await;
    let (application, _) = application(&fixture);
    assert!(matches!(
        application.account(Operation::ReadSettings).await,
        Err(Error::Auth(AuthError::Network))
    ));
    assert!(fixture.methods.is_empty());
    assert!(matches!(
        application.account(authenticate(None)).await,
        Ok(Outcome::SignedIn(_))
    ));
    while fixture.methods.try_recv().is_ok() {}
    let Outcome::Settings(settings) = application.account(Operation::ReadSettings).await.unwrap()
    else {
        panic!("typed settings required");
    };
    assert_eq!(settings.input_volume, 75.0);
    assert_eq!(settings.speech_analyzer, Some(false));
    assert!(serde_json::to_value(&settings)
        .unwrap()
        .get("nativeOnly")
        .is_none());
    assert!(fixture.methods.is_empty());
    assert_eq!(application.shutdown().await, Ok(()));
    fixture.finish().await;
}

#[tokio::test]
async fn relay_privacy_requires_authentication_and_original_profile_without_fetching_or_editing() {
    let fixture = fixture("unused", None).await;
    let (application, _) = application(&fixture);
    let before = application.audio_preferences.relay_only();
    for action in [PrivacyAction::Snapshot {}, PrivacyAction::SetRelayOnly { enabled: true }] {
        assert!(matches!(application.account(Operation::Privacy(action)).await, Err(Error::Auth(AuthError::Network))));
    }
    assert!(fixture.methods.is_empty());
    assert!(matches!(application.account(authenticate(None)).await, Ok(Outcome::SignedIn(_))));
    assert!(matches!(application.account(Operation::Privacy(PrivacyAction::SetRelayOnly { enabled: true })).await, Err(Error::SessionStorage)));
    assert_eq!(application.audio_preferences.relay_only(), before);
    assert!(fixture.settings_payloads.lock().unwrap().is_empty());
    assert_eq!(application.shutdown().await, Ok(()));
    fixture.finish().await;
}

#[tokio::test]
async fn relay_privacy_waits_for_remote_and_original_durable_save_preserves_fields_and_next_voice_policy() {
    let fixture = fixture("SaveAudioSettings", Some(Ok(json!(true)))).await;
    let (root, profile) = resume::profile(None);
    profile.write_settings(&json!({"nativeDesktop":{"openAtLogin":false,"minimizeToTray":true},"futureNative":{"unchanged":true}})).unwrap();
    let (application, _) = application_with_profile(&fixture, Some(profile.clone()));
    assert!(matches!(application.account(authenticate(None)).await, Ok(Outcome::SignedIn(_))));
    let mut request = Box::pin(application.account(Operation::Privacy(PrivacyAction::SetRelayOnly { enabled: true })));
    tokio::select! {
        result = &mut request => { let _ = result; panic!("relay privacy acknowledged before server completion"); }
        result = timeout(Duration::from_secs(3), fixture.held.notified()) => result.unwrap(),
    }
    assert!(matches!(application.account(Operation::Privacy(PrivacyAction::Snapshot {})).await, Err(Error::Busy)));
    assert_eq!(fixture.settings_payloads.lock().unwrap()[0]["relayOnly"], true);
    assert_eq!(fixture.settings_payloads.lock().unwrap()[0]["nativeOnly"]["fixture"], "private");
    fixture.release.notify_one();
    let result = timeout(Duration::from_secs(3), &mut request).await.unwrap().unwrap();
    drop(request);
    let Outcome::Privacy(preferences) = result else { panic!("typed privacy receipt required"); };
    assert_eq!(serde_json::to_value(preferences).unwrap(), json!({"relayOnly":true,"appliesTo":"next-voice-session"}));
    let settings = profile.read_settings().unwrap();
    assert_eq!(settings["relayOnly"], true);
    assert_eq!(settings["nativeDesktop"]["minimizeToTray"], true);
    assert_eq!(settings["futureNative"]["unchanged"], true);
    let voice = application.account(Operation::Voice(VoiceAction::Join { id: "channel".into() })).await;
    assert!(matches!(voice, Err(Error::Auth(AuthError::Network))));
    assert!(!application.audio_runtime.demand.has_voice());
    assert_eq!(fixture.settings_payloads.lock().unwrap().len(), 1);
    assert_eq!(application.shutdown().await, Ok(()));
    drop(application);
    drop(profile);
    fixture.finish().await;
    root.close().unwrap();
}

#[tokio::test]
async fn relay_privacy_remote_refusal_keeps_original_pending_policy_and_never_confirms_or_retries_implicitly() {
    for result in [Ok(json!(false)), Ok(json!({"ok":true})), Err("fixture refusal")] {
        let fixture = fixture("SaveAudioSettings", Some(result)).await;
        let (root, profile) = resume::profile(None);
        let (application, _) = application_with_profile(&fixture, Some(profile.clone()));
        assert!(matches!(application.account(authenticate(None)).await, Ok(Outcome::SignedIn(_))));
        let mut request = Box::pin(application.account(Operation::Privacy(PrivacyAction::SetRelayOnly { enabled: true })));
        tokio::select! {
            result = &mut request => { let _ = result; panic!("relay refusal acknowledged before completion"); }
            result = timeout(Duration::from_secs(3), fixture.held.notified()) => result.unwrap(),
        }
        fixture.release.notify_one();
        assert!(matches!(request.await, Err(Error::Auth(AuthError::Network))));
        assert!(application.audio_preferences.relay_only());
        assert!(timeout(Duration::from_millis(600), fixture.held.notified()).await.is_err());
        assert_eq!(fixture.settings_payloads.lock().unwrap().len(), 1);
        assert_eq!(application.shutdown().await, Ok(()));
        let settings = profile.read_settings().unwrap();
        assert_eq!(settings["relayOnly"], true);
        assert_eq!(settings["nativeAudioSync"]["pending"], true);
        drop(application);
        drop(profile);
        fixture.finish().await;
        root.close().unwrap();
    }
}

#[tokio::test]
async fn relay_privacy_logout_cancels_held_receipt_and_old_ticket_cannot_edit_again() {
    let fixture = fixture("SaveAudioSettings", None).await;
    let (root, profile) = resume::profile(None);
    let (application, _) = application_with_profile(&fixture, Some(profile.clone()));
    assert!(matches!(application.account(authenticate(None)).await, Ok(Outcome::SignedIn(_))));
    let ticket = application.intents().ticket();
    let mut request = Box::pin(application.account(Operation::Privacy(PrivacyAction::SetRelayOnly { enabled: true })));
    tokio::select! {
        result = &mut request => { let _ = result; panic!("held relay privacy acknowledged early"); }
        result = timeout(Duration::from_secs(3), fixture.held.notified()) => result.unwrap(),
    }
    application.submit(Command::Logout).unwrap();
    assert!(matches!(request.await, Err(Error::Cancelled)));
    fixture.release.notify_one();
    assert!(matches!(application.account_with_ticket(Operation::Privacy(PrivacyAction::SetRelayOnly { enabled: false }), Duration::from_secs(1), ticket).await, Err(Error::Application(ApplicationError::Stale))));
    assert_eq!(application.shutdown().await, Ok(()));
    drop(application);
    drop(profile);
    fixture.finish().await;
    root.close().unwrap();
}

#[tokio::test]
async fn relay_privacy_failed_original_local_writer_rejects_edit_before_remote_submission() {
    let fixture = fixture("unused", None).await;
    let (root, profile) = resume::profile(None);
    let (application, _) = application_with_profile(&fixture, Some(profile.clone()));
    assert!(matches!(application.account(authenticate(None)).await, Ok(Outcome::SignedIn(_))));
    let saved = application.audio_preferences.local_save(&profile).unwrap();
    application.audio_preferences.wait_local(saved).await.unwrap();
    let path = root.path().join("settings.json");
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    assert!(application.audio_preferences.language("en"));
    let failed = application.audio_preferences.local_save(&profile).unwrap();
    assert!(timeout(Duration::from_secs(3), application.audio_preferences.wait_local(failed)).await.unwrap().is_err());
    let before = application.audio_preferences.relay_only();
    let result = application.account(Operation::Privacy(PrivacyAction::SetRelayOnly { enabled: !before })).await;
    let payloads = fixture.settings_payloads.lock().unwrap().len();
    let after = application.audio_preferences.relay_only();
    let cleanup = application.shutdown().await;
    drop(application);
    drop(profile);
    fixture.finish().await;
    root.close().unwrap();
    assert!(matches!(result, Err(Error::SessionStorage)));
    assert_eq!(payloads, 0);
    assert_eq!(after, before);
    assert_eq!(cleanup, Err(ApplicationError::Settings));
}

#[test]
fn relay_privacy_actions_reject_unknown_fields_and_nonboolean_policy() {
    for value in [json!({"kind":"snapshot","owner":"foreign"}), json!({"kind":"set-relay-only","enabled":"true"}), json!({"kind":"set-relay-only","enabled":true,"credential":"forbidden"})] {
        assert!(serde_json::from_value::<PrivacyAction>(value).is_err());
    }
}

#[tokio::test]
async fn settings_save_uses_original_remote_pipeline_and_waits_for_literal_server_completion() {
    for result in [
        Ok(json!(true)),
        Ok(Value::Null),
        Ok(json!(false)),
        Ok(json!({"ok":true})),
    ] {
        let fixture = fixture("SaveAudioSettings", Some(result.clone())).await;
        let (application, _) = application(&fixture);
        assert!(matches!(
            application.account(authenticate(None)).await,
            Ok(Outcome::SignedIn(_))
        ));
        let mut settings =
            super::account::Settings::from(&application.audio_preferences.settings().unwrap());
        settings.input_volume = 150.0;
        let request = application.account(Operation::SaveSettings(Box::new(settings)));
        tokio::pin!(request);
        tokio::select! {
            result = &mut request => { let _ = result; panic!("settings admission was reported as acknowledgement"); }
            result = timeout(Duration::from_secs(3), fixture.held.notified()) => result.unwrap(),
        }
        assert!(matches!(
            application.account(Operation::ReadSettings).await,
            Err(Error::Busy)
        ));
        assert_eq!(fixture.settings_payloads.lock().unwrap().len(), 1);
        assert_eq!(
            fixture.settings_payloads.lock().unwrap()[0]["inputVolume"],
            150.0
        );
        assert_eq!(
            fixture.settings_payloads.lock().unwrap()[0]["nativeOnly"]["fixture"],
            "private"
        );
        fixture.release.notify_one();
        let completed = timeout(Duration::from_secs(3), &mut request).await.unwrap();
        if matches!(result, Ok(Value::Null | Value::Bool(true))) {
            assert!(
                matches!(completed, Ok(Outcome::Settings(settings)) if settings.input_volume == 150.0)
            );
        } else {
            assert!(matches!(completed, Err(Error::Auth(AuthError::Network))));
        }
        assert_eq!(fixture.settings_payloads.lock().unwrap().len(), 1);
        assert_eq!(application.shutdown().await, Ok(()));
        fixture.finish().await;
    }
}

#[tokio::test]
async fn settings_pending_save_is_cancelled_by_logout_and_never_renews_the_original_owner() {
    let fixture = fixture("SaveAudioSettings", None).await;
    let (application, _) = application(&fixture);
    assert!(matches!(
        application.account(authenticate(None)).await,
        Ok(Outcome::SignedIn(_))
    ));
    let original = application.intents().ticket();
    let mut settings =
        super::account::Settings::from(&application.audio_preferences.settings().unwrap());
    settings.input_volume = 125.0;
    let request = application.account(Operation::SaveSettings(Box::new(settings)));
    tokio::pin!(request);
    tokio::select! {
        result = &mut request => { let _ = result; panic!("settings completion was not awaited"); }
        result = timeout(Duration::from_secs(3), fixture.held.notified()) => result.unwrap(),
    }
    application.submit(Command::Leave).unwrap();
    assert!(application
        .intents()
        .is_current(original, IntentScope::Session));
    application.submit(Command::Logout).unwrap();
    assert!(matches!(request.await, Err(Error::Cancelled)));
    fixture.release.notify_one();
    assert!(matches!(
        application
            .account_with_ticket(Operation::ReadSettings, Duration::from_secs(1), original)
            .await,
        Err(Error::Application(ApplicationError::Stale))
    ));
    assert_eq!(application.shutdown().await, Ok(()));
    fixture.finish().await;
}

#[tokio::test]
async fn failed_settings_save_keeps_native_pending_preferences_and_retries_only_on_a_new_request() {
    let fixture = fixture("SaveAudioSettings", Some(Ok(json!(false)))).await;
    let (application, _) = application(&fixture);
    assert!(matches!(
        application.account(authenticate(None)).await,
        Ok(Outcome::SignedIn(_))
    ));
    let mut settings =
        super::account::Settings::from(&application.audio_preferences.settings().unwrap());
    settings.input_volume = 125.0;
    for attempt in 1..=2 {
        let request = application.account(Operation::SaveSettings(Box::new(settings.clone())));
        tokio::pin!(request);
        tokio::select! {
            result = &mut request => { let _ = result; panic!("pending settings retry was acknowledged early"); }
            result = timeout(Duration::from_secs(3), fixture.held.notified()) => result.unwrap(),
        }
        assert_eq!(fixture.settings_payloads.lock().unwrap().len(), attempt);
        fixture.release.notify_one();
        assert!(matches!(
            request.await,
            Err(Error::Auth(AuthError::Network))
        ));
        let Outcome::Settings(current) =
            application.account(Operation::ReadSettings).await.unwrap()
        else {
            panic!("effective native preferences required");
        };
        assert_eq!(current.input_volume, 125.0);
        assert!(timeout(Duration::from_millis(600), fixture.held.notified())
            .await
            .is_err());
        assert_eq!(fixture.settings_payloads.lock().unwrap().len(), attempt);
    }
    assert_eq!(application.shutdown().await, Ok(()));
    fixture.finish().await;
}

#[tokio::test]
async fn settings_timeout_and_dropped_observer_retire_only_the_original_session() {
    for dropped in [false, true] {
        let fixture = fixture("SaveAudioSettings", None).await;
        let (application, _) = application(&fixture);
        assert!(matches!(
            application.account(authenticate(None)).await,
            Ok(Outcome::SignedIn(_))
        ));
        let original = application.intents().ticket();
        let mut settings =
            super::account::Settings::from(&application.audio_preferences.settings().unwrap());
        settings.input_volume = 125.0;
        let mut request = Box::pin(application.account_with_timeout(
            Operation::SaveSettings(Box::new(settings)),
            Duration::from_secs(2),
        ));
        tokio::select! {
            result = &mut request => { let _ = result; panic!("pending settings were acknowledged early"); }
            result = timeout(Duration::from_secs(3), fixture.held.notified()) => result.unwrap(),
        }
        if dropped {
            drop(request);
        } else {
            assert!(matches!(request.await, Err(Error::Timeout)));
        }
        assert!(!application
            .intents()
            .is_current(original, IntentScope::Session));
        fixture.release.notify_one();
        assert!(matches!(
            application
                .account_with_ticket(Operation::ReadSettings, Duration::from_secs(1), original)
                .await,
            Err(Error::Application(ApplicationError::Stale))
        ));
        assert_eq!(application.shutdown().await, Ok(()));
        fixture.finish().await;
    }
}

#[tokio::test]
async fn roster_mutations_use_original_worker_typed_completion_and_four_query_refresh_only() {
    let mut fixture = fixture("unused", None).await;
    let (application, _) = application(&fixture);
    assert!(matches!(
        application
            .account(Operation::Roster(RosterAction::Refresh {}))
            .await,
        Err(Error::Auth(AuthError::Network))
    ));
    assert!(fixture.methods.is_empty());
    assert!(matches!(
        application.account(authenticate(None)).await,
        Ok(Outcome::SignedIn(_))
    ));
    while fixture.methods.try_recv().is_ok() {}
    for (action, method, channel_name) in [
        (
            RosterAction::CreateChannel {
                name: " Original channel ".into(),
            },
            "CreateChannel",
            Some("Original channel"),
        ),
        (
            RosterAction::RenameChannel {
                id: "created".into(),
                name: " Renamed ".into(),
            },
            "UpdateChannel",
            Some("Renamed"),
        ),
        (
            RosterAction::SendFriendRequest {
                username: " peer ".into(),
            },
            "SendFriendRequest",
            Some("Renamed"),
        ),
        (
            RosterAction::QuitChannel {
                id: "created".into(),
            },
            "QuitAccessChannel",
            None,
        ),
    ] {
        let Outcome::Roster(data) = application
            .account(Operation::Roster(action))
            .await
            .unwrap()
        else {
            panic!("typed roster required");
        };
        assert_eq!(
            data.channels.first().map(|channel| channel.name.as_str()),
            channel_name
        );
        let mut methods = Vec::new();
        while let Ok(method) = fixture.methods.try_recv() {
            methods.push(method);
        }
        assert_eq!(methods.len(), 5);
        assert_eq!(methods[0], method);
        for query in [
            "GetChannels",
            "GetFriends",
            "GetFriendRequests",
            "GetChannelInvites",
        ] {
            assert!(methods.iter().any(|method| method == query));
        }
        assert!(data.channel_users.is_empty() && data.call_user.is_none());
    }
    {
        let requests = fixture.roster_requests.lock().unwrap();
        assert_eq!(
            requests[0],
            ("CreateChannel".into(), json!(["Original channel"]))
        );
        assert_eq!(
            requests[1],
            (
                "UpdateChannel".into(),
                json!([{"channelId":"created","name":"Renamed"}])
            )
        );
        assert_eq!(requests[2], ("SendFriendRequest".into(), json!(["peer"])));
    }
    assert_eq!(
        application
            .audio_preferences
            .settings()
            .unwrap()
            .input_volume,
        75.0
    );
    assert_eq!(application.shutdown().await, Ok(()));
    fixture.finish().await;
}

#[tokio::test]
async fn roster_lookup_preserves_nullable_original_user_contract_without_raw_fields() {
    let fixture = fixture("unused", None).await;
    let (application, _) = application(&fixture);
    assert!(matches!(
        application.account(authenticate(None)).await,
        Ok(Outcome::SignedIn(_))
    ));
    let Outcome::User(Some(user)) = application
        .account(Operation::Roster(RosterAction::LookupUser {
            username: "peer".into(),
        }))
        .await
        .unwrap()
    else {
        panic!("actual typed lookup required");
    };
    assert_eq!(user.id, "peer");
    assert!(serde_json::to_value(user)
        .unwrap()
        .get("password")
        .is_none());
    assert!(matches!(
        application
            .account(Operation::Roster(RosterAction::LookupUser {
                username: "missing".into()
            }))
            .await,
        Ok(Outcome::User(None))
    ));
    assert_eq!(application.shutdown().await, Ok(()));
    fixture.finish().await;
}

#[tokio::test]
async fn friend_accept_remove_decline_and_invite_decline_keep_native_membership_and_wire_methods() {
    let mut fixture = fixture("unused", None).await;
    let (application, _) = application(&fixture);
    assert!(matches!(
        application.account(authenticate(None)).await,
        Ok(Outcome::SignedIn(_))
    ));
    let peer = json!({"id":"peer","username":"peer","displayName":"Peer"});
    fixture.emit("FriendRequestReceived", json!([peer])).await;
    let Outcome::Roster(data) = application
        .account(Operation::Roster(RosterAction::Refresh {}))
        .await
        .unwrap()
    else {
        panic!("roster required");
    };
    assert_eq!(data.requests.len(), 1);
    while fixture.methods.try_recv().is_ok() {}
    let Outcome::Roster(data) = application
        .account(Operation::Roster(RosterAction::RespondFriend {
            id: "peer".into(),
            accept: true,
        }))
        .await
        .unwrap()
    else {
        panic!("roster required");
    };
    assert_eq!(data.friends.len(), 1);
    assert!(data.requests.is_empty());
    while fixture.methods.try_recv().is_ok() {}
    let Outcome::Roster(data) = application
        .account(Operation::Roster(RosterAction::RemoveFriend {
            id: "peer".into(),
        }))
        .await
        .unwrap()
    else {
        panic!("roster required");
    };
    assert!(data.friends.is_empty());
    while fixture.methods.try_recv().is_ok() {}
    fixture.emit("FriendRequestReceived", json!([peer])).await;
    let Outcome::Roster(data) = application
        .account(Operation::Roster(RosterAction::RespondFriend {
            id: "peer".into(),
            accept: false,
        }))
        .await
        .unwrap()
    else {
        panic!("roster required");
    };
    assert!(data.requests.is_empty());
    while fixture.methods.try_recv().is_ok() {}
    assert!(matches!(
        application
            .account(Operation::Roster(RosterAction::DeclineInvite {
                id: "channel".into()
            }))
            .await,
        Ok(Outcome::Roster(_))
    ));
    {
        let requests = fixture.roster_requests.lock().unwrap();
        assert_eq!(
            requests
                .iter()
                .map(|(method, _)| method.as_str())
                .collect::<Vec<_>>(),
            [
                "AcceptFriendRequest",
                "RemoveFriend",
                "DeclineFriendRequest",
                "DeclineChannelInvite"
            ]
        );
    }
    assert_eq!(application.shutdown().await, Ok(()));
    fixture.finish().await;
}

#[tokio::test]
async fn roster_admission_never_acknowledges_held_false_null_or_malformed_create_results() {
    for result in [
        Value::Null,
        json!(false),
        json!({"ok":true}),
        json!({"id":"channel","name":"Other","ownerId":"other"}),
    ] {
        let mut fixture = fixture("CreateChannel", Some(Ok(result))).await;
        let (application, _) = application(&fixture);
        assert!(matches!(
            application.account(authenticate(None)).await,
            Ok(Outcome::SignedIn(_))
        ));
        while fixture.methods.try_recv().is_ok() {}
        let request = application.account(Operation::Roster(RosterAction::CreateChannel {
            name: "Channel".into(),
        }));
        tokio::pin!(request);
        tokio::select! {
            result = &mut request => { let _ = result; panic!("queue admission was acknowledged as roster success"); }
            result = timeout(Duration::from_secs(3), fixture.held.notified()) => result.unwrap(),
        }
        assert!(matches!(
            application
                .account(Operation::Roster(RosterAction::Refresh {}))
                .await,
            Err(Error::Busy)
        ));
        fixture.release.notify_one();
        assert!(matches!(
            request.await,
            Err(Error::Auth(AuthError::Network))
        ));
        assert_eq!(fixture.methods.try_recv().unwrap(), "CreateChannel");
        assert!(fixture.methods.is_empty());
        assert_eq!(application.shutdown().await, Ok(()));
        fixture.finish().await;
    }
}

#[tokio::test]
async fn roster_notification_results_accept_only_null_or_true_and_fail_closed_on_malformed_replies()
{
    for method in [
        "AcceptFriendRequest",
        "DeclineFriendRequest",
        "AcceptChannelInvite",
        "DeclineChannelInvite",
    ] {
        for result in [
            Value::Null,
            json!(true),
            json!(false),
            json!({"ok":true}),
            json!("true"),
            json!(1),
        ] {
            let accepted = result.is_null() || result == true;
            let mut fixture = fixture(method, Some(Ok(result))).await;
            let (application, _) = application(&fixture);
            assert!(matches!(
                application.account(authenticate(None)).await,
                Ok(Outcome::SignedIn(_))
            ));
            while fixture.methods.try_recv().is_ok() {}
            let action = match method {
                "AcceptChannelInvite" => RosterAction::AcceptInvite {
                    id: "channel".into(),
                },
                "DeclineChannelInvite" => RosterAction::DeclineInvite {
                    id: "channel".into(),
                },
                _ => RosterAction::RespondFriend {
                    id: "peer".into(),
                    accept: method == "AcceptFriendRequest",
                },
            };
            let request = application.account(Operation::Roster(action));
            tokio::pin!(request);
            tokio::select! {
                result = &mut request => { let _ = result; panic!("notification queue admission was acknowledged early"); }
                result = timeout(Duration::from_secs(3), fixture.held.notified()) => result.unwrap(),
            }
            fixture.release.notify_one();
            let result = request.await;
            assert_eq!(matches!(result, Ok(Outcome::Roster(_))), accepted);
            if !accepted {
                assert!(matches!(result, Err(Error::Auth(AuthError::Network))));
            }
            assert_eq!(fixture.methods.try_recv().unwrap(), method);
            assert_eq!(fixture.methods.len(), if accepted { 4 } else { 0 });
            assert_eq!(application.shutdown().await, Ok(()));
            fixture.finish().await;
        }
    }
}

#[tokio::test]
async fn held_roster_preserves_leave_and_cancels_logout_drop_and_deadline_on_original_ticket() {
    for mode in ["leave", "logout", "drop", "timeout"] {
        let fixture = fixture("CreateChannel", None).await;
        let (application, _) = application(&fixture);
        assert!(matches!(
            application.account(authenticate(None)).await,
            Ok(Outcome::SignedIn(_))
        ));
        let original = application.intents().ticket();
        let mut request = Box::pin(application.account_with_timeout(
            Operation::Roster(RosterAction::CreateChannel {
                name: "Channel".into(),
            }),
            Duration::from_secs(2),
        ));
        tokio::select! {
            result = &mut request => { let _ = result; panic!("original roster completion not awaited"); }
            result = timeout(Duration::from_secs(3), fixture.held.notified()) => result.unwrap(),
        }
        match mode {
            "leave" => {
                application.submit(Command::Leave).unwrap();
                fixture.release.notify_one();
                assert!(matches!(request.await, Ok(Outcome::Roster(_))));
                assert!(application
                    .intents()
                    .is_current(original, IntentScope::Session));
            }
            "logout" => {
                application.submit(Command::Logout).unwrap();
                assert!(matches!(request.await, Err(Error::Cancelled)));
            }
            "drop" => drop(request),
            _ => assert!(matches!(request.await, Err(Error::Timeout))),
        }
        if mode != "leave" {
            assert!(!application
                .intents()
                .is_current(original, IntentScope::Session));
            fixture.release.notify_one();
        }
        assert_eq!(application.shutdown().await, Ok(()));
        fixture.finish().await;
    }
}

fn profile_action() -> ProfileAction {
    ProfileAction::UpdateProfile {
        name: " Updated Profile ".into(),
        avatar: None,
        color: "#123abc".into(),
        about: " updated about ".into(),
    }
}

#[tokio::test]
async fn member_listing_and_kick_use_trusted_native_channel_and_original_member_actions() {
    let mut fixture = fixture("unused", None).await;
    let (application, _) = application(&fixture);
    assert!(matches!(
        application.account(authenticate(None)).await,
        Ok(Outcome::SignedIn(_))
    ));
    assert!(matches!(
        application
            .account(Operation::Roster(RosterAction::CreateChannel {
                name: "Channel".into()
            }))
            .await,
        Ok(Outcome::Roster(_))
    ));
    let Outcome::Members(members) = application
        .account(Operation::Roster(RosterAction::Members {
            id: "created".into(),
        }))
        .await
        .unwrap()
    else {
        panic!("typed members required");
    };
    assert_eq!(members.len(), 1);
    assert!(serde_json::to_value(members).unwrap()[0]
        .get("password")
        .is_none());
    while fixture.methods.try_recv().is_ok() {}
    assert!(matches!(
        application
            .account(Operation::Roster(RosterAction::Kick {
                id: "created".into(),
                target: "member".into()
            }))
            .await,
        Ok(Outcome::Roster(_))
    ));
    let Outcome::Members(members) = application
        .account(Operation::Roster(RosterAction::Members {
            id: "created".into(),
        }))
        .await
        .unwrap()
    else {
        panic!("typed members required");
    };
    assert!(members.is_empty());
    assert!(matches!(
        application
            .account(Operation::Roster(RosterAction::Members {
                id: "foreign".into()
            }))
            .await,
        Err(Error::Auth(AuthError::Network))
    ));
    assert_eq!(application.shutdown().await, Ok(()));
    fixture.finish().await;
}

#[tokio::test]
async fn profile_actions_require_authentication_and_preserve_original_user_and_settings_commit() {
    let fixture = fixture("unused", None).await;
    let (application, _) = application(&fixture);
    assert!(matches!(
        application
            .account(Operation::Profile(profile_action()))
            .await,
        Err(Error::Auth(AuthError::Network))
    ));
    assert!(matches!(
        application.account(authenticate(None)).await,
        Ok(Outcome::SignedIn(_))
    ));
    let Outcome::Roster(data) = application
        .account(Operation::Profile(profile_action()))
        .await
        .unwrap()
    else {
        panic!("profile commit required");
    };
    assert_eq!(data.user.id, "owner");
    assert_eq!(data.user.display_name, "Updated Profile");
    assert_eq!(data.user.about_me.as_deref(), Some("updated about"));
    let Outcome::Roster(data) = application
        .account(Operation::Profile(ProfileAction::ShowLastOnline {
            show: false,
        }))
        .await
        .unwrap()
    else {
        panic!("privacy commit required");
    };
    assert_eq!(data.user.show_last_online, Some(false));
    assert_eq!(data.user.display_name, "Updated Profile");
    assert!(matches!(
        application
            .account(Operation::Profile(ProfileAction::ChangePassword {
                password: Zeroizing::new("changed-fixture".into())
            }))
            .await,
        Ok(Outcome::Confirmed)
    ));
    let Outcome::Settings(settings) = application.account(Operation::ReadSettings).await.unwrap()
    else {
        panic!("settings required");
    };
    assert_eq!(settings.input_volume, 75.0);
    assert!(matches!(
        application
            .account(Operation::Profile(ProfileAction::DeleteAccount {}))
            .await,
        Ok(Outcome::Deleted)
    ));
    assert_eq!(application.shutdown().await, Ok(()));
    fixture.finish().await;
}

#[tokio::test]
async fn profile_and_privacy_confirmation_never_acknowledge_false_or_malformed_server_results() {
    for method in ["UpdateProfile", "SetShowLastOnline"] {
        for result in [
            Value::Null,
            json!(true),
            json!(false),
            json!({"ok":true}),
            json!("true"),
        ] {
            let accepted = result.is_null() || result == true;
            let fixture = fixture(method, Some(Ok(result))).await;
            let (application, _) = application(&fixture);
            assert!(matches!(
                application.account(authenticate(None)).await,
                Ok(Outcome::SignedIn(_))
            ));
            let action = if method == "UpdateProfile" {
                profile_action()
            } else {
                ProfileAction::ShowLastOnline { show: false }
            };
            let request = application.account(Operation::Profile(action));
            tokio::pin!(request);
            tokio::select! {
                result = &mut request => { let _ = result; panic!("profile queue admission was acknowledged early"); }
                result = timeout(Duration::from_secs(3), fixture.held.notified()) => result.unwrap(),
            }
            fixture.release.notify_one();
            let result = request.await;
            assert_eq!(matches!(result, Ok(Outcome::Roster(_))), accepted);
            if !accepted {
                assert!(matches!(result, Err(Error::Auth(AuthError::Network))));
                let Outcome::Roster(data) = application
                    .account(Operation::Roster(RosterAction::Refresh {}))
                    .await
                    .unwrap()
                else {
                    panic!("authoritative roster required");
                };
                assert_eq!(data.user.display_name, "Fixture");
                assert_ne!(data.user.show_last_online, Some(false));
            }
            assert_eq!(application.shutdown().await, Ok(()));
            fixture.finish().await;
        }
    }
}

#[tokio::test]
async fn held_profile_and_member_requests_cancel_without_restoring_a_retired_owner() {
    for method in [
        "UpdateProfile",
        "GetChannelMembersList",
        "DeleteMyAccount",
        "UpdateUserPassword",
    ] {
        let fixture = fixture(method, None).await;
        let (application, _) = application(&fixture);
        assert!(matches!(
            application.account(authenticate(None)).await,
            Ok(Outcome::SignedIn(_))
        ));
        assert!(matches!(
            application
                .account(Operation::Roster(RosterAction::CreateChannel {
                    name: "Channel".into()
                }))
                .await,
            Ok(Outcome::Roster(_))
        ));
        let operation = match method {
            "GetChannelMembersList" => Operation::Roster(RosterAction::Members {
                id: "created".into(),
            }),
            "DeleteMyAccount" => Operation::Profile(ProfileAction::DeleteAccount {}),
            "UpdateUserPassword" => Operation::Profile(ProfileAction::ChangePassword {
                password: Zeroizing::new("changed-fixture".into()),
            }),
            _ => Operation::Profile(profile_action()),
        };
        let request = application.account(operation);
        tokio::pin!(request);
        tokio::select! {
            result = &mut request => { let _ = result; panic!("terminal operation completion not awaited"); }
            result = timeout(Duration::from_secs(3), fixture.held.notified()) => result.unwrap(),
        }
        application.submit(Command::Logout).unwrap();
        assert!(matches!(request.await, Err(Error::Cancelled)));
        assert_eq!(application.shutdown().await, Ok(()));
        fixture.finish().await;
    }
}

#[tokio::test]
async fn members_list_uses_cached_trusted_channel_without_full_roster_reload() {
    let mut fixture = fixture("", None).await;
    let (application, _) = application(&fixture);
    assert!(matches!(
        application.account(authenticate(None)).await,
        Ok(Outcome::SignedIn(_))
    ));
    assert!(matches!(
        application
            .account(Operation::Roster(RosterAction::CreateChannel {
                name: "Cached".into()
            }))
            .await,
        Ok(Outcome::Roster(_))
    ));
    while fixture.methods.try_recv().is_ok() {}
    let Outcome::Members(members) = application
        .account(Operation::Roster(RosterAction::Members {
            id: "created".into(),
        }))
        .await
        .unwrap()
    else {
        panic!("expected cached channel members");
    };
    assert_eq!(members.len(), 1);
    assert_eq!(members[0].id, "member");
    let mut called = Vec::new();
    while let Ok(method) = fixture.methods.try_recv() {
        called.push(method);
    }
    assert_eq!(called, ["GetChannelMembersList"]);

    let foreign = application
        .account(Operation::Roster(RosterAction::Members {
            id: "foreign".into(),
        }))
        .await;
    assert!(matches!(foreign, Err(Error::Auth(AuthError::Network))));
    let mut foreign_called = Vec::new();
    while let Ok(method) = fixture.methods.try_recv() {
        foreign_called.push(method);
    }
    assert_eq!(foreign_called, ["GetChannels"]);
    assert_eq!(application.shutdown().await, Ok(()));
    fixture.finish().await;
}
