use crate::protocol::{self, Decoder, MAX_RECORD_BYTES};
use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot, Notify};
use tokio::time::{timeout, Instant};
use tokio_tungstenite::tungstenite::{
    client::IntoClientRequest, protocol::WebSocketConfig, Message,
};
use tokio_util::sync::CancellationToken;
use url::Url;

#[path = "hub_lifetime.rs"]
mod lifetime;
pub use lifetime::HubLifetime;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HubError {
    #[error("connection closed")]
    Closed,
    #[error("request timed out")]
    Timeout,
    #[error("connection unavailable")]
    Network,
    #[error("invalid server response")]
    Protocol,
    #[error("client queue is full")]
    Busy,
    #[error("server refused the operation")]
    Server(String),
    #[error("invalid server endpoint")]
    Endpoint,
}

#[derive(Clone)]
pub struct HubEvent {
    pub target: String,
    pub arguments: Vec<Value>,
}

const MAX_QUEUED_EVENTS: usize = 512;

#[derive(Default)]
struct EventQueue {
    pending: Mutex<VecDeque<HubEvent>>,
    ready: Notify,
    received_closed: CancellationToken,
    sending_closed: CancellationToken,
}

impl EventQueue {
    fn is_status_barrier(target: &str) -> bool {
        matches!(
            target,
            "UserJoinedChannel"
                | "UserLeftChannel"
                | "UserLeft"
                | "UserDeleted"
                | "SyncFullChannelState"
                | "UserUpdated"
                | "UserJoined"
        )
    }

    fn state_user_id(event: &HubEvent) -> Option<&str> {
        event
            .arguments
            .first()
            .and_then(|value| value.get("userId").or_else(|| value.get("UserId")))
            .and_then(Value::as_str)
    }

    fn merge_state_event(target: &mut HubEvent, incoming: &HubEvent) -> bool {
        if let (Some(Value::Object(prev_map)), Some(Value::Object(next_map))) =
            (target.arguments.first_mut(), incoming.arguments.first())
        {
            for (key, value) in next_map {
                prev_map.insert(key.clone(), value.clone());
            }
            return true;
        }
        false
    }

    fn compact_trailing_status(pending: &mut VecDeque<HubEvent>) {
        let start = pending
            .iter()
            .rposition(|queued| Self::is_status_barrier(&queued.target))
            .map_or(0, |index| index + 1);
        let tail = pending.split_off(start);
        let mut compacted: VecDeque<HubEvent> = VecDeque::with_capacity(tail.len());
        for event in tail {
            if event.target == "UserSpeaking" && event.arguments.get(1).is_some_and(Value::is_boolean) {
                if let Some(previous) = compacted
                    .iter_mut()
                    .find(|queued| queued.target == "UserSpeaking" && queued.arguments.first() == event.arguments.first())
                {
                    *previous = event;
                    continue;
                }
            } else if event.target == "UserStateChanged" {
                if let Some(user_id) = Self::state_user_id(&event) {
                    if let Some(previous) = compacted
                        .iter_mut()
                        .find(|queued| queued.target == "UserStateChanged" && Self::state_user_id(queued) == Some(user_id))
                    {
                        if Self::merge_state_event(previous, &event) {
                            continue;
                        }
                    }
                }
            }
            compacted.push_back(event);
        }
        pending.append(&mut compacted);
    }

    fn push(&self, event: HubEvent) -> Result<(), HubError> {
        let mut pending = self.pending.lock().map_err(|_| HubError::Closed)?;
        if event.target == "UserSpeaking" && event.arguments.get(1).is_some_and(Value::is_boolean) {
            if let Some(previous) = pending
                .iter_mut()
                .rev()
                .take_while(|queued| !Self::is_status_barrier(&queued.target))
                .find(|queued| queued.target == "UserSpeaking" && queued.arguments.first() == event.arguments.first())
            {
                *previous = event;
                return Ok(());
            }
        } else if event.target == "UserStateChanged" {
            if let Some(user_id) = Self::state_user_id(&event) {
                if let Some(previous) = pending
                    .iter_mut()
                    .rev()
                    .take_while(|queued| !Self::is_status_barrier(&queued.target))
                    .find(|queued| queued.target == "UserStateChanged" && Self::state_user_id(queued) == Some(user_id))
                {
                    if Self::merge_state_event(previous, &event) {
                        return Ok(());
                    }
                }
            }
        } else if event.target == "SyncFullChannelState" && event.arguments.first().is_some_and(Value::is_object) {
            if let Some(offset) = pending
                .iter()
                .rev()
                .take_while(|queued| matches!(queued.target.as_str(), "SyncFullChannelState" | "UserSpeaking" | "UserStateChanged"))
                .position(|queued| queued.target == "SyncFullChannelState")
            {
                let index = pending.len() - 1 - offset;
                if index + 1 == pending.len() {
                    pending[index] = event;
                    return Ok(());
                }
                pending.remove(index);
                Self::compact_trailing_status(&mut pending);
            }
        }
        if pending.len() >= MAX_QUEUED_EVENTS { return Err(HubError::Busy); }
        pending.push_back(event);
        self.ready.notify_one();
        Ok(())
    }
}

