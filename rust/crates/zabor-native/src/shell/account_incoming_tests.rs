use super::super::account::files::{Binding, FileAction, SourceSelection, TargetSelection};
use super::super::account::{ChatAction, ChatResult, ChatView};
use super::*;
use std::collections::BTreeMap;
#[cfg(debug_assertions)]
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::watch;
use tokio::task::JoinSet;

type Routes = Arc<Mutex<BTreeMap<String, mpsc::Sender<Value>>>>;

struct Hub {
    endpoint: String,
    #[cfg(debug_assertions)]
    routes: Routes,
    stop: CancellationToken,
    join: tokio::task::JoinHandle<()>,
}

impl Hub {
    async fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/zabor_v3", listener.local_addr().unwrap());
        let stop = CancellationToken::new();
        let shutdown = stop.clone();
        let routes: Routes = Arc::new(Mutex::new(BTreeMap::new()));
        #[cfg(debug_assertions)]
        let observed_routes = routes.clone();
        let join = tokio::spawn(async move {
            let mut clients = JoinSet::new();
            loop {
                tokio::select! {
                    biased;
                    _ = shutdown.cancelled() => break,
                    joined = clients.join_next(), if !clients.is_empty() => { joined.unwrap().unwrap(); },
                    accepted = listener.accept() => {
                        let (stream, _) = accepted.unwrap();
                        clients.spawn(serve(stream, routes.clone(), shutdown.clone()));
                    },
                }
            }
            while let Some(result) = clients.join_next().await {
                result.unwrap();
            }
        });
        Self {
            endpoint,
            #[cfg(debug_assertions)]
            routes: observed_routes,
            stop,
            join,
        }
    }

    async fn finish(self) {
        self.stop.cancel();
        timeout(Duration::from_secs(5), self.join)
            .await
            .unwrap()
            .unwrap();
    }
}

struct Route {
    routes: Routes,
    owner: String,
    sender: mpsc::Sender<Value>,
}

impl Drop for Route {
    fn drop(&mut self) {
        let mut routes = self.routes.lock().unwrap();
        if routes
            .get(&self.owner)
            .is_some_and(|sender| sender.same_channel(&self.sender))
        {
            routes.remove(&self.owner);
        }
    }
}

async fn serve(mut stream: tokio::net::TcpStream, routes: Routes, stop: CancellationToken) {
    let work = async {
        let mut prefix = [0; 4];
        loop {
            if stream.peek(&mut prefix).await.unwrap() >= 4 {
                break;
            }
            tokio::task::yield_now().await;
        }
        if &prefix == b"POST" {
            let mut header = Vec::new();
            while !header.ends_with(b"\r\n\r\n") {
                header.push(stream.read_u8().await.unwrap());
                assert!(header.len() < 8192);
            }
            let body = json!({"connectionToken":"owned-incoming","negotiateVersion":1,"availableTransports":[{"transport":"WebSockets","transferFormats":["Text"]}]}).to_string();
            stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
            return;
        }
        let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
        assert_eq!(
            socket.next().await.unwrap().unwrap().into_text().unwrap(),
            "{\"protocol\":\"json\",\"version\":1}\u{1e}"
        );
        socket.send(Message::text("{}\u{1e}")).await.unwrap();
        let (sender, mut events) = mpsc::channel(64);
        let mut owner = None;
        let mut registered = None;
        let mut decoder = Decoder::default();
        loop {
            tokio::select! {
                Some(event) = events.recv() => {
                    if socket.send(Message::text(encode(&event).unwrap())).await.is_err() { break; }
                },
                message = socket.next() => {
                    let Some(Ok(Message::Text(text))) = message else { break; };
                    for request in decoder.push(text.as_bytes()).unwrap() {
                        if request["type"] == 6 {
                            if socket.send(Message::text("{\"type\":6}\u{1e}")).await.is_err() { return; }
                            continue;
                        }
                        let method = request["target"].as_str().unwrap();
                        let args = &request["arguments"];
                        let result = match method {
                            "Login" => {
                                let username = args[0].as_str().unwrap();
                                let id = username.strip_prefix("owned_").unwrap();
                                assert!(["alice", "bob"].contains(&id));
                                owner = Some(id.to_owned());
                                assert!(routes.lock().unwrap().insert(id.into(), sender.clone()).is_none());
                                registered = Some(Route { routes: routes.clone(), owner: id.into(), sender: sender.clone() });
                                json!({"id":id,"username":username,"displayName":id})
                            },
                            "GetFriends" => {
                                let peer = if owner.as_deref() == Some("alice") { "bob" } else { "alice" };
                                json!([{"id":peer,"username":peer,"displayName":peer,"isOnline":true}])
                            },
                            "SendChatRelay" | "SendWebRTCOffer" | "SendWebRTCAnswer" | "SendIceCandidate" => {
                                assert!(request.get("invocationId").is_none());
                                assert_eq!(args.as_array().unwrap().len(), 2);
                                let target = match method {
                                    "SendChatRelay" => "ReceiveChatRelay",
                                    "SendWebRTCOffer" => "ReceiveWebRTCOffer",
                                    "SendWebRTCAnswer" => "ReceiveWebRTCAnswer",
                                    _ => "ReceiveIceCandidate",
                                };
                                if method != "SendChatRelay" { assert!(args[1].as_str().unwrap().starts_with("zabor-chat:")); }
                                let destination = routes.lock().unwrap().get(args[0].as_str().unwrap()).cloned();
                                if let Some(destination) = destination {
                                    let _ = destination.send(json!({"type":1,"target":target,"arguments":[owner.as_deref().unwrap(),args[1]]})).await;
                                }
                                continue;
                            },
                            "LeaveChannel" | "EndCall" | "StopStream" => {
                                assert_eq!(args, &json!([]));
                                if method != "LeaveChannel" { assert!(request.get("invocationId").is_none()); }
                                if request.get("invocationId").is_none() { continue; }
                                Value::Null
                            },
                            _ => response(method),
                        };
                        if socket.send(Message::text(encode(&json!({"type":3,"invocationId":request["invocationId"],"result":result})).unwrap())).await.is_err() { return; }
                    }
                },
            }
        }
        drop(registered);
    };
    tokio::select! { biased; _ = stop.cancelled() => {}, _ = work => {} }
}

struct Client {
    application: Application,
    view: watch::Receiver<Option<ChatView>>,
    progress: Arc<Mutex<Vec<f64>>>,
    hold_metadata: Arc<AtomicBool>,
    metadata_lock: Arc<Mutex<Option<rusqlite::Connection>>>,
    profile: Arc<crate::profile::Profile>,
    #[cfg(debug_assertions)]
    dialogs: Option<zabor_desktop_platform::file_dialog::fixture::Fixture>,
    root: tempfile::TempDir,
}

impl Client {
    async fn new(hub: &Hub, id: &str) -> Self {
        Self::with_dialogs(hub, id, false).await
    }

    async fn with_dialogs(hub: &Hub, id: &str, enabled: bool) -> Self {
        let (root, profile) = resume::profile(None);
        #[cfg(debug_assertions)]
        let dialogs = enabled.then(|| {
            std::fs::write(
                root.path().join("owned.dialog.fixture"),
                zabor_desktop_platform::file_dialog::fixture::MARKER,
            )
            .unwrap();
            zabor_desktop_platform::file_dialog::fixture::Fixture::new(root.path()).unwrap()
        });
        #[cfg(debug_assertions)]
        let dialog_owner = dialogs.as_ref().map(|fixture| fixture.owner());
        #[cfg(not(debug_assertions))]
        let dialog_owner = {
            assert!(!enabled);
            None
        };
        let (sink, view) = watch::channel(None);
        let progress = Arc::new(Mutex::new(Vec::new()));
        let observed = progress.clone();
        let hold_metadata = Arc::new(AtomicBool::new(false));
        let armed = hold_metadata.clone();
        let metadata_lock = Arc::new(Mutex::new(None));
        let held = metadata_lock.clone();
        let database = root.path().join("chat.sqlite3");
        let application = Application::start_with_file_dialogs(
            hub.endpoint.clone(),
            Some(profile.clone()),
            Arc::new(move |mut event| {
                while let UiEvent::Guarded(_, _, inner) = event {
                    event = *inner;
                }
                if let UiEvent::ChatFileProgress(receipt) = &event {
                    if receipt.current() {
                        let mut values = observed.lock().unwrap();
                        if values.len() < 128 {
                            values.push(receipt.progress());
                        }
                        sink.send_modify(|view: &mut Option<ChatView>| {
                            if let Some(view) =
                                view.as_mut().filter(|view| view.accepts_progress(receipt))
                            {
                                if let Some(file) = view
                                    .messages
                                    .iter_mut()
                                    .find(|message| message.id == receipt.id())
                                    .and_then(|message| message.file.as_mut())
                                {
                                    file.progress = receipt.progress();
                                }
                            }
                        });
                    }
                }
                if let UiEvent::Chat(view) = event {
                    if view.messages.iter().any(|message| {
                        message.sender_id == view.peer
                            && message.file.as_ref().is_some_and(|file| {
                                file.transfer_state == "available" && file.saved_path.is_none()
                            })
                    }) && armed.swap(false, Ordering::AcqRel)
                    {
                        let connection = rusqlite::Connection::open(&database).unwrap();
                        connection.execute_batch("BEGIN IMMEDIATE").unwrap();
                        assert!(held.lock().unwrap().replace(connection).is_none());
                    }
                    for file in view
                        .messages
                        .iter()
                        .filter_map(|message| message.file.as_ref())
                    {
                        if file.transfer_state == "transferring" {
                            let mut values = observed.lock().unwrap();
                            if values.len() < 128 {
                                values.push(file.progress);
                            }
                        }
                    }
                    sink.send_replace(Some(*view));
                }
            }),
            Arc::new(|_| panic!("incoming data-only fixture must not capture media")),
            dialog_owner,
        )
        .unwrap();
        let result = application
            .account(Operation::Authenticate {
                credentials: Credentials {
                    username: format!("owned_{id}"),
                    password: Zeroizing::new("fixture-only".into()),
                },
                registration: None,
            })
            .await
            .unwrap();
        assert!(matches!(result, Outcome::SignedIn(data) if data.user.id == id));
        assert!(
            matches!(application.account(Operation::Chat(ChatAction::Ready {})).await, Ok(Outcome::Chat(ChatResult::Ready { owner })) if owner == id)
        );
        Self {
            application,
            view,
            progress,
            hold_metadata,
            metadata_lock,
            profile,
            #[cfg(debug_assertions)]
            dialogs,
            root,
        }
    }

