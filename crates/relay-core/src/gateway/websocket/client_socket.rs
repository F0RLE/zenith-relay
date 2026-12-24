use super::{
    GatewayFailure, MAX_WEBSOCKET_MESSAGE_BYTES, Message, TokioInstant, request::RequestEnvelope,
};
use axum::extract::ws::WebSocket as RawWebSocket;
use futures_util::Sink;
use std::collections::VecDeque;
use std::pin::Pin;
use std::task::{Context, Poll};

pub(super) const MAX_QUEUED_REQUESTS: usize = 32;
pub(super) const MAX_QUEUED_BYTES: usize = MAX_WEBSOCKET_MESSAGE_BYTES;

#[derive(Default)]
struct PendingRequests {
    messages: VecDeque<PendingRequest>,
    bytes: usize,
    selected: Option<usize>,
}

struct PendingRequest {
    message: Message,
    received: TokioInstant,
    lane: Option<String>,
    needs_idle: bool,
}

impl PendingRequests {
    #[cfg(test)]
    fn push(&mut self, message: Message) -> Result<bool, GatewayFailure> {
        self.push_with_policy(message, false, TokioInstant::now())
    }

    fn push_with_policy(
        &mut self,
        message: Message,
        needs_idle: bool,
        received: TokioInstant,
    ) -> Result<bool, GatewayFailure> {
        let payload = match &message {
            Message::Text(text) => text.as_bytes(),
            Message::Binary(bytes) => bytes.as_ref(),
            _ => return Ok(false),
        };
        let envelope = RequestEnvelope::parse(payload)?;
        if envelope
            .kind()
            .ok()
            .flatten()
            .is_some_and(|kind| kind != "response.create")
        {
            return Ok(false);
        }
        if self.messages.len() >= MAX_QUEUED_REQUESTS
            || payload.len() > MAX_QUEUED_BYTES.saturating_sub(self.bytes)
        {
            return Err(GatewayFailure::invalid_request(
                "WebSocket pending request queue is full",
            ));
        }
        self.bytes += payload.len();
        self.messages.push_back(PendingRequest {
            lane: envelope.stream_id().ok().flatten(),
            message,
            received,
            needs_idle,
        });
        Ok(true)
    }

    fn pop(&mut self) -> Option<(Message, TokioInstant)> {
        self.remove(0).map(|entry| (entry.message, entry.received))
    }

    fn select_ready(
        &mut self,
        idle: bool,
        ready: impl Fn(Option<&str>) -> bool,
    ) -> Option<Message> {
        debug_assert!(self.selected.is_none());
        if !idle && self.messages.iter().any(|entry| entry.needs_idle) {
            return None;
        }
        let index = self
            .messages
            .iter()
            .position(|entry| ready(entry.lane.as_deref()))?;
        // Keep the queue position and byte budget until preparation ends:
        // the selected frame may still need to wait for socket replacement.
        self.selected = Some(index);
        Some(self.messages[index].message.clone())
    }

    fn defer_selected_until_idle(&mut self) -> bool {
        let Some(index) = self.selected.take() else {
            return false;
        };
        self.messages[index].needs_idle = true;
        true
    }

    fn hold_for_preparation(
        &mut self,
        message: Message,
        received: TokioInstant,
    ) -> Result<(), GatewayFailure> {
        if self.selected.is_none() {
            if !self.push_with_policy(message, false, received)? {
                return Err(GatewayFailure::invalid_request(
                    "only response.create messages are supported",
                ));
            }
            self.selected = Some(self.messages.len() - 1);
        }
        Ok(())
    }

    fn finish_selected(&mut self) {
        if let Some(index) = self.selected.take() {
            self.remove(index);
        }
    }

    fn remove(&mut self, index: usize) -> Option<PendingRequest> {
        let entry = self.messages.remove(index)?;
        self.bytes -= match &entry.message {
            Message::Text(text) => text.len(),
            Message::Binary(bytes) => bytes.len(),
            _ => unreachable!("only request data frames are queued"),
        };
        Some(entry)
    }
}

/// Own pending client input across native connection retries and HTTP fallback.
/// Preparing a queued request waits until its lane can start.
pub(super) struct WebSocket {
    socket: Socket,
    pending: PendingRequests,
    connection_id: String,
    pub(super) rotate_at: Option<super::TokioInstant>,
    unserved: bool,
}