pub struct HubEvents(Arc<EventQueue>);

impl HubEvents {
    pub async fn recv(&mut self) -> Option<HubEvent> {
        loop {
            let ready = self.0.ready.notified();
            {
                let mut pending = self.0.pending.lock().ok()?;
                if let Some(event) = pending.pop_front() { return Some(event); }
                if self.0.sending_closed.is_cancelled() { return None; }
            }
            ready.await;
        }
    }
}

impl Drop for HubEvents {
    fn drop(&mut self) {
        self.0.received_closed.cancel();
    }
}

struct EventSender(Arc<EventQueue>);

impl Drop for EventSender {
    fn drop(&mut self) {
        self.0.sending_closed.cancel();
        self.0.ready.notify_one();
    }
}

struct Request {
    target: String,
    arguments: Vec<Value>,
    deadline: Instant,
    reply: oneshot::Sender<Result<Value, HubError>>,
    notification: bool,
}

struct Inner {
    requests: mpsc::Sender<Request>,
    stop: CancellationToken,
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

#[derive(Clone)]
pub struct HubConnection(Arc<Inner>);

impl HubConnection {
    #[cfg(test)]
    pub(crate) fn test_connected() -> (Self, Box<dyn std::any::Any + Send>) {
        let (requests, receiver) = mpsc::channel(8);
        (
            Self(Arc::new(Inner {
                requests,
                stop: CancellationToken::new(),
            })),
            Box::new(receiver),
        )
    }

    fn negotiation_client() -> Result<reqwest::Client, HubError> {
        reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(8))
            .build()
            .map_err(|_| HubError::Network)
    }

    pub async fn connect(
        endpoint: &str,
        attestation: Option<&str>,
    ) -> Result<(Self, HubEvents), HubError> {
        timeout(
            Duration::from_secs(18),
            Self::connect_inner(endpoint, attestation, None),
        )
        .await
        .map_err(|_| HubError::Timeout)?
    }