    async fn view(&mut self, predicate: impl Fn(&ChatView) -> bool) -> ChatView {
        self.view_in_phase("incoming-view", predicate)
            .await
            .unwrap()
    }

    async fn view_in_phase(
        &mut self,
        phase: &'static str,
        predicate: impl Fn(&ChatView) -> bool,
    ) -> Result<ChatView, tokio::time::error::Elapsed> {
        let result = timeout(Duration::from_secs(30), async {
            loop {
                if let Some(view) = self
                    .view
                    .borrow_and_update()
                    .as_ref()
                    .filter(|view| predicate(view))
                    .cloned()
                {
                    return view;
                }
                self.view.changed().await.unwrap();
            }
        })
        .await;
        if result.is_err() {
            let view = self.view.borrow();
            eprintln!(
                "{}",
                json!({
                    "event": "owned-incoming-native-view-deadline",
                    "phase": phase,
                    "connected": view.as_ref().map(|view| view.connected),
                    "route": view.as_ref().map(|view| view.route),
                    "messageCount": view.as_ref().map(|view| view.messages.len()),
                    "files": view.as_ref().map(|view| view.messages.iter().filter_map(|message| message.file.as_ref()).map(|file| json!({
                        "state": file.transfer_state,
                        "progress": file.progress,
                        "cached": file.stored_name.is_some(),
                        "saved": file.saved_path.is_some(),
                    })).take(8).collect::<Vec<_>>()),
                })
            );
        }
        result
    }

    async fn finish(self) {
        assert_eq!(self.application.shutdown().await, Ok(()));
        drop((self.application, self.profile));
        #[cfg(debug_assertions)]
        drop(self.dialogs);
        self.root.close().unwrap();
    }
}

#[cfg(debug_assertions)]
async fn offer(alice: &mut Client, bob: &mut Client, bytes: &[u8]) -> (PathBuf, String) {
    alice
        .application
        .account(Operation::Chat(ChatAction::Open { peer: "bob".into() }))
        .await
        .unwrap();
    alice.view(|view| view.connected).await;
    bob.view(|view| view.connected).await;
    let source = alice.root.path().join("owned-source.bin");
    std::fs::write(&source, bytes).unwrap();
    let binding = Binding {
        intents: alice.application.queue.intents.clone(),
        ticket: alice.application.intents().ticket(),
        owner: "alice".into(),
        peer: "bob".into(),
    };
    let selection = SourceSelection::from_native_paths(binding, vec![source.clone()]).unwrap();
    alice
        .application
        .account(Operation::Files(FileAction::StageGranted { selection }))
        .await
        .unwrap();
    let offered = bob
        .view(|view| view.messages.iter().any(|message| message.file.is_some()))
        .await;
    (
        source,
        offered
            .messages
            .iter()
            .find(|message| message.file.is_some())
            .unwrap()
            .id
            .clone(),
    )
}