enum Socket {
    Raw(Box<RawWebSocket>),
    Lane(Box<super::multiplex::LaneSocket>),
}

impl WebSocket {
    pub(super) fn new(socket: RawWebSocket) -> Self {
        Self {
            socket: Socket::Raw(Box::new(socket)),
            rotate_at: None,
            unserved: false,
            pending: PendingRequests::default(),
            connection_id: crate::gateway::request::request_id(),
        }
    }

    pub(super) fn from_lane(socket: super::multiplex::LaneSocket) -> Self {
        Self {
            socket: Socket::Lane(Box::new(socket)),
            rotate_at: None,
            unserved: false,
            pending: PendingRequests::default(),
            connection_id: crate::gateway::request::request_id(),
        }
    }

    pub(super) fn siwc_socket_context(&self, request: &super::ClientRequest) -> Option<String> {
        let stream = request.stream_id.as_deref();
        let context = request.client_identity.context_id.as_deref();
        if stream.is_none() && context.is_some() {
            return None; // Preserve shared HTTP/WS affinity for an identified chat.
        }
        // stream_id is scoped to this client socket, not a global chat identity.
        Some(format!(
            "ws:{}:{}:{}",
            self.connection_id,
            stream.unwrap_or_default(),
            context.unwrap_or_default()
        ))
    }

    pub(super) fn is_http_lane(&self) -> bool {
        matches!(self.socket, Socket::Lane(_))
    }

    pub(super) fn idle_physical_socket(&self) -> bool {
        !self.is_http_lane() && self.pending.messages.is_empty()
    }

    pub(super) fn rotating(&self) -> bool {
        self.rotate_at
            .is_some_and(|at| super::TokioInstant::now() >= at)
    }

    pub(super) async fn rotate(&mut self, handoff_pending: bool) {
        let unserved = handoff_pending || self.unserved || !self.pending.messages.is_empty();
        super::close_for_rotation(self, unserved).await;
    }

    pub(super) fn stop_admission(&mut self) -> bool {
        if self.rotating() {
            self.unserved = true;
            return true;
        }
        false
    }

    pub(super) async fn note_request_prepared(&mut self) -> Result<(), ()> {
        match &mut self.socket {
            Socket::Raw(_) => Ok(()),
            Socket::Lane(socket) => socket.note_prepared().await,
        }
    }

    pub(super) async fn recv(&mut self) -> Option<Result<(Message, TokioInstant), axum::Error>> {
        if let Some(message) = self.pending.pop() {
            return Some(Ok(message));
        }
        match &mut self.socket {
            Socket::Raw(socket) => socket
                .recv()
                .await
                .map(|m| m.map(|m| (m, TokioInstant::now()))),
            Socket::Lane(socket) => socket.recv().await,
        }
    }

    pub(super) async fn recv_live(&mut self) -> Option<Result<Message, axum::Error>> {
        match &mut self.socket {
            Socket::Raw(socket) => socket.recv().await,
            Socket::Lane(socket) => socket.recv_live().await,
        }
    }

    pub(super) async fn recv_native(
        &mut self,
        idle: bool,
        ready: impl Fn(Option<&str>) -> bool,
    ) -> Option<(Result<Message, axum::Error>, bool)> {
        if !self.rotating()
            && let Some(message) = self.pending.select_ready(idle, ready)
        {
            return Some((Ok(message), true));
        }
        self.recv_live().await.map(|message| (message, false))
    }

    pub(super) fn finish_selected(&mut self) {
        self.pending.finish_selected();
    }

    pub(super) fn selected_ingress(&self) -> TokioInstant {
        self.pending
            .selected
            .map(|index| self.pending.messages[index].received)
            .unwrap_or_else(TokioInstant::now)
    }

    pub(super) fn hold_for_preparation(
        &mut self,
        message: &Message,
        received: TokioInstant,
    ) -> Result<(), GatewayFailure> {
        self.pending.hold_for_preparation(message.clone(), received)
    }

    pub(super) fn request_lane(&self, message: &Message) -> Option<String> {
        if let Some(index) = self.pending.selected {
            return self.pending.messages[index].lane.clone();
        }
        match message {
            Message::Text(text) => super::ClientRequest::error_stream_id(text.as_bytes()),
            Message::Binary(bytes) => super::ClientRequest::error_stream_id(bytes),
            _ => None,
        }
    }