    async fn connect_inner(
        endpoint: &str,
        attestation: Option<&str>,
        lifetime: Option<&HubLifetime>,
    ) -> Result<(Self, HubEvents), HubError> {
        let mut url = validate_endpoint(endpoint)?;
        let mut negotiate = url.clone();
        negotiate.set_path(&format!("{}/negotiate", url.path().trim_end_matches('/')));
        negotiate
            .query_pairs_mut()
            .append_pair("negotiateVersion", "1");
        let client = match lifetime {
            Some(lifetime) => lifetime.negotiation.get_or_try_init(|| async { Self::negotiation_client() }).await?.clone(),
            None => Self::negotiation_client()?,
        };
        let mut request = client.post(negotiate).body("");
        if let Some(token) = attestation {
            request = request.bearer_auth(token);
        }
        let response = request.send().await.map_err(|_| {
            crate::flight_recorder::global().record(
                crate::flight_recorder::DiagnosticEventKind::Hub,
                "negotiate_network_err",
                "post_failed",
            );
            HubError::Network
        })?;
        if !response.status().is_success() {
            crate::flight_recorder::global().record(
                crate::flight_recorder::DiagnosticEventKind::Hub,
                "negotiate_http_err",
                &format!("status={}", response.status().as_u16()),
            );
            return Err(HubError::Network);
        }
        let mut bytes = Vec::new();
        let mut response = response;
        while let Some(chunk) = response.chunk().await.map_err(|_| {
            crate::flight_recorder::global().record(
                crate::flight_recorder::DiagnosticEventKind::Hub,
                "negotiate_network_err",
                "body_read_failed",
            );
            HubError::Network
        })? {
            if bytes.len() + chunk.len() > 65536 {
                crate::flight_recorder::global().record(
                    crate::flight_recorder::DiagnosticEventKind::Hub,
                    "negotiate_protocol_err",
                    "body_too_large",
                );
                return Err(HubError::Protocol);
            }
            bytes.extend_from_slice(&chunk);
        }
        let negotiation: Value = serde_json::from_slice(&bytes).map_err(|_| {
            crate::flight_recorder::global().record(
                crate::flight_recorder::DiagnosticEventKind::Hub,
                "negotiate_protocol_err",
                "invalid_json",
            );
            HubError::Protocol
        })?;
        if negotiation.get("url").is_some() || negotiation.get("error").is_some() {
            crate::flight_recorder::global().record(
                crate::flight_recorder::DiagnosticEventKind::Hub,
                "negotiate_protocol_err",
                "redirect_or_error",
            );
            return Err(HubError::Protocol);
        }
        let token = negotiation["connectionToken"]
            .as_str()
            .filter(|value| !value.is_empty() && value.len() <= 4096)
            .ok_or_else(|| {
                crate::flight_recorder::global().record(
                    crate::flight_recorder::DiagnosticEventKind::Hub,
                    "negotiate_protocol_err",
                    "missing_token",
                );
                HubError::Protocol
            })?;
        let websocket_available =
            negotiation["availableTransports"]
                .as_array()
                .is_some_and(|transports| {
                    transports.iter().any(|transport| {
                        transport["transport"] == "WebSockets"
                            && transport["transferFormats"]
                                .as_array()
                                .is_some_and(|formats| {
                                    formats.iter().any(|format| format == "Text")
                                })
                    })
                });
        if !websocket_available {
            crate::flight_recorder::global().record(
                crate::flight_recorder::DiagnosticEventKind::Hub,
                "negotiate_protocol_err",
                "no_ws_transport",
            );
            return Err(HubError::Protocol);
        }
        let scheme = if url.scheme() == "https" { "wss" } else { "ws" };
        url.set_scheme(scheme).map_err(|_| HubError::Endpoint)?;
        url.query_pairs_mut().append_pair("id", token);
        let mut request = url
            .as_str()
            .into_client_request()
            .map_err(|_| HubError::Endpoint)?;
        if let Some(token) = attestation {
            request.headers_mut().insert(
                "Authorization",
                format!("Bearer {token}")
                    .parse()
                    .map_err(|_| HubError::Endpoint)?,
            );
        }
        let config = WebSocketConfig::default()
            .max_message_size(Some(MAX_RECORD_BYTES + 1))
            .max_frame_size(Some(MAX_RECORD_BYTES + 1));
        let (mut socket, _) = timeout(
            Duration::from_secs(8),
            tokio_tungstenite::connect_async_with_config(request, Some(config), true),
        )
        .await
        .map_err(|_| {
            crate::flight_recorder::global().record(
                crate::flight_recorder::DiagnosticEventKind::Hub,
                "ws_connect_err",
                "connect_async_timeout",
            );
            HubError::Timeout
        })?
        .map_err(|_| {
            crate::flight_recorder::global().record(
                crate::flight_recorder::DiagnosticEventKind::Hub,
                "ws_connect_err",
                "connect_async_failed",
            );
            HubError::Network
        })?;
        socket
            .send(Message::text("{\"protocol\":\"json\",\"version\":1}\u{1e}"))
            .await
            .map_err(|_| {
                crate::flight_recorder::global().record(
                    crate::flight_recorder::DiagnosticEventKind::Hub,
                    "handshake_err",
                    "send_failed",
                );
                HubError::Network
            })?;
        let mut decoder = Decoder::default();
        let mut initial = Vec::new();
        loop {
            match socket.next().await {
                Some(Ok(Message::Text(text))) => {
                    let mut records = decoder
                        .push(text.as_bytes())
                        .map_err(|_| {
                            crate::flight_recorder::global().record(
                                crate::flight_recorder::DiagnosticEventKind::Hub,
                                "handshake_err",
                                "decode_failed",
                            );
                            HubError::Protocol
                        })?;
                    if records.is_empty() {
                        continue;
                    }
                    let handshake = records.remove(0);
                    if let Some(error) = handshake.get("error").and_then(Value::as_str) {
                        crate::flight_recorder::global().record(
                            crate::flight_recorder::DiagnosticEventKind::Hub,
                            "handshake_server_err",
                            error,
                        );
                        return Err(HubError::Server(error.to_owned()));
                    }
                    if handshake.get("type").is_some() {
                        crate::flight_recorder::global().record(
                            crate::flight_recorder::DiagnosticEventKind::Hub,
                            "handshake_err",
                            "unexpected_type",
                        );
                        return Err(HubError::Protocol);
                    }
                    initial.append(&mut records);
                    break;
                }
                Some(Ok(Message::Ping(bytes))) => {
                    socket
                        .send(Message::Pong(bytes))
                        .await
                        .map_err(|_| HubError::Network)?;
                }
                _ => {
                    crate::flight_recorder::global().record(
                        crate::flight_recorder::DiagnosticEventKind::Hub,
                        "handshake_err",
                        "socket_closed",
                    );
                    return Err(HubError::Closed);
                }
            }
        }
        crate::flight_recorder::global().record(
            crate::flight_recorder::DiagnosticEventKind::Hub,
            "connected",
            "signalr_ws_ready",
        );
        let (requests_tx, mut requests_rx) = mpsc::channel::<Request>(64);
        let event_queue = Arc::new(EventQueue::default());
        let events_tx = EventSender(event_queue.clone());
        let stop = lifetime.map(HubLifetime::socket_stop).unwrap_or_default();
        let worker_stop = stop.clone();
        let worker = async move {
            let mut pending = BTreeMap::<String, Request>::new();
            let mut next_id = 0_u64;
            let mut clock = tokio::time::interval(Duration::from_millis(100));
            clock.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            let mut last_receive = Instant::now();
            let mut last_send = Instant::now();
            let mut failure = HubError::Closed;
            for record in initial {
                if let Err(error) = dispatch(record, &mut pending, &events_tx.0) {
                    failure = error;
                    worker_stop.cancel();
                    break;
                }
            }
            loop {
                tokio::select! {
                    _ = worker_stop.cancelled() => break,
                    _ = events_tx.0.received_closed.cancelled() => break,
                    request = requests_rx.recv() => {
                        let Some(mut request) = request else { break; };
                        if request.reply.is_closed() { continue; }
                        if pending.len() >= 64 {
                            crate::flight_recorder::global().record(
                                crate::flight_recorder::DiagnosticEventKind::Hub,
                                "queue_busy",
                                &format!("target={}", request.target),
                            );
                            let _ = request.reply.send(Err(HubError::Busy));
                            continue;
                        }
                        if request.deadline <= Instant::now() {
                            crate::flight_recorder::global().record(
                                crate::flight_recorder::DiagnosticEventKind::Hub,
                                "invoke_timeout",
                                &format!("stage=before_send target={}", request.target),
                            );
                            let _ = request.reply.send(Err(HubError::Timeout));
                            continue;
                        }
                        let Some(id) = next_id.checked_add(1) else { break; };
                        next_id = id;
                        let encoded = match if request.notification { protocol::encode(&serde_json::json!({"type":1,"target":request.target,"arguments":std::mem::take(&mut request.arguments)})) } else { protocol::invocation(id, &request.target, std::mem::take(&mut request.arguments)) } {
                            Ok(encoded) => encoded,
                            Err(_) => {
                                crate::flight_recorder::global().record(
                                    crate::flight_recorder::DiagnosticEventKind::Hub,
                                    "encode_err",
                                    &format!("target={}", request.target),
                                );
                                let _ = request.reply.send(Err(HubError::Protocol));
                                continue;
                            }
                        };
                        if !matches!(timeout(Duration::from_secs(5), socket.send(Message::text(encoded))).await, Ok(Ok(()))) {
                            crate::flight_recorder::global().record(
                                crate::flight_recorder::DiagnosticEventKind::Hub,
                                "send_err",
                                &format!("target={}", request.target),
                            );
                            let _ = request.reply.send(Err(HubError::Network));
                            failure = HubError::Network;
                            break;
                        }
                        last_send = Instant::now();
                        if request.notification { let _ = request.reply.send(Ok(Value::Null)); }
                        else { pending.insert(id.to_string(), request); }
                    }
                    message = socket.next() => {
                        last_receive = Instant::now();
                        match message {
                            Some(Ok(Message::Text(text))) => {
                                let records = match decoder.push(text.as_bytes()) {
                                    Ok(records) => records,
                                    Err(_) => {
                                        crate::flight_recorder::global().record(
                                            crate::flight_recorder::DiagnosticEventKind::Hub,
                                            "decode_err",
                                            &format!("bytes={}", text.len()),
                                        );
                                        failure = HubError::Protocol;
                                        break;
                                    }
                                };
                                let mut failed = false;
                                for record in records {
                                    if let Err(error) = dispatch(record, &mut pending, &events_tx.0) {
                                        crate::flight_recorder::global().record(
                                            crate::flight_recorder::DiagnosticEventKind::Hub,
                                            "dispatch_err",
                                            &format!("{error:?}"),
                                        );
                                        failure = error;
                                        failed = true;
                                        break;
                                    }
                                }
                                if failed { break; }
                            }
                            Some(Ok(Message::Ping(bytes))) => {
                                if !matches!(timeout(Duration::from_secs(5), socket.send(Message::Pong(bytes))).await, Ok(Ok(()))) {
                                    crate::flight_recorder::global().record(
                                        crate::flight_recorder::DiagnosticEventKind::Hub,
                                        "ping_send_err",
                                        "pong_failed",
                                    );
                                    break;
                                }
                            }
                            Some(Ok(Message::Pong(_))) => {}
                            Some(Ok(Message::Close(frame))) => {
                                let code_detail = frame
                                    .as_ref()
                                    .map(|close| format!("code={}", u16::from(close.code)))
                                    .unwrap_or_else(|| "code=none".to_owned());
                                crate::flight_recorder::global().record(
                                    crate::flight_recorder::DiagnosticEventKind::Hub,
                                    "ws_close",
                                    &code_detail,
                                );
                                break;
                            }
                            Some(Err(_)) => {
                                crate::flight_recorder::global().record(
                                    crate::flight_recorder::DiagnosticEventKind::Hub,
                                    "ws_close",
                                    "ws_read_err",
                                );
                                break;
                            }
                            None => {
                                crate::flight_recorder::global().record(
                                    crate::flight_recorder::DiagnosticEventKind::Hub,
                                    "ws_close",
                                    "ws_eof",
                                );
                                break;
                            }
                            _ => break,
                        }
                    }
                    _ = clock.tick() => {
                        let now = Instant::now();
                        let expired: Vec<String> = pending.iter().filter(|(_, request)| request.deadline <= now || request.reply.is_closed()).map(|(id, _)| id.clone()).collect();
                        for id in expired {
                            if let Some(request) = pending.remove(&id) {
                                if request.deadline <= now {
                                    crate::flight_recorder::global().record(
                                        crate::flight_recorder::DiagnosticEventKind::Hub,
                                        "invoke_timeout",
                                        &format!("stage=pending target={}", request.target),
                                    );
                                }
                                let _ = request.reply.send(Err(HubError::Timeout));
                            }
                        }
                        if now.duration_since(last_receive) > Duration::from_secs(16) {
                            crate::flight_recorder::global().record(
                                crate::flight_recorder::DiagnosticEventKind::Hub,
                                "idle_timeout",
                                &format!("silence_ms={}", now.duration_since(last_receive).as_millis()),
                            );
                            failure = HubError::Timeout;
                            break;
                        }
                        if now.duration_since(last_send) >= Duration::from_secs(4) {
                            if !matches!(timeout(Duration::from_secs(3), socket.send(Message::text("{\"type\":6}\u{1e}"))).await, Ok(Ok(()))) {
                                crate::flight_recorder::global().record(
                                    crate::flight_recorder::DiagnosticEventKind::Hub,
                                    "ping_send_err",
                                    "keepalive_failed",
                                );
                                break;
                            }
                            last_send = now;
                        }
                    }
                }
            }
            let close_code = match &failure {
                HubError::Closed => "closed",
                HubError::Timeout => "timeout",
                HubError::Network => "network",
                HubError::Protocol => "protocol",
                HubError::Busy => "busy",
                HubError::Server(_) => "server",
                HubError::Endpoint => "endpoint",
            };
            crate::flight_recorder::global().record(
                crate::flight_recorder::DiagnosticEventKind::SocketClose,
                close_code,
                "hub_worker_exit",
            );
            worker_stop.cancel();
            requests_rx.close();
            for (_, request) in pending {
                let _ = request.reply.send(Err(failure.clone()));
            }
            while let Ok(request) = requests_rx.try_recv() {
                let _ = request.reply.send(Err(failure.clone()));
            }
            drop(events_tx);
            let _ = timeout(Duration::from_secs(1), socket.close(None)).await;
        };
        if let Some(lifetime) = lifetime {
            lifetime.spawn(worker)?;
        } else {
            tokio::spawn(worker);
        }
        Ok((
            Self(Arc::new(Inner {
                requests: requests_tx,
                stop,
            })),
            HubEvents(event_queue),
        ))
    }