#[cfg(debug_assertions)]
async fn picker_visible(dialogs: &zabor_desktop_platform::file_dialog::fixture::Fixture) {
    timeout(Duration::from_secs(5), async {
        while !dialogs.visible() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(!dialogs.enabled());
}

async fn read_query_pair() -> (Hub, Client, Client) {
    let hub = Hub::new().await;
    let mut alice = Client::new(&hub, "alice").await;
    let mut bob = Client::new(&hub, "bob").await;
    alice
        .application
        .account(Operation::Chat(ChatAction::Open { peer: "bob".into() }))
        .await
        .unwrap();
    alice
        .view(|view| view.connected && view.route == "p2p")
        .await;
    bob.view(|view| view.connected && view.route == "p2p")
        .await;
    (hub, alice, bob)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn held_original_read_state_query_services_native_chat_and_leave_before_its_terminal_reply() {
    let (hub, alice, bob) = read_query_pair().await;
    let original = bob.application.intents().ticket();
    let io = bob.application.chat_io.upgrade().unwrap();
    let (entered, started) = oneshot::channel();
    let (release, held) = std::sync::mpsc::channel();
    *io.control_query_hold.lock().unwrap() = Some(Box::new(move || {
        entered.send(()).unwrap();
        held.recv_timeout(Duration::from_secs(5)).unwrap();
    }));
    let mut observed = bob.view.clone();
    let (serviced, leave, terminal, no_early_reply) = {
        let request = bob.application.account(Operation::Chat(ChatAction::Read {
            peer: "alice".into(),
        }));
        tokio::pin!(request);
        tokio::select! {
            result = &mut request => { let _ = result; panic!("owned state query did not remain held"); },
            entered = timeout(Duration::from_secs(2), started) => entered.unwrap().unwrap(),
        }
        alice
            .application
            .account(Operation::Chat(ChatAction::SendText {
                peer: "bob".into(),
                text: "during original held state query".into(),
            }))
            .await
            .unwrap();
        let serviced = timeout(Duration::from_millis(500), async {
            loop {
                if observed.borrow_and_update().as_ref().is_some_and(|view| {
                    view.messages
                        .iter()
                        .any(|message| message.text == "during original held state query")
                }) {
                    break;
                }
                observed.changed().await.unwrap();
            }
        })
        .await;
        let leave = timeout(Duration::from_millis(500), bob.application.leave_voice()).await;
        let no_early_reply = timeout(Duration::from_millis(30), &mut request)
            .await
            .is_err();
        release.send(()).unwrap();
        let terminal = timeout(Duration::from_secs(3), &mut request).await;
        (serviced, leave, terminal, no_early_reply)
    };
    let owner_preserved = bob
        .application
        .intents()
        .is_current(original, IntentScope::Session);
    drop(io);
    alice.finish().await;
    bob.finish().await;
    hub.finish().await;
    assert!(
        serviced.is_ok(),
        "original receive stalled behind state query"
    );
    assert!(matches!(leave, Ok(Ok(_))));
    assert!(no_early_reply && owner_preserved);
    assert!(
        matches!(terminal, Ok(Ok(Outcome::Chat(ChatResult::View(view)))) if view.messages.iter().any(|message| message.text == "during original held state query"))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn retired_original_query_returns_current_local_read_without_reusing_old_native_binding() {
    let (hub, alice, bob) = read_query_pair().await;
    let original = bob.application.intents().ticket();
    let io = bob.application.chat_io.upgrade().unwrap();
    let (entered, started) = oneshot::channel();
    let (release, held) = std::sync::mpsc::channel();
    *io.control_query_hold.lock().unwrap() = Some(Box::new(move || {
        entered.send(()).unwrap();
        held.recv_timeout(Duration::from_secs(5)).unwrap();
    }));
    let mut observed = bob.view.clone();
    let (retired, terminal) = {
        let request = bob.application.account(Operation::Chat(ChatAction::Read {
            peer: "alice".into(),
        }));
        tokio::pin!(request);
        tokio::select! {
            result = &mut request => { let _ = result; panic!("original held native binding required"); },
            entered = timeout(Duration::from_secs(2), started) => entered.unwrap().unwrap(),
        }
        alice.application.shutdown().await.unwrap();
        let retired = timeout(Duration::from_secs(2), async {
            loop {
                if observed
                    .borrow_and_update()
                    .as_ref()
                    .is_some_and(|view| !view.connected || view.route != "p2p")
                {
                    break;
                }
                observed.changed().await.unwrap();
            }
        })
        .await;
        release.send(()).unwrap();
        let terminal = timeout(Duration::from_secs(3), &mut request).await;
        (retired, terminal)
    };
    let preserved = bob
        .application
        .intents()
        .is_current(original, IntentScope::Session);
    drop(io);
    alice.finish().await;
    bob.finish().await;
    hub.finish().await;
    assert!(retired.is_ok() && preserved);
    assert!(
        matches!(terminal, Ok(Ok(Outcome::Chat(ChatResult::View(view)))) if view.owner == "bob" && view.peer == "alice" && (!view.connected || view.route != "p2p"))
    );
}

async fn held_original_incoming_service(kinds: &[&'static str]) {
    held_original_incoming_service_with_size(kinds, 256 * 1024, false).await;
}

async fn held_original_incoming_service_with_size(
    kinds: &[&'static str],
    size: usize,
    full_hold: bool,
) {
    let mut results = Vec::new();
    for &kind in kinds {
        let (hub, mut alice, mut bob) = read_query_pair().await;
        let bytes = vec![83; size];
        let (_, id) = offer(&mut alice, &mut bob, &bytes).await;
        let original = bob.application.intents().ticket();
        let io = bob.application.chat_io.upgrade().unwrap();
        let (entered, started) = oneshot::channel();
        let (release, held) = std::sync::mpsc::channel();
        *io.incoming_file_hold.lock().unwrap() = Some((
            kind,
            Box::new(move || {
                let _ = entered.send(());
                let _ = held.recv_timeout(Duration::from_secs(5));
            }),
        ));
        let target = bob.root.path().join("owned-held-incoming.bin");
        let binding = Binding {
            intents: bob.application.queue.intents.clone(),
            ticket: original,
            owner: "bob".into(),
            peer: "alice".into(),
        };
        let selection =
            TargetSelection::from_native_path(binding, id.clone(), target.clone()).unwrap();
        let registered = bob
            .application
            .account(Operation::Files(FileAction::RequestGranted { selection }))
            .await;
        let entered = timeout(Duration::from_secs(2), started).await;
        let held_until = tokio::time::Instant::now() + Duration::from_millis(500);
        let mut observed = bob.view.clone();
        let unpublished = !target.exists()
            && observed.borrow().as_ref().is_some_and(|view| {
                view.messages
                    .iter()
                    .find(|message| message.id == id)
                    .is_some_and(|message| {
                        message.file.as_ref().is_some_and(|file| {
                            file.saved_path.is_none() && file.stored_name.is_none()
                        })
                    })
            });
        let sent = alice
            .application
            .account(Operation::Chat(ChatAction::SendText {
                peer: "bob".into(),
                text: "during original held incoming IO".into(),
            }))
            .await;
        let serviced = timeout(Duration::from_millis(500), async {
            loop {
                if observed.borrow_and_update().as_ref().is_some_and(|view| {
                    view.messages
                        .iter()
                        .any(|message| message.text == "during original held incoming IO")
                }) {
                    break;
                }
                observed.changed().await.unwrap();
            }
        })
        .await;
        let leave = timeout(Duration::from_millis(500), bob.application.leave_voice()).await;
        let stages = io
            .incoming_text
            .each_ref()
            .map(|stage| stage.load(Ordering::Acquire));
        let preserved = bob
            .application
            .intents()
            .is_current(original, IntentScope::Session);
        if full_hold {
            tokio::time::sleep_until(held_until).await;
        }
        let _ = release.send(());
        let saved = bob
            .view_in_phase("held-incoming-IO-released", |view| {
                view.messages
                    .iter()
                    .find(|message| message.id == id)
                    .is_some_and(|message| {
                        message
                            .file
                            .as_ref()
                            .is_some_and(|file| file.saved_path.is_some())
                    })
            })
            .await;
        let verified = std::fs::read(&target).is_ok_and(|actual| actual == bytes);
        drop(io);
        alice.finish().await;
        bob.finish().await;
        hub.finish().await;
        results.push((
            kind,
            registered.is_ok(),
            matches!(entered, Ok(Ok(()))),
            unpublished,
            sent.is_ok(),
            serviced.is_ok(),
            matches!(leave, Ok(Ok(_))),
            preserved,
            saved.is_ok(),
            verified,
            stages,
        ));
    }
    assert!(
        results.iter().all(|result| result.1
            && result.2
            && result.3
            && result.4
            && result.7
            && result.8
            && result.9),
        "original admission/publication/cleanup prerequisite failed: {results:?}"
    );
    assert!(
        results.iter().all(|result| result.5 && result.6),
        "original incoming IO stalled native text/Leave servicing: {results:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn held_original_incoming_append_and_flush_service_native_text_and_leave_before_publication()
{
    held_original_incoming_service(&["file-chunk", "file-complete"]).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn held_original_incoming_flush_services_native_text_and_leave_before_publication() {
    held_original_incoming_service(&["file-complete"]).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn held_original_incoming_begin_open_services_native_text_and_leave_before_publication() {
    held_original_incoming_service(&["file-begin"]).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn held_original_incoming_begin_append_and_flush_service_native_text_and_leave_before_publication(
) {
    held_original_incoming_service(&["file-begin", "file-chunk", "file-complete"]).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn held_original_sixteen_mib_begin_preserves_bounded_sender_servicing_and_verified_save() {
    held_original_incoming_service_with_size(&["file-begin"], 16 * 1024 * 1024, true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn held_original_sixteen_mib_append_preserves_consumption_backpressure_and_verified_save() {
    held_original_incoming_service_with_size(&["file-chunk"], 16 * 1024 * 1024, true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn held_original_flush_cancel_drop_and_timeout_wait_for_exact_join_without_early_publication()
{
    let mut results = Vec::new();
    for (kind, mode) in ["file-begin", "file-chunk", "file-complete"]
        .into_iter()
        .flat_map(|kind| {
            ["cancel", "drop", "timeout"]
                .into_iter()
                .map(move |mode| (kind, mode))
        })
    {
        let (hub, mut alice, mut bob) = read_query_pair().await;
        let bytes = vec![87; 256 * 1024];
        let (source, id) = offer(&mut alice, &mut bob, &bytes).await;
        let ticket = bob.application.intents().ticket();
        let io = bob.application.chat_io.upgrade().unwrap();
        let (entered, started) = oneshot::channel();
        let (release, held) = std::sync::mpsc::channel();
        *io.incoming_file_hold.lock().unwrap() = Some((
            kind,
            Box::new(move || {
                let _ = entered.send(());
                let _ = held.recv_timeout(Duration::from_secs(5));
            }),
        ));
        let target = bob.root.path().join("owned-flush-cancel.bin");
        std::fs::write(&target, b"previous owned destination").unwrap();
        let binding = Binding {
            intents: bob.application.queue.intents.clone(),
            ticket,
            owner: "bob".into(),
            peer: "alice".into(),
        };
        let selection =
            TargetSelection::from_native_path(binding.clone(), id.clone(), target.clone()).unwrap();
        let registered = bob
            .application
            .account(Operation::Files(FileAction::RequestGranted { selection }))
            .await;
        let entered = timeout(Duration::from_secs(2), started).await;
        let request = bob
            .application
            .file_controls
            .request(&binding, &id)
            .unwrap();
        let mut result = request.result.clone();
        let no_early = timeout(Duration::from_millis(40), async {
            while result.borrow_and_update().is_none() {
                result.changed().await.unwrap();
            }
        })
        .await
        .is_err();
        let mut observer_ok = true;
        if mode == "timeout" {
            observer_ok = matches!(
                bob.application
                    .cancel_file_with_ticket(
                        "bob".into(),
                        "alice".into(),
                        id.clone(),
                        ticket,
                        Duration::from_millis(30)
                    )
                    .await,
                Err(Error::Timeout)
            );
        }
        let request = if mode == "cancel" {
            Some(request)
        } else {
            drop(request);
            None
        };
        let leave = timeout(Duration::from_millis(500), bob.application.leave_voice()).await;
        let unpublished =
            std::fs::read(&target).is_ok_and(|value| value == b"previous owned destination");
        let _ = release.send(());
        let terminal = timeout(Duration::from_secs(3), async {
            loop {
                if let Some(result) = result.borrow_and_update().clone() {
                    break result;
                }
                result.changed().await.unwrap();
            }
        })
        .await;
        let cancelled = matches!(terminal, Ok(Ok(ref result)) if !result.saved && result.view.owner == "bob" && result.view.messages.iter().find(|message| message.id == id).is_some_and(|message| message.file.as_ref().is_some_and(|file| file.saved_path.is_none() && file.stored_name.is_none())));
        let preserved = bob
            .application
            .intents()
            .is_current(ticket, IntentScope::Session)
            && std::fs::read(&target).is_ok_and(|value| value == b"previous owned destination")
            && std::fs::read(&source).is_ok_and(|value| value == bytes);
        drop(request);
        drop(io);
        alice.finish().await;
        bob.finish().await;
        hub.finish().await;
        results.push((
            format!("{kind}:{mode}"),
            registered.is_ok(),
            matches!(entered, Ok(Ok(()))),
            no_early,
            observer_ok,
            matches!(leave, Ok(Ok(_))),
            unpublished,
            cancelled,
            preserved,
        ));
    }
    assert!(
        results.iter().all(|result| result.1
            && result.2
            && result.3
            && result.4
            && result.5
            && result.6
            && result.7
            && result.8),
        "retained original flush cancellation failed: {results:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn held_original_flush_shutdown_and_durable_logout_wait_for_native_join_without_publication()
{
    let mut results = Vec::new();
    for (kind, logging_out) in ["file-begin", "file-chunk", "file-complete"]
        .into_iter()
        .flat_map(|kind| {
            [false, true]
                .into_iter()
                .map(move |logging_out| (kind, logging_out))
        })
    {
        let (hub, mut alice, mut bob) = read_query_pair().await;
        let (_, id) = offer(&mut alice, &mut bob, &[91; 256 * 1024]).await;
        let ticket = bob.application.intents().ticket();
        let io = bob.application.chat_io.upgrade().unwrap();
        let (entered, started) = oneshot::channel();
        let (release, held) = std::sync::mpsc::channel();
        *io.incoming_file_hold.lock().unwrap() = Some((
            kind,
            Box::new(move || {
                let _ = entered.send(());
                let _ = held.recv_timeout(Duration::from_secs(5));
            }),
        ));
        let target = bob.root.path().join("owned-flush-retirement.bin");
        std::fs::write(&target, b"preserved owned destination").unwrap();
        let binding = Binding {
            intents: bob.application.queue.intents.clone(),
            ticket,
            owner: "bob".into(),
            peer: "alice".into(),
        };
        let selection = TargetSelection::from_native_path(binding, id, target.clone()).unwrap();
        let registered = bob
            .application
            .account(Operation::Files(FileAction::RequestGranted { selection }))
            .await;
        let entered = timeout(Duration::from_secs(2), started).await;
        let (no_early, ended) = {
            let ending = async {
                if logging_out {
                    bob.application
                        .logout_with_ticket(ticket, Duration::from_secs(3))
                        .await
                        .map(|_| ())
                        .map_err(|_| ())
                } else {
                    bob.application.shutdown().await.map_err(|_| ())
                }
            };
            tokio::pin!(ending);
            let no_early = timeout(Duration::from_millis(40), &mut ending)
                .await
                .is_err();
            let _ = release.send(());
            let ended = timeout(Duration::from_secs(3), &mut ending).await;
            (no_early, ended)
        };
        let preserved =
            std::fs::read(&target).is_ok_and(|value| value == b"preserved owned destination");
        let durable = !logging_out || bob.profile.load_session().unwrap().is_none();
        drop(io);
        alice.finish().await;
        bob.finish().await;
        hub.finish().await;
        results.push((
            format!("{kind}:logout={logging_out}"),
            registered.is_ok(),
            matches!(entered, Ok(Ok(()))),
            no_early,
            matches!(ended, Ok(Ok(()))),
            preserved,
            durable,
        ));
    }
    assert!(
        results.iter().all(|result| result.1
            && result.2
            && result.3
            && result.4
            && result.5
            && result.6),
        "retained original flush retirement failed: {results:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn dropped_or_timed_out_read_observer_keeps_one_original_query_until_exact_join() {
    for timing_out in [false, true] {
        let (hub, alice, bob) = read_query_pair().await;
        let original = bob.application.intents().ticket();
        let io = bob.application.chat_io.upgrade().unwrap();
        let (entered, started) = oneshot::channel();
        let (release, held) = std::sync::mpsc::channel();
        *io.control_query_hold.lock().unwrap() = Some(Box::new(move || {
            entered.send(()).unwrap();
            held.recv_timeout(Duration::from_secs(5)).unwrap();
        }));
        {
            let request = bob.application.account_with_timeout(
                Operation::Chat(ChatAction::Read {
                    peer: "alice".into(),
                }),
                if timing_out {
                    Duration::from_millis(100)
                } else {
                    Duration::from_secs(3)
                },
            );
            tokio::pin!(request);
            tokio::select! {
                result = &mut request => { let _ = result; panic!("original query hold required"); },
                entered = timeout(Duration::from_secs(2), started) => entered.unwrap().unwrap(),
            }
            if timing_out {
                assert!(matches!(request.await, Err(Error::Timeout)));
            }
        }
        let leave = timeout(Duration::from_millis(500), bob.application.leave_voice()).await;
        let successor = timeout(
            Duration::from_millis(500),
            bob.application.account(Operation::Chat(ChatAction::Read {
                peer: "alice".into(),
            })),
        )
        .await;
        let preserved = bob
            .application
            .intents()
            .is_current(original, IntentScope::Session);
        release.send(()).unwrap();
        let joined = io.finish().await;
        let fresh = bob
            .application
            .account(Operation::Chat(ChatAction::Read {
                peer: "alice".into(),
            }))
            .await;
        drop(io);
        alice.finish().await;
        bob.finish().await;
        hub.finish().await;
        assert!(matches!(leave, Ok(Ok(_))));
        assert!(matches!(successor, Ok(Err(Error::Busy))));
        assert!(preserved && joined.is_ok());
        assert!(
            matches!(fresh, Ok(Outcome::Chat(ChatResult::View(view))) if view.owner == "bob" && view.peer == "alice" && view.connected && view.route == "p2p")
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn original_query_shutdown_and_logout_join_retained_native_work_without_a_stale_read_reply() {
    for logging_out in [false, true] {
        let (hub, alice, bob) = read_query_pair().await;
        let original = bob.application.intents().ticket();
        let io = bob.application.chat_io.upgrade().unwrap();
        let (entered, started) = oneshot::channel();
        let (release, held) = std::sync::mpsc::channel();
        *io.control_query_hold.lock().unwrap() = Some(Box::new(move || {
            entered.send(()).unwrap();
            held.recv_timeout(Duration::from_secs(5)).unwrap();
        }));
        let (no_early_cleanup, cleanup, terminal) = {
            let request = bob.application.account(Operation::Chat(ChatAction::Read {
                peer: "alice".into(),
            }));
            tokio::pin!(request);
            tokio::select! {
                result = &mut request => { let _ = result; panic!("original retained query required"); },
                entered = timeout(Duration::from_secs(2), started) => entered.unwrap().unwrap(),
            }
            let ending = async {
                if logging_out {
                    bob.application
                        .logout_with_ticket(original, Duration::from_secs(3))
                        .await
                        .map(|_| ())
                        .map_err(|_| ())
                } else {
                    bob.application.shutdown().await.map_err(|_| ())
                }
            };
            tokio::pin!(ending);
            let no_early = timeout(Duration::from_millis(40), &mut ending)
                .await
                .is_err();
            release.send(()).unwrap();
            let cleanup = timeout(Duration::from_secs(3), &mut ending).await;
            let terminal = timeout(Duration::from_secs(3), &mut request).await;
            (no_early, cleanup, terminal)
        };
        drop(io);
        alice.finish().await;
        bob.finish().await;
        hub.finish().await;
        assert!(no_early_cleanup && matches!(cleanup, Ok(Ok(()))));
        if logging_out {
            assert!(matches!(terminal, Ok(Err(Error::Cancelled))));
        } else {
            assert!(matches!(
                terminal,
                Ok(Err(Error::Application(ApplicationError::Closed)))
            ));
        }
    }
}

#[tokio::test]
#[cfg(debug_assertions)]
async fn two_original_applications_cancel_actual_destination_picker_before_download_registration() {
    let hub = Hub::new().await;
    let mut alice = Client::new(&hub, "alice").await;
    let mut bob = Client::with_dialogs(&hub, "bob", true).await;
    let bytes = vec![51; 2 * 1024 * 1024];
    let (source, id) = offer(&mut alice, &mut bob, &bytes).await;
    let dialogs = bob.dialogs.as_ref().unwrap();
    dialogs.prefill("owned-unrequested.bin").unwrap();
    {
        let requested = bob
            .application
            .account(Operation::Files(FileAction::Request {
                peer: "alice".into(),
                id: id.clone(),
            }));
        tokio::pin!(requested);
        assert!(timeout(Duration::from_millis(100), &mut requested)
            .await
            .is_err());
        picker_visible(dialogs).await;
        assert!(bob.application.account_lane.try_acquire().is_err());
        let cancelled = bob
            .application
            .cancel_file_with_ticket(
                "bob".into(),
                "alice".into(),
                id.clone(),
                bob.application.intents().ticket(),
                Duration::from_secs(5),
            )
            .await
            .unwrap();
        assert!(!cancelled.saved);
        assert_eq!(
            cancelled
                .view
                .messages
                .iter()
                .find(|message| message.id == id)
                .unwrap()
                .file
                .as_ref()
                .unwrap()
                .transfer_state,
            "missing"
        );
        assert!(!dialogs.visible() && dialogs.enabled());
        assert!(
            matches!(requested.await, Ok(Outcome::Chat(ChatResult::View(view))) if view.messages.iter().find(|message| message.id == id).unwrap().file.as_ref().unwrap().progress == 0.0)
        );
    }
    assert!(!bob.root.path().join("owned-unrequested.bin").exists());
    assert!(bob.progress.lock().unwrap().is_empty());
    assert_eq!(std::fs::read(source).unwrap(), bytes);
    alice
        .application
        .account(Operation::Chat(ChatAction::SendText {
            peer: "bob".into(),
            text: "after owned picker cancellation".into(),
        }))
        .await
        .unwrap();
    bob.view(|view| {
        view.messages
            .iter()
            .any(|message| message.text == "after owned picker cancellation")
    })
    .await;
    alice.finish().await;
    bob.finish().await;
    hub.finish().await;
}

#[tokio::test]
#[cfg(debug_assertions)]
async fn two_original_applications_keep_actual_picker_registration_and_cancel_active_download_while_unrelated_picker_stays_open(
) {
    let hub = Hub::new().await;
    let mut alice = Client::new(&hub, "alice").await;
    let mut bob = Client::with_dialogs(&hub, "bob", true).await;
    let bytes = vec![61; 16 * 1024 * 1024];
    let (source, id) = offer(&mut alice, &mut bob, &bytes).await;
    {
        let dialogs = bob.dialogs.as_ref().unwrap();
        dialogs.prefill("owned-incoming.bin").unwrap();
        let requested = bob
            .application
            .account(Operation::Files(FileAction::Request {
                peer: "alice".into(),
                id: id.clone(),
            }));
        tokio::pin!(requested);
        assert!(timeout(Duration::from_millis(100), &mut requested)
            .await
            .is_err());
        picker_visible(dialogs).await;
        dialogs.accept().unwrap();
        assert!(
            matches!(requested.await, Ok(Outcome::Chat(ChatResult::View(view))) if view.messages.iter().find(|message| message.id == id).unwrap().file.as_ref().unwrap().saved_path.is_none())
        );
        assert!(!dialogs.visible() && dialogs.enabled());
    }
    bob.view(|view| {
        view.messages
            .iter()
            .find(|message| message.id == id)
            .unwrap()
            .file
            .as_ref()
            .is_some_and(|file| file.progress > 0.0 && file.progress < 1.0)
    })
    .await;
    bob.application.leave_voice().await.unwrap();
    {
        let dialogs = bob.dialogs.as_ref().unwrap();
        let sibling = bob.root.path().join("owned-sibling.txt");
        std::fs::write(&sibling, b"preserved unrelated source").unwrap();
        dialogs.prefill("owned-sibling.txt").unwrap();
        let picker = bob
            .application
            .account(Operation::Files(FileAction::PickAndSend {
                peer: "alice".into(),
            }));
        tokio::pin!(picker);
        assert!(timeout(Duration::from_millis(100), &mut picker)
            .await
            .is_err());
        picker_visible(dialogs).await;
        assert!(bob.application.account_lane.try_acquire().is_err());
        let result = bob
            .application
            .cancel_file_with_ticket(
                "bob".into(),
                "alice".into(),
                id.clone(),
                bob.application.intents().ticket(),
                Duration::from_secs(5),
            )
            .await
            .unwrap();
        assert!(!result.saved);
        assert_eq!(
            result
                .view
                .messages
                .iter()
                .find(|message| message.id == id)
                .unwrap()
                .file
                .as_ref()
                .unwrap()
                .transfer_state,
            "missing"
        );
        assert!(dialogs.visible() && !dialogs.enabled());
        assert!(timeout(Duration::from_millis(40), &mut picker)
            .await
            .is_err());
        dialogs.accept().unwrap();
        assert!(
            matches!(picker.await, Ok(Outcome::Chat(ChatResult::View(view))) if view.messages.iter().any(|message| message.sender_id == "bob" && message.file.is_some()))
        );
        assert!(!dialogs.visible() && dialogs.enabled());
        assert_eq!(
            std::fs::read(sibling).unwrap(),
            b"preserved unrelated source"
        );
    }
    assert!(!bob.root.path().join("owned-incoming.bin").exists());
    assert_eq!(std::fs::read(source).unwrap(), bytes);
    alice
        .view(|view| {
            view.messages
                .iter()
                .any(|message| message.sender_id == "bob" && message.file.is_some())
        })
        .await;
    alice.finish().await;
    bob.finish().await;
    hub.finish().await;
}

#[tokio::test]
#[cfg(debug_assertions)]
async fn two_original_applications_pending_destination_picker_joins_on_observer_drop_leave_logout_shutdown_and_window_retirement(
) {
    for mode in [
        "drop",
        "timeout",
        "cancel-timeout",
        "cancel-drop",
        "leave",
        "logout",
        "shutdown",
        "window",
    ] {
        let hub = Hub::new().await;
        let mut alice = Client::new(&hub, "alice").await;
        let mut bob = Client::with_dialogs(&hub, "bob", true).await;
        let bytes = vec![71; 256 * 1024];
        let (_, id) = offer(&mut alice, &mut bob, &bytes).await;
        let dialogs = bob.dialogs.as_ref().unwrap();
        dialogs.prefill("owned-not-selected.bin").unwrap();
        let mut retained_cancel = None;
        {
            let requested = bob.application.account_with_timeout(
                Operation::Files(FileAction::Request {
                    peer: "alice".into(),
                    id: id.clone(),
                }),
                if mode == "timeout" {
                    Duration::from_secs(3)
                } else {
                    Duration::from_secs(15)
                },
            );
            tokio::pin!(requested);
            assert!(timeout(Duration::from_millis(100), &mut requested)
                .await
                .is_err());
            picker_visible(dialogs).await;
            match mode {
                "drop" => {}
                "timeout" => {
                    assert!(matches!(requested.await, Err(Error::Timeout)));
                }
                "cancel-timeout" => {
                    assert!(matches!(
                        bob.application
                            .cancel_file_with_ticket(
                                "bob".into(),
                                "alice".into(),
                                id.clone(),
                                bob.application.intents().ticket(),
                                Duration::from_nanos(1)
                            )
                            .await,
                        Err(Error::Timeout)
                    ));
                    assert!(
                        matches!(requested.await, Ok(Outcome::Chat(ChatResult::View(view))) if view.messages.iter().find(|message| message.id == id).unwrap().file.as_ref().unwrap().transfer_state == "missing")
                    );
                }
                "cancel-drop" => {
                    let binding = Binding {
                        intents: bob.application.queue.intents.clone(),
                        ticket: bob.application.intents().ticket(),
                        owner: "bob".into(),
                        peer: "alice".into(),
                    };
                    retained_cancel = Some(
                        bob.application
                            .file_controls
                            .request(&binding, &id)
                            .unwrap(),
                    );
                }
                "leave" => {
                    bob.application.leave_voice().await.unwrap();
                    let result = bob
                        .application
                        .cancel_file_with_ticket(
                            "bob".into(),
                            "alice".into(),
                            id.clone(),
                            bob.application.intents().ticket(),
                            Duration::from_secs(5),
                        )
                        .await
                        .unwrap();
                    assert!(!result.saved);
                    assert!(requested.await.is_ok());
                }
                "logout" => {
                    bob.application
                        .logout_with_ticket(
                            bob.application.intents().ticket(),
                            Duration::from_secs(5),
                        )
                        .await
                        .unwrap();
                    assert!(requested.await.is_err());
                }
                "shutdown" => {
                    bob.application.shutdown().await.unwrap();
                    assert!(requested.await.is_err());
                }
                "window" => {
                    dialogs.retire_window().unwrap();
                    assert!(requested.await.is_err());
                }
                _ => unreachable!(),
            }
        }
        if let Some(mut request) = retained_cancel {
            let result = timeout(Duration::from_secs(5), async {
                loop {
                    if let Some(result) = request.result.borrow_and_update().clone() {
                        break result;
                    }
                    request.result.changed().await.unwrap();
                }
            })
            .await
            .unwrap()
            .unwrap();
            assert!(!result.saved);
            assert!(result
                .view
                .messages
                .iter()
                .find(|message| message.id == id)
                .unwrap()
                .file
                .as_ref()
                .unwrap()
                .saved_path
                .is_none());
        }
        timeout(Duration::from_secs(5), async {
            while dialogs.visible() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        if mode != "window" {
            assert!(dialogs.enabled());
        }
        assert!(!bob.root.path().join("owned-not-selected.bin").exists());
        assert!(bob.progress.lock().unwrap().is_empty());
        alice.finish().await;
        bob.finish().await;
        hub.finish().await;
    }
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn two_original_applications_retained_selection_cancel_cannot_retire_replacement_using_same_profile_and_message(
) {
    let hub = Hub::new().await;
    let mut alice = Client::new(&hub, "alice").await;
    let mut bob = Client::with_dialogs(&hub, "bob", true).await;
    let (_, id) = offer(&mut alice, &mut bob, &[81; 1024]).await;
    let dialogs = bob.dialogs.as_ref().unwrap();
    dialogs.prefill("owned-old-target.bin").unwrap();
    let old_binding = Binding {
        intents: bob.application.queue.intents.clone(),
        ticket: bob.application.intents().ticket(),
        owner: "bob".into(),
        peer: "alice".into(),
    };
    {
        let requested = bob
            .application
            .account(Operation::Files(FileAction::Request {
                peer: "alice".into(),
                id: id.clone(),
            }));
        tokio::pin!(requested);
        assert!(timeout(Duration::from_millis(100), &mut requested)
            .await
            .is_err());
        picker_visible(dialogs).await;
        let cancel = bob
            .application
            .file_controls
            .request(&old_binding, &id)
            .unwrap();
        bob.application.shutdown().await.unwrap();
        assert!(requested.await.is_err());
        assert!(matches!(cancel.result.borrow().as_ref(), Some(Err(_))));
    }
    assert!(!dialogs.visible() && dialogs.enabled());
    assert!(bob.profile.load_session().unwrap().is_some());
    timeout(Duration::from_secs(5), async {
        while hub.routes.lock().unwrap().contains_key("bob") {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let replacement = Application::start_with_file_dialogs(
        hub.endpoint.clone(),
        Some(bob.profile.clone()),
        Arc::new(|_| {}),
        Arc::new(|_| panic!("replacement fixture must not capture media")),
        Some(dialogs.owner()),
    )
    .unwrap();
    assert!(
        matches!(replacement.account(Operation::ResumeSession).await, Ok(Outcome::SessionResumed(Some(owner))) if owner == "bob")
    );
    assert!(
        matches!(replacement.account(Operation::Chat(ChatAction::Ready {})).await, Ok(Outcome::Chat(ChatResult::Ready { owner })) if owner == "bob")
    );
    dialogs.prefill("owned-replacement-target.bin").unwrap();
    {
        let requested = replacement.account(Operation::Files(FileAction::Request {
            peer: "alice".into(),
            id: id.clone(),
        }));
        tokio::pin!(requested);
        assert!(timeout(Duration::from_millis(100), &mut requested)
            .await
            .is_err());
        picker_visible(dialogs).await;
        assert!(matches!(
            replacement.file_controls.request(&old_binding, &id),
            Err(Error::FileUnavailable)
        ));
        assert!(matches!(
            bob.application
                .cancel_file_with_ticket(
                    "bob".into(),
                    "alice".into(),
                    id.clone(),
                    old_binding.ticket,
                    Duration::from_secs(3)
                )
                .await,
            Err(Error::Application(ApplicationError::Closed))
        ));
        assert!(dialogs.visible());
        let result = replacement
            .cancel_file_with_ticket(
                "bob".into(),
                "alice".into(),
                id.clone(),
                replacement.intents().ticket(),
                Duration::from_secs(5),
            )
            .await
            .unwrap();
        assert!(!result.saved);
        assert!(requested.await.is_ok());
    }
    assert!(!dialogs.visible() && dialogs.enabled());
    replacement.shutdown().await.unwrap();
    drop(replacement);
    assert!(!bob.root.path().join("owned-old-target.bin").exists());
    assert!(!bob
        .root
        .path()
        .join("owned-replacement-target.bin")
        .exists());
    alice.finish().await;
    bob.finish().await;
    hub.finish().await;
}

#[tokio::test]
async fn two_original_applications_request_receive_and_save_native_grant_over_actual_sctp() {
    let hub = Hub::new().await;
    let mut alice = Client::new(&hub, "alice").await;
    let mut bob = Client::new(&hub, "bob").await;
    assert!(matches!(
        alice
            .application
            .account(Operation::Chat(ChatAction::Open { peer: "bob".into() }))
            .await,
        Ok(Outcome::Chat(ChatResult::View(_)))
    ));
    alice.view(|view| view.connected).await;
    bob.view(|view| view.connected).await;
    let source = alice.root.path().join("owned-source.bin");
    let bytes: Vec<_> = (0..2 * 1024 * 1024)
        .map(|index| (index % 251) as u8)
        .collect();
    std::fs::write(&source, &bytes).unwrap();
    let binding = Binding {
        intents: alice.application.queue.intents.clone(),
        ticket: alice.application.intents().ticket(),
        owner: "alice".into(),
        peer: "bob".into(),
    };
    let selection = SourceSelection::from_native_paths(binding, vec![source.clone()]).unwrap();
    assert!(matches!(
        alice
            .application
            .account(Operation::Files(FileAction::StageGranted { selection }))
            .await,
        Ok(Outcome::Chat(ChatResult::View(_)))
    ));
    let offered = bob
        .view(|view| view.messages.iter().any(|message| message.kind == "file"))
        .await;
    let id = offered.messages[0].id.clone();
    alice
        .view(|view| {
            view.messages
                .iter()
                .any(|message| message.id == id && message.delivery == "delivered")
        })
        .await;
    let target = bob.root.path().join("owned-destination.bin");
    let binding = Binding {
        intents: bob.application.queue.intents.clone(),
        ticket: bob.application.intents().ticket(),
        owner: "bob".into(),
        peer: "alice".into(),
    };
    let selection = TargetSelection::from_native_path(binding, id.clone(), target.clone()).unwrap();
    let result = bob
        .application
        .account(Operation::Files(FileAction::RequestGranted { selection }))
        .await
        .unwrap();
    let Outcome::Chat(ChatResult::View(requested)) = result else {
        panic!("missing original registration");
    };
    assert_eq!(
        requested.messages[0].file.as_ref().unwrap().transfer_state,
        "transferring"
    );
    assert!(requested.messages[0]
        .file
        .as_ref()
        .unwrap()
        .saved_path
        .is_none());
    let saved = bob
        .view(|view| {
            view.messages.iter().any(|message| {
                message.id == id
                    && message
                        .file
                        .as_ref()
                        .is_some_and(|file| file.saved_path.is_some())
            })
        })
        .await;
    assert_eq!(
        saved.messages[0].file.as_ref().unwrap().saved_path,
        Some(format!("native-saved:{id}"))
    );
    assert!(saved.valid());
    assert!(bob
        .progress
        .lock()
        .unwrap()
        .iter()
        .any(|progress| *progress > 0.0 && *progress < 1.0));
    assert_eq!(std::fs::read(&target).unwrap(), bytes);
    assert_eq!(std::fs::read(&source).unwrap(), bytes);
    assert!(!serde_json::to_string(&saved)
        .unwrap()
        .contains(bob.root.path().to_str().unwrap()));
    let store = crate::chat_store::ChatStore::open(&bob.root.path().join("chat.sqlite3")).unwrap();
    assert_eq!(
        std::path::PathBuf::from(
            store
                .conversation("bob", "alice", super::super::now_ms())
                .unwrap()[0]
                .file
                .as_ref()
                .unwrap()["savedPath"]
                .as_str()
                .unwrap()
        ),
        target
    );
    drop(store);
    assert!(
        matches!(bob.application.account(Operation::Files(FileAction::Clear { peer: "alice".into(), id })).await, Ok(Outcome::Chat(ChatResult::View(view))) if view.messages[0].file.as_ref().is_some_and(|file| file.transfer_state == "missing" && file.stored_name.is_none() && file.saved_path.is_some() && file.cache_cleared))
    );
    assert_eq!(std::fs::read(target).unwrap(), bytes);
    alice.finish().await;
    bob.finish().await;
    hub.finish().await;
}

#[tokio::test]
async fn two_original_applications_open_both_chat_views_without_replacing_pending_incoming_transport(
) {
    let hub = Hub::new().await;
    let mut alice = Client::new(&hub, "alice").await;
    let mut bob = Client::new(&hub, "bob").await;
    alice
        .application
        .account(Operation::Chat(ChatAction::Open { peer: "bob".into() }))
        .await
        .unwrap();
    bob.application
        .account(Operation::Chat(ChatAction::Open {
            peer: "alice".into(),
        }))
        .await
        .unwrap();
    alice
        .view(|view| view.connected && view.route == "p2p")
        .await;
    bob.view(|view| view.connected && view.route == "p2p")
        .await;
    alice
        .application
        .account(Operation::Chat(ChatAction::SendText {
            peer: "bob".into(),
            text: "owned simultaneous original ChatPanel open".into(),
        }))
        .await
        .unwrap();
    bob.view(|view| {
        view.messages
            .iter()
            .any(|message| message.text == "owned simultaneous original ChatPanel open")
    })
    .await;
    alice.finish().await;
    bob.finish().await;
    hub.finish().await;
}

#[tokio::test]
async fn two_original_applications_hold_incoming_metadata_without_early_saved_ack_and_leave_survives_observer_timeout(
) {
    for timeout_observer in [false, true] {
        let hub = Hub::new().await;
        let mut alice = Client::new(&hub, "alice").await;
        let mut bob = Client::new(&hub, "bob").await;
        alice
            .application
            .account(Operation::Chat(ChatAction::Open { peer: "bob".into() }))
            .await
            .unwrap();
        alice.view(|view| view.connected).await;
        bob.view(|view| view.connected).await;
        let source = alice.root.path().join("owned-source.bin");
        let bytes = vec![113; 2 * 1024 * 1024];
        std::fs::write(&source, &bytes).unwrap();
        let binding = Binding {
            intents: alice.application.queue.intents.clone(),
            ticket: alice.application.intents().ticket(),
            owner: "alice".into(),
            peer: "bob".into(),
        };
        let selection = SourceSelection::from_native_paths(binding, vec![source]).unwrap();
        alice
            .application
            .account(Operation::Files(FileAction::StageGranted { selection }))
            .await
            .unwrap();
        let offered = bob.view(|view| !view.messages.is_empty()).await;
        let id = offered.messages[0].id.clone();
        let directory = bob.root.path().join("owned-destination");
        std::fs::create_dir(&directory).unwrap();
        let target = directory.join("owned-saved.bin");
        let ticket = bob.application.intents().ticket();
        let binding = Binding {
            intents: bob.application.queue.intents.clone(),
            ticket,
            owner: "bob".into(),
            peer: "alice".into(),
        };
        let selection =
            TargetSelection::from_native_path(binding, id.clone(), target.clone()).unwrap();
        bob.hold_metadata.store(true, Ordering::Release);
        let registered = bob
            .application
            .account(Operation::Files(FileAction::RequestGranted { selection }))
            .await
            .unwrap();
        assert!(
            matches!(registered, Outcome::Chat(ChatResult::View(view)) if view.messages[0].file.as_ref().unwrap().saved_path.is_none())
        );
        timeout(Duration::from_secs(10), async {
            while bob.metadata_lock.lock().unwrap().is_none() || !target.exists() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), bytes);
        assert!(std::fs::rename(&directory, bob.root.path().join("renamed")).is_err());
        assert!(bob.view.borrow().as_ref().unwrap().messages[0]
            .file
            .as_ref()
            .unwrap()
            .saved_path
            .is_none());
        bob.view.borrow_and_update();
        assert!(timeout(Duration::from_millis(100), bob.view.changed())
            .await
            .is_err());
        {
            let read = bob.application.account_with_timeout(
                Operation::Chat(ChatAction::Read {
                    peer: "alice".into(),
                }),
                if timeout_observer {
                    Duration::from_millis(100)
                } else {
                    Duration::from_secs(3)
                },
            );
            tokio::pin!(read);
            assert!(timeout(Duration::from_millis(40), &mut read).await.is_err());
            let leave = timeout(Duration::from_secs(1), bob.application.leave_voice())
                .await
                .unwrap()
                .unwrap();
            assert!(bob
                .application
                .intents()
                .is_current(leave.ticket, IntentScope::Session));
            assert!(bob
                .application
                .intents()
                .is_current(ticket, IntentScope::Session));
            if timeout_observer {
                assert!(matches!(read.await, Err(Error::Timeout)));
            }
        }
        assert!(bob.view.borrow().as_ref().unwrap().messages[0]
            .file
            .as_ref()
            .unwrap()
            .saved_path
            .is_none());
        let holder = bob.metadata_lock.lock().unwrap().take().unwrap();
        holder.execute_batch("ROLLBACK").unwrap();
        drop(holder);
        let saved = bob
            .view(|view| view.messages[0].file.as_ref().unwrap().saved_path.is_some())
            .await;
        assert_eq!(
            saved.messages[0].file.as_ref().unwrap().saved_path,
            Some(format!("native-saved:{id}"))
        );
        assert!(bob
            .application
            .intents()
            .is_current(ticket, IntentScope::Session));
        assert!(
            matches!(bob.application.account(Operation::Chat(ChatAction::Read { peer: "alice".into() })).await, Ok(Outcome::Chat(ChatResult::View(view))) if view.messages[0].file.as_ref().unwrap().saved_path.is_some())
        );
        std::fs::rename(&directory, bob.root.path().join("renamed")).unwrap();
        alice.finish().await;
        bob.finish().await;
        hub.finish().await;
    }
}

#[tokio::test]
async fn two_original_applications_retire_incoming_owner_without_detaching_metadata_or_publishing_saved_ack(
) {
    for close_application in [false, true] {
        let hub = Hub::new().await;
        let mut alice = Client::new(&hub, "alice").await;
        let mut bob = Client::new(&hub, "bob").await;
        alice
            .application
            .account(Operation::Chat(ChatAction::Open { peer: "bob".into() }))
            .await
            .unwrap();
        alice.view(|view| view.connected).await;
        bob.view(|view| view.connected).await;
        let source = alice.root.path().join("owned-source.bin");
        let bytes = vec![71; 2 * 1024 * 1024];
        std::fs::write(&source, &bytes).unwrap();
        let binding = Binding {
            intents: alice.application.queue.intents.clone(),
            ticket: alice.application.intents().ticket(),
            owner: "alice".into(),
            peer: "bob".into(),
        };
        let selection = SourceSelection::from_native_paths(binding, vec![source]).unwrap();
        alice
            .application
            .account(Operation::Files(FileAction::StageGranted { selection }))
            .await
            .unwrap();
        let offered = bob.view(|view| !view.messages.is_empty()).await;
        let id = offered.messages[0].id.clone();
        let directory = bob.root.path().join("owned-destination");
        std::fs::create_dir(&directory).unwrap();
        let target = directory.join("owned-saved.bin");
        let ticket = bob.application.intents().ticket();
        let binding = Binding {
            intents: bob.application.queue.intents.clone(),
            ticket,
            owner: "bob".into(),
            peer: "alice".into(),
        };
        let selection = TargetSelection::from_native_path(binding, id, target.clone()).unwrap();
        bob.hold_metadata.store(true, Ordering::Release);
        bob.application
            .account(Operation::Files(FileAction::RequestGranted { selection }))
            .await
            .unwrap();
        timeout(Duration::from_secs(10), async {
            while bob.metadata_lock.lock().unwrap().is_none() || !target.exists() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        bob.view.borrow_and_update();
        assert!(timeout(Duration::from_millis(100), bob.view.changed())
            .await
            .is_err());
        let release = || {
            assert!(std::fs::rename(&directory, bob.root.path().join("renamed")).is_err());
            let holder = bob.metadata_lock.lock().unwrap().take().unwrap();
            holder.execute_batch("ROLLBACK").unwrap();
        };
        if close_application {
            let shutdown = bob.application.shutdown();
            tokio::pin!(shutdown);
            assert!(timeout(Duration::from_millis(80), &mut shutdown)
                .await
                .is_err());
            release();
            assert_eq!(
                timeout(Duration::from_secs(5), shutdown).await.unwrap(),
                Ok(())
            );
            assert!(bob.profile.load_session().unwrap().is_some());
        } else {
            let logout = bob
                .application
                .begin_logout_with_ticket(ticket)
                .unwrap()
                .wait(Duration::from_secs(5));
            tokio::pin!(logout);
            assert!(timeout(Duration::from_millis(80), &mut logout)
                .await
                .is_err());
            release();
            let completion = logout.await.unwrap();
            assert!(completion.session_cleared && completion.cleanup_complete);
            assert!(bob.profile.load_session().unwrap().is_none());
        }
        assert!(bob.view.borrow().as_ref().unwrap().messages[0]
            .file
            .as_ref()
            .unwrap()
            .saved_path
            .is_none());
        let database = rusqlite::Connection::open(bob.root.path().join("chat.sqlite3")).unwrap();
        let saved: String = database
            .query_row(
                "SELECT json_extract(body,'$.file.savedPath') FROM messages WHERE owner='bob'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(std::path::PathBuf::from(saved), target);
        drop(database);
        assert_eq!(std::fs::read(&target).unwrap(), bytes);
        std::fs::rename(directory, bob.root.path().join("renamed")).unwrap();
        alice.finish().await;
        bob.finish().await;
        hub.finish().await;
    }
}

#[tokio::test]
async fn two_original_applications_retry_partial_incoming_cancellation_and_save_same_message_over_actual_sctp(
) {
    let hub = Hub::new().await;
    let mut alice = Client::new(&hub, "alice").await;
    let mut bob = Client::new(&hub, "bob").await;
    let result = async {
        alice
            .application
            .account(Operation::Chat(ChatAction::Open { peer: "bob".into() }))
            .await
            .unwrap();
        bob.application
            .account(Operation::Chat(ChatAction::Open {
                peer: "alice".into(),
            }))
            .await
            .unwrap();
        alice
            .view_in_phase("sender-direct-connection", |view| {
                view.connected && view.route == "p2p"
            })
            .await?;
        bob.view_in_phase("receiver-direct-connection", |view| {
            view.connected && view.route == "p2p"
        })
        .await?;
        let source = alice.root.path().join("owned-retry-source.bin");
        let bytes = vec![97; 16 * 1024 * 1024];
        std::fs::write(&source, &bytes).unwrap();
        let selection = SourceSelection::from_native_paths(
            Binding {
                intents: alice.application.queue.intents.clone(),
                ticket: alice.application.intents().ticket(),
                owner: "alice".into(),
                peer: "bob".into(),
            },
            vec![source.clone()],
        )
        .unwrap();
        alice
            .application
            .account(Operation::Files(FileAction::StageGranted { selection }))
            .await
            .unwrap();
        let offered = bob
            .view_in_phase("original-file-offer", |view| !view.messages.is_empty())
            .await?;
        let id = offered.messages[0].id.clone();
        let target = bob.root.path().join("owned-retry-saved.bin");
        let ticket = bob.application.intents().ticket();
        for attempt in 0..3 {
            let selection = TargetSelection::from_native_path(
                Binding {
                    intents: bob.application.queue.intents.clone(),
                    ticket,
                    owner: "bob".into(),
                    peer: "alice".into(),
                },
                id.clone(),
                target.clone(),
            )
            .unwrap();
            bob.application
                .account(Operation::Files(FileAction::RequestGranted { selection }))
                .await
                .unwrap();
            bob.view_in_phase(
                [
                    "first-partial-sctp",
                    "second-partial-sctp",
                    "third-partial-sctp",
                ][attempt],
                |view| {
                    view.messages[0].file.as_ref().is_some_and(|file| {
                        file.transfer_state == "transferring"
                            && file.progress > 0.0
                            && file.progress < 1.0
                    })
                },
            )
            .await?;
            if attempt < 2 {
                let cancelled = bob
                    .application
                    .cancel_file_with_ticket(
                        "bob".into(),
                        "alice".into(),
                        id.clone(),
                        ticket,
                        Duration::from_secs(5),
                    )
                    .await
                    .unwrap();
                assert!(!cancelled.saved);
                assert!(cancelled.view.messages[0]
                    .file
                    .as_ref()
                    .unwrap()
                    .saved_path
                    .is_none());
                assert!(!target.exists());
                assert!(bob
                    .application
                    .intents()
                    .is_current(ticket, IntentScope::Session));
            }
        }
        let saved = bob
            .view_in_phase("verified-same-message-save", |view| {
                view.messages[0]
                    .file
                    .as_ref()
                    .is_some_and(|file| file.saved_path.is_some())
            })
            .await?;
        assert_eq!(saved.messages[0].id, id);
        assert_eq!(
            saved.messages[0].file.as_ref().unwrap().saved_path,
            Some(format!("native-saved:{id}"))
        );
        assert_eq!(std::fs::read(target).unwrap(), bytes);
        assert_eq!(std::fs::read(source).unwrap(), bytes);
        Ok::<(), tokio::time::error::Elapsed>(())
    }
    .await;
    alice.finish().await;
    bob.finish().await;
    hub.finish().await;
    assert!(result.is_ok(), "owned-native-retry-view-deadline");
}

#[tokio::test]
async fn two_original_applications_priority_cancel_registered_sctp_download_and_preserve_unrelated_text(
) {
    let hub = Hub::new().await;
    let mut alice = Client::new(&hub, "alice").await;
    let mut bob = Client::new(&hub, "bob").await;
    alice
        .application
        .account(Operation::Chat(ChatAction::Open { peer: "bob".into() }))
        .await
        .unwrap();
    alice.view(|view| view.connected).await;
    bob.view(|view| view.connected).await;
    let source = alice.root.path().join("owned-source.bin");
    let bytes = vec![89; 16 * 1024 * 1024];
    std::fs::write(&source, &bytes).unwrap();
    let binding = Binding {
        intents: alice.application.queue.intents.clone(),
        ticket: alice.application.intents().ticket(),
        owner: "alice".into(),
        peer: "bob".into(),
    };
    let selection = SourceSelection::from_native_paths(binding, vec![source.clone()]).unwrap();
    alice
        .application
        .account(Operation::Files(FileAction::StageGranted { selection }))
        .await
        .unwrap();
    let offered = bob.view(|view| !view.messages.is_empty()).await;
    let id = offered.messages[0].id.clone();
    let target = bob.root.path().join("owned-cancelled.bin");
    let ticket = bob.application.intents().ticket();
    let binding = Binding {
        intents: bob.application.queue.intents.clone(),
        ticket,
        owner: "bob".into(),
        peer: "alice".into(),
    };
    let selection = TargetSelection::from_native_path(binding, id.clone(), target.clone()).unwrap();
    bob.application
        .account(Operation::Files(FileAction::RequestGranted { selection }))
        .await
        .unwrap();
    bob.view(|view| {
        view.messages[0]
            .file
            .as_ref()
            .is_some_and(|file| file.progress > 0.0 && file.progress < 1.0)
    })
    .await;
    bob.application.leave_voice().await.unwrap();
    let cancellation_ticket = bob.application.intents().ticket();
    assert_ne!(ticket, cancellation_ticket);
    assert!(matches!(
        bob.application
            .cancel_file_with_ticket(
                "other".into(),
                "alice".into(),
                id.clone(),
                cancellation_ticket,
                Duration::from_secs(3)
            )
            .await,
        Err(Error::FileUnavailable)
    ));
    let cancelled = bob
        .application
        .cancel_file_with_ticket(
            "bob".into(),
            "alice".into(),
            id,
            cancellation_ticket,
            Duration::from_secs(5),
        )
        .await
        .unwrap();
    assert!(!cancelled.saved);
    assert_eq!(
        cancelled.view.messages[0]
            .file
            .as_ref()
            .unwrap()
            .transfer_state,
        "missing"
    );
    assert!(cancelled.view.messages[0]
        .file
        .as_ref()
        .unwrap()
        .saved_path
        .is_none());
    assert!(!target.exists());
    assert_eq!(std::fs::read(source).unwrap(), bytes);
    assert!(bob
        .application
        .intents()
        .is_current(ticket, IntentScope::Session));
    alice
        .application
        .account(Operation::Chat(ChatAction::SendText {
            peer: "bob".into(),
            text: "owned sibling text".into(),
        }))
        .await
        .unwrap();
    bob.view(|view| {
        view.messages
            .iter()
            .any(|message| message.text == "owned sibling text")
    })
    .await;
    alice.finish().await;
    bob.finish().await;
    hub.finish().await;
}

#[tokio::test]
async fn two_original_applications_priority_cancel_bypasses_busy_account_and_full_queue_but_waits_for_admitted_saved_metadata(
) {
    let hub = Hub::new().await;
    let mut alice = Client::new(&hub, "alice").await;
    let mut bob = Client::new(&hub, "bob").await;
    alice
        .application
        .account(Operation::Chat(ChatAction::Open { peer: "bob".into() }))
        .await
        .unwrap();
    alice.view(|view| view.connected).await;
    bob.view(|view| view.connected).await;
    let source = alice.root.path().join("owned-source.bin");
    let bytes = vec![53; 2 * 1024 * 1024];
    std::fs::write(&source, &bytes).unwrap();
    let binding = Binding {
        intents: alice.application.queue.intents.clone(),
        ticket: alice.application.intents().ticket(),
        owner: "alice".into(),
        peer: "bob".into(),
    };
    let selection = SourceSelection::from_native_paths(binding, vec![source]).unwrap();
    alice
        .application
        .account(Operation::Files(FileAction::StageGranted { selection }))
        .await
        .unwrap();
    let offered = bob.view(|view| !view.messages.is_empty()).await;
    let id = offered.messages[0].id.clone();
    let directory = bob.root.path().join("owned-destination");
    std::fs::create_dir(&directory).unwrap();
    let target = directory.join("owned-saved.bin");
    let ticket = bob.application.intents().ticket();
    let binding = Binding {
        intents: bob.application.queue.intents.clone(),
        ticket,
        owner: "bob".into(),
        peer: "alice".into(),
    };
    let selection = TargetSelection::from_native_path(binding, id.clone(), target.clone()).unwrap();
    bob.hold_metadata.store(true, Ordering::Release);
    bob.application
        .account(Operation::Files(FileAction::RequestGranted { selection }))
        .await
        .unwrap();
    timeout(Duration::from_secs(10), async {
        while bob.metadata_lock.lock().unwrap().is_none() || !target.exists() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    bob.view.borrow_and_update();
    assert!(timeout(Duration::from_millis(100), bob.view.changed())
        .await
        .is_err());
    {
        let read = bob.application.account(Operation::Chat(ChatAction::Read {
            peer: "alice".into(),
        }));
        tokio::pin!(read);
        assert!(timeout(Duration::from_millis(40), &mut read).await.is_err());
        let mut filled = 0;
        while bob.application.submit(Command::CheckAudio).is_ok() {
            filled += 1;
            assert!(filled <= 16);
        }
        assert_eq!(filled, 15);
        assert!(matches!(
            bob.application
                .cancel_file_with_ticket(
                    "bob".into(),
                    "alice".into(),
                    id.clone(),
                    ticket,
                    Duration::from_millis(40)
                )
                .await,
            Err(Error::Timeout)
        ));
        {
            let abandoned = bob.application.cancel_file_with_ticket(
                "bob".into(),
                "alice".into(),
                id.clone(),
                ticket,
                Duration::from_secs(5),
            );
            tokio::pin!(abandoned);
            assert!(timeout(Duration::from_millis(20), &mut abandoned)
                .await
                .is_err());
        }
        assert!(bob
            .application
            .intents()
            .is_current(ticket, IntentScope::Session));
        let cancelled = bob.application.cancel_file_with_ticket(
            "bob".into(),
            "alice".into(),
            id.clone(),
            ticket,
            Duration::from_secs(5),
        );
        tokio::pin!(cancelled);
        assert!(timeout(Duration::from_millis(40), &mut cancelled)
            .await
            .is_err());
        assert!(bob.view.borrow().as_ref().unwrap().messages[0]
            .file
            .as_ref()
            .unwrap()
            .saved_path
            .is_none());
        assert!(std::fs::rename(&directory, bob.root.path().join("renamed")).is_err());
        let holder = bob.metadata_lock.lock().unwrap().take().unwrap();
        holder.execute_batch("ROLLBACK").unwrap();
        drop(holder);
        let result = cancelled.await.unwrap();
        assert!(result.saved);
        assert_eq!(
            result.view.messages[0].file.as_ref().unwrap().saved_path,
            Some(format!("native-saved:{id}"))
        );
        assert!(
            matches!(read.await, Ok(Outcome::Chat(ChatResult::View(view))) if view.messages[0].file.as_ref().unwrap().saved_path.is_some())
        );
    }
    assert!(bob
        .application
        .intents()
        .is_current(ticket, IntentScope::Session));
    assert_eq!(std::fs::read(target).unwrap(), bytes);
    std::fs::rename(directory, bob.root.path().join("renamed")).unwrap();
    alice.finish().await;
    bob.finish().await;
    hub.finish().await;
}