    pub(super) fn has_pending_lane(&self, lane: Option<&str>) -> bool {
        self.pending
            .messages
            .iter()
            .any(|entry| entry.lane.as_deref() == lane)
    }

    pub(super) fn waits_for_idle(&self) -> bool {
        self.pending.messages.iter().any(|entry| entry.needs_idle)
    }

    pub(super) async fn defer_until_idle(
        &mut self,
        message: &Message,
        received: TokioInstant,
    ) -> Result<(), GatewayFailure> {
        if !self.pending.defer_selected_until_idle() {
            self.defer_with_policy(message, true, received).await?;
        }
        Ok(())
    }

    pub(super) async fn defer_request(
        &mut self,
        message: &Message,
    ) -> Result<bool, GatewayFailure> {
        if self.rotating() && super::is_generation(message) {
            self.unserved = true;
            return Ok(true);
        }
        self.defer_with_policy(message, false, TokioInstant::now())
            .await
    }

    async fn defer_with_policy(
        &mut self,
        message: &Message,
        needs_idle: bool,
        received: TokioInstant,
    ) -> Result<bool, GatewayFailure> {
        let queued = self
            .pending
            .push_with_policy(message.clone(), needs_idle, received);
        match queued {
            Ok(queued) => Ok(queued),
            Err(failure) => {
                let payload = match message {
                    Message::Text(text) => text.as_bytes(),
                    Message::Binary(bytes) => bytes.as_ref(),
                    _ => unreachable!("only data frames can fail queue admission"),
                };
                let stream_id = (payload.len() <= MAX_WEBSOCKET_MESSAGE_BYTES)
                    .then(|| super::ClientRequest::error_stream_id(payload))
                    .flatten();
                super::failure::send_request_error(self, &failure, None, stream_id.as_deref())
                    .await
                    .map_err(|_| GatewayFailure::client_closed())?;
                Ok(true)
            }
        }
    }
}

impl Sink<Message> for WebSocket {
    type Error = axum::Error;

    fn poll_ready(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        match &mut self.socket {
            Socket::Raw(socket) => Pin::new(socket.as_mut()).poll_ready(cx),
            Socket::Lane(socket) => Pin::new(socket.as_mut()).poll_ready(cx),
        }
    }