    pub async fn invoke(
        &self,
        target: &str,
        arguments: Vec<Value>,
        duration: Duration,
    ) -> Result<Value, HubError> {
        if self.0.stop.is_cancelled() {
            return Err(HubError::Closed);
        }
        let (reply, response) = oneshot::channel();
        self.0
            .requests
            .try_send(Request {
                target: target.to_owned(),
                arguments,
                deadline: Instant::now() + duration,
                reply,
                notification: false,
            })
            .map_err(|error| match error {
                mpsc::error::TrySendError::Full(_) => HubError::Busy,
                mpsc::error::TrySendError::Closed(_) => HubError::Closed,
            })?;
        let result = timeout(duration, response)
            .await
            .map_err(|_| HubError::Timeout)
            .and_then(|received| received.map_err(|_| HubError::Closed))
            .and_then(|inner| inner);
        if let Err(ref error) = result {
            let class = match error {
                HubError::Closed => "closed".to_owned(),
                HubError::Timeout => "timeout".to_owned(),
                HubError::Network => "network".to_owned(),
                HubError::Protocol => "protocol".to_owned(),
                HubError::Busy => "busy".to_owned(),
                HubError::Endpoint => "endpoint".to_owned(),
                HubError::Server(message) => {
                    let short: String = message.chars().take(80).collect();
                    format!("server:{short}")
                }
            };
            crate::flight_recorder::global().record(
                crate::flight_recorder::DiagnosticEventKind::Hub,
                "invoke_err",
                &format!("target={target} err={class}"),
            );
        }
        result
    }

    pub fn is_connected(&self) -> bool {
        !self.0.stop.is_cancelled()
    }
    pub(crate) async fn disconnected(&self) {
        self.0.stop.cancelled().await;
    }
    pub fn close(&self) {
        self.0.stop.cancel();
    }

    pub async fn send(&self, target: &str, arguments: Vec<Value>) -> Result<(), HubError> {
        if self.0.stop.is_cancelled() {
            return Err(HubError::Closed);
        }
        let duration = Duration::from_secs(5);
        let (reply, response) = oneshot::channel();
        self.0
            .requests
            .try_send(Request {
                target: target.to_owned(),
                arguments,
                deadline: Instant::now() + duration,
                reply,
                notification: true,
            })
            .map_err(|_| HubError::Busy)?;
        let result = timeout(duration, response)
            .await
            .map_err(|_| HubError::Timeout)
            .and_then(|received| received.map_err(|_| HubError::Closed))
            .and_then(|inner| inner);
        if let Err(ref error) = result {
            let class = match error {
                HubError::Closed => "closed".to_owned(),
                HubError::Timeout => "timeout".to_owned(),
                HubError::Network => "network".to_owned(),
                HubError::Protocol => "protocol".to_owned(),
                HubError::Busy => "busy".to_owned(),
                HubError::Endpoint => "endpoint".to_owned(),
                HubError::Server(message) => {
                    let short: String = message.chars().take(80).collect();
                    format!("server:{short}")
                }
            };
            crate::flight_recorder::global().record(
                crate::flight_recorder::DiagnosticEventKind::Hub,
                "send_invoke_err",
                &format!("target={target} err={class}"),
            );
        }
        result?;
        Ok(())
    }