    fn start_send(mut self: Pin<&mut Self>, message: Message) -> Result<(), Self::Error> {
        match &mut self.socket {
            Socket::Raw(socket) => Pin::new(socket.as_mut()).start_send(message),
            Socket::Lane(socket) => Pin::new(socket.as_mut()).start_send(message),
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        match &mut self.socket {
            Socket::Raw(socket) => Pin::new(socket.as_mut()).poll_flush(cx),
            Socket::Lane(socket) => Pin::new(socket.as_mut()).poll_flush(cx),
        }
    }

    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        match &mut self.socket {
            Socket::Raw(socket) => Pin::new(socket.as_mut()).poll_close(cx),
            Socket::Lane(socket) => Pin::new(socket.as_mut()).poll_close(cx),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(index: usize) -> Message {
        Message::Text(format!(r#"{{"type":"response.create","input":{index}}}"#).into())
    }

    #[test]
    fn pending_requests_preserve_fifo_and_release_their_byte_budget() {
        let mut pending = PendingRequests::default();
        for index in 0..MAX_QUEUED_REQUESTS {
            assert!(matches!(pending.push(request(index)), Ok(true)));
        }
        assert!(pending.push(request(MAX_QUEUED_REQUESTS)).is_err());
        for index in 0..MAX_QUEUED_REQUESTS {
            assert_eq!(pending.pop().unwrap().0, request(index));
        }
        assert!(pending.pop().is_none());
        assert_eq!(pending.bytes, 0);
        assert!(matches!(pending.push(request(0)), Ok(true)));
    }

    #[test]
    fn native_queue_skips_busy_lanes_but_never_overtakes_an_idle_only_head() {
        let mut pending = PendingRequests::default();
        let frame = |lane: &str, index: usize| {
            Message::Text(format!(r#"{{"stream_id":"{lane}","input":{index}}}"#).into())
        };
        assert!(matches!(
            pending.push_with_policy(frame("a", 0), true, TokioInstant::now()),
            Ok(true)
        ));
        assert!(matches!(pending.push(frame("a", 1)), Ok(true)));
        assert!(matches!(pending.push(frame("b", 2)), Ok(true)));
        assert!(pending.select_ready(false, |_| true).is_none());
        assert_eq!(pending.select_ready(true, |_| true), Some(frame("a", 0)));
        pending.finish_selected();
        assert_eq!(
            pending.select_ready(false, |lane| lane == Some("b")),
            Some(frame("b", 2))
        );
        pending.finish_selected();
        assert_eq!(pending.select_ready(false, |_| true), Some(frame("a", 1)));
        pending.finish_selected();
        assert_eq!(pending.bytes, 0);
        assert!(matches!(pending.push(frame("a", 3)), Ok(true)));
        assert!(matches!(pending.push(request(4)), Ok(true)));
        assert_eq!(
            pending.select_ready(false, |lane| lane.is_none()),
            Some(request(4))
        );
        pending.finish_selected();
        assert_eq!(pending.pop().unwrap().0, frame("a", 3));
        assert_eq!(pending.bytes, 0);
    }

    #[test]
    fn native_queue_reserves_the_selected_frame_until_preparation_finishes() {
        let mut pending = PendingRequests::default();
        for index in 0..MAX_QUEUED_REQUESTS {
            assert!(matches!(pending.push(request(index)), Ok(true)));
        }
        assert_eq!(pending.select_ready(false, |_| true), Some(request(0)));
        assert!(pending.push(request(MAX_QUEUED_REQUESTS)).is_err());
        assert!(pending.defer_selected_until_idle());
        assert!(pending.select_ready(false, |_| true).is_none());
        assert_eq!(pending.select_ready(true, |_| true), Some(request(0)));
        pending.finish_selected();
        assert_eq!(pending.pop().unwrap().0, request(1));
        assert!(matches!(
            pending.push(request(MAX_QUEUED_REQUESTS)),
            Ok(true)
        ));
    }

    #[test]
    fn native_queue_keeps_a_live_discovery_frame_ahead_of_later_requests() {
        let mut pending = PendingRequests::default();
        let discovery = Message::Text(r#"{"stream_id":"lookup","model":"cold"}"#.into());
        let later = Message::Text(r#"{"stream_id":"lookup","model":"warm"}"#.into());
        assert!(matches!(pending.push(request(0)), Ok(true)));
        let received = TokioInstant::now() - std::time::Duration::from_secs(2);
        assert!(
            pending
                .hold_for_preparation(discovery.clone(), received)
                .is_ok()
        );
        assert!(matches!(pending.push(later.clone()), Ok(true)));
        assert!(pending.defer_selected_until_idle());
        assert!(pending.select_ready(false, |_| true).is_none());
        assert_eq!(pending.pop().unwrap().0, request(0));
        assert_eq!(pending.pop(), Some((discovery, received)));
        assert_eq!(pending.pop().unwrap().0, later);
        assert_eq!(pending.bytes, 0);
    }

    #[test]
    fn controls_and_invalid_frames_do_not_enter_the_request_queue() {
        let mut pending = PendingRequests::default();
        for message in [
            Message::Ping(Default::default()),
            Message::Close(None),
            Message::Text(r#"{"type":"response.interrupt"}"#.into()),
        ] {
            assert!(matches!(pending.push(message), Ok(false)));
        }
        for payload in ["invalid", "[]", "null"] {
            assert!(pending.push(Message::Text(payload.into())).is_err());
        }
        assert!(pending.messages.is_empty());
        assert_eq!(pending.bytes, 0);
    }

    #[test]
    fn pending_requests_bound_bytes_and_preserve_native_wire_data() {
        let mut pending = PendingRequests::default();
        let prefix = r#"{ "type":"response.create", "precise":9007199254740993, "input":""#;
        let payload = format!(
            "{prefix}{}\"}}",
            "x".repeat(MAX_QUEUED_BYTES - prefix.len() - 2)
        );
        let frame = Message::Binary(payload.into_bytes().into());
        assert!(matches!(pending.push(frame.clone()), Ok(true)));
        assert_eq!(pending.bytes, MAX_QUEUED_BYTES);
        assert!(pending.push(request(1)).is_err());
        assert_eq!(pending.pop().unwrap().0, frame);
        assert_eq!(pending.bytes, 0);
    }
}