    pub async fn set_show_last_online(&self, show: bool) -> Result<(), HubError> {
        self.show_last_online_result(show).await.map(|_| ())
    }

    pub async fn set_show_last_online_confirmed(&self, show: bool) -> Result<(), HubError> {
        match self.show_last_online_result(show).await? {
            serde_json::Value::Null | serde_json::Value::Bool(true) => Ok(()),
            _ => Err(HubError::Protocol),
        }
    }

    async fn show_last_online_result(&self, show: bool) -> Result<serde_json::Value, HubError> {
        self.invoke(
            "SetShowLastOnline",
            vec![serde_json::Value::Bool(show)],
            Duration::from_secs(10),
        )
        .await
    }

    pub async fn update_user_password(&self, new_password: &str) -> Result<bool, HubError> {
        let res = self
            .invoke(
                "UpdateUserPassword",
                vec![serde_json::Value::String(new_password.to_string())],
                Duration::from_secs(10),
            )
            .await?;
        match res {
            serde_json::Value::Bool(b) => Ok(b),
            _ => Err(HubError::Protocol),
        }
    }

    pub async fn delete_my_account(&self) -> Result<bool, HubError> {
        let res = self
            .invoke("DeleteMyAccount", Vec::new(), Duration::from_secs(10))
            .await?;
        match res {
            serde_json::Value::Bool(b) => Ok(b),
            _ => Err(HubError::Protocol),
        }
    }

    pub async fn resume_session(
        &self,
        voice_session_id: &str,
        resume_token: &str,
    ) -> Result<Value, HubError> {
        self.invoke(
            "ResumeSession",
            vec![
                serde_json::Value::String(voice_session_id.to_owned()),
                serde_json::Value::String(resume_token.to_owned()),
            ],
            Duration::from_secs(8),
        )
        .await
    }

    pub async fn send_ice_candidates(
        &self,
        target_user_id: &str,
        candidates: &[String],
    ) -> Result<(), HubError> {
        if candidates.is_empty() {
            return Ok(());
        }
        self.send(
            "SendIceCandidates",
            vec![
                serde_json::Value::String(target_user_id.to_owned()),
                serde_json::json!(candidates),
            ],
        )
        .await
    }
}

pub fn validate_endpoint(endpoint: &str) -> Result<Url, HubError> {
    let url = Url::parse(endpoint).map_err(|_| HubError::Endpoint)?;
    let loopback = url.host().is_some_and(|host| match host {
        url::Host::Domain(domain) => domain == "localhost",
        url::Host::Ipv4(address) => address.is_loopback(),
        url::Host::Ipv6(address) => address.is_loopback(),
    });
    if !(url.scheme() == "https" || url.scheme() == "http" && loopback)
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(HubError::Endpoint);
    }
    Ok(url)
}

fn dispatch(
    mut record: Value,
    pending: &mut BTreeMap<String, Request>,
    events: &EventQueue,
) -> Result<(), HubError> {
    match record["type"].as_u64() {
        Some(1) => {
            let target = record["target"].as_str().ok_or(HubError::Protocol)?;
            let target = target.to_owned();
            let Value::Array(arguments) = record["arguments"].take() else {
                return Err(HubError::Protocol);
            };
            events.push(HubEvent { target, arguments })?;
        }
        Some(3) => {
            let id = record["invocationId"].as_str().ok_or(HubError::Protocol)?;
            if let Some(request) = pending.remove(id) {
                let result = match record.get("error") {
                    Some(Value::String(error)) => Err(HubError::Server(error.clone())),
                    Some(_) => Err(HubError::Protocol),
                    None => Ok(record.get("result").cloned().unwrap_or(Value::Null)),
                };
                let _ = request.reply.send(result);
            }
        }
        Some(6) => {}
        Some(7) => {
            return Err(record
                .get("error")
                .and_then(Value::as_str)
                .map(|error| HubError::Server(error.to_owned()))
                .unwrap_or(HubError::Closed))
        }
        _ => return Err(HubError::Protocol),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn endpoints_preserve_tls_and_do_not_accept_embedded_credentials() {
        assert!(validate_endpoint("http://127.0.0.1:9000/zabor_v3").is_ok());
        assert!(validate_endpoint("http://[::1]:9000/zabor_v3").is_ok());
        assert!(validate_endpoint("https://example.invalid/zabor_v3").is_ok());
        for endpoint in [
            "http://example.invalid/hub",
            "https://name:password@example.invalid/hub",
            "https://example.invalid/hub?access_token=x",
            "https://example.invalid/hub#part",
        ] {
            assert_eq!(validate_endpoint(endpoint), Err(HubError::Endpoint));
        }
    }

    #[test]
    fn completion_for_an_expired_request_does_not_complete_a_new_one() {
        let events = EventQueue::default();
        let (reply, mut response) = oneshot::channel();
        let mut pending = BTreeMap::new();
        pending.insert(
            "2".to_owned(),
            Request {
                target: "Login".into(),
                arguments: vec![],
                deadline: Instant::now() + Duration::from_secs(1),
                reply,
                notification: false,
            },
        );
        dispatch(
            json!({"type":3,"invocationId":"1","result":true}),
            &mut pending,
            &events,
        )
        .unwrap();
        assert!(response.try_recv().is_err());
        dispatch(
            json!({"type":3,"invocationId":"2","result":false}),
            &mut pending,
            &events,
        )
        .unwrap();
        assert_eq!(response.try_recv().unwrap(), Ok(json!(false)));
    }

    #[tokio::test]
    async fn speaking_burst_preserves_invocation_receipts_and_ordered_voice_events() {
        let events = Arc::new(EventQueue::default());
        let sender = EventSender(events.clone());
        let mut receiver = HubEvents(events.clone());
        let (reply, response) = oneshot::channel();
        let mut pending = BTreeMap::from([(String::from("1"), Request {
            target: "JoinChannel".into(),
            arguments: vec![],
            deadline: Instant::now() + Duration::from_secs(1),
            reply,
            notification: false,
        })]);
        for _ in 0..MAX_QUEUED_EVENTS {
            dispatch(json!({"type":1,"target":"UserSpeaking","arguments":["peer", true]}), &mut pending, &events).unwrap();
            dispatch(json!({"type":1,"target":"UserSpeaking","arguments":["peer", false]}), &mut pending, &events).unwrap();
        }
        dispatch(json!({"type":1,"target":"UserLeftChannel","arguments":["peer", "channel"]}), &mut pending, &events).unwrap();
        dispatch(json!({"type":1,"target":"UserSpeaking","arguments":["peer", true]}), &mut pending, &events).unwrap();
        dispatch(json!({"type":3,"invocationId":"1","result":true}), &mut pending, &events).unwrap();
        assert_eq!(response.await.unwrap(), Ok(json!(true)));

        drop(sender);
        assert_eq!(receiver.recv().await.unwrap().arguments, [json!("peer"), json!(false)]);
        assert_eq!(receiver.recv().await.unwrap().target, "UserLeftChannel");
        assert_eq!(receiver.recv().await.unwrap().arguments, [json!("peer"), json!(true)]);
        assert!(receiver.recv().await.is_none());
    }

    #[tokio::test]
    async fn status_and_full_sync_burst_coalesces_fields_without_overflowing_event_queue() {
        let events = Arc::new(EventQueue::default());
        let sender = EventSender(events.clone());
        let mut receiver = HubEvents(events.clone());
        let mut pending = BTreeMap::new();
        for index in 0..(MAX_QUEUED_EVENTS + 100) {
            dispatch(
                json!({"type":1,"target":"UserSpeaking","arguments":["peer-a", index % 2 == 0]}),
                &mut pending,
                &events,
            )
            .unwrap();
            dispatch(
                json!({"type":1,"target":"UserStateChanged","arguments":[{"userId":"peer-a","isMuted":true}]}),
                &mut pending,
                &events,
            )
            .unwrap();
            dispatch(
                json!({"type":1,"target":"UserStateChanged","arguments":[{"userId":"peer-a","isServerMuted":true}]}),
                &mut pending,
                &events,
            )
            .unwrap();
            dispatch(
                json!({"type":1,"target":"SyncFullChannelState","arguments":[{"channel":[{"id":"peer-a","seq":index}]}]}),
                &mut pending,
                &events,
            )
            .unwrap();
        }
        dispatch(
            json!({"type":1,"target":"UserStateChanged","arguments":[{"userId":"peer-a","isDeafened":true}]}),
            &mut pending,
            &events,
        )
        .unwrap();
        dispatch(
            json!({"type":1,"target":"UserLeftChannel","arguments":["peer-a", "channel"]}),
            &mut pending,
            &events,
        )
        .unwrap();
        dispatch(
            json!({"type":1,"target":"UserStateChanged","arguments":[{"userId":"peer-a","isMuted":false}]}),
            &mut pending,
            &events,
        )
        .unwrap();
        drop(sender);

        let mut drained = Vec::new();
        while let Some(event) = receiver.recv().await {
            drained.push(event);
        }
        let left_index = drained
            .iter()
            .position(|event| event.target == "UserLeftChannel")
            .expect("UserLeftChannel barrier present");
        let sync_index = drained[..left_index]
            .iter()
            .position(|event| event.target == "SyncFullChannelState")
            .expect("coalesced SyncFullChannelState before barrier");
        assert_eq!(
            drained[sync_index].arguments[0]["channel"][0]["seq"],
            json!(MAX_QUEUED_EVENTS + 99)
        );
        let merged_before_sync = drained[..sync_index]
            .iter()
            .find(|event| event.target == "UserStateChanged")
            .expect("merged UserStateChanged before SyncFullChannelState");
        assert_eq!(merged_before_sync.arguments[0]["isMuted"], json!(true));
        assert_eq!(merged_before_sync.arguments[0]["isServerMuted"], json!(true));
        let after_sync = drained[(sync_index + 1)..left_index]
            .iter()
            .find(|event| event.target == "UserStateChanged")
            .expect("post-sync UserStateChanged preserved after SyncFullChannelState");
        assert_eq!(after_sync.arguments[0]["isDeafened"], json!(true));
        assert_eq!(drained[left_index + 1].target, "UserStateChanged");
        assert_eq!(drained[left_index + 1].arguments[0]["isMuted"], json!(false));
    }
}
