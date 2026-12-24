use super::*;
use futures_util::{FutureExt, Sink, SinkExt, Stream, future::BoxFuture, stream::FuturesUnordered};
use std::collections::BTreeMap;
use tokio::sync::{mpsc, watch};

mod queue;
mod socket;
#[cfg(test)]
mod tests;
use queue::{Envelope, Lane, Pending, payload};
pub(super) use socket::LaneSocket;
use socket::{Activity, Inputs, Output};

const MAX_ACTIVE: usize = MAX_ACTIVE_RESPONSES;
const MAX_CONTROL_BYTES: usize = 16 * 1024;
const MAX_LOCAL_OUTPUTS: usize = 16;

struct Worker {
    id: u64,
    inputs: Inputs,
    active: bool,
}

struct Dispatcher {
    lanes: BTreeMap<Lane, Option<Worker>>,
    pending: Pending,
    workers: FuturesUnordered<BoxFuture<'static, (Lane, u64)>>,
    next_worker: u64,
    output: mpsc::Sender<Output>,
    activity: mpsc::Sender<Activity>,
    cancelled: watch::Receiver<bool>,
}

impl Dispatcher {
    fn active(&self) -> usize {
        self.lanes
            .values()
            .flatten()
            .filter(|worker| worker.active)
            .count()
    }

    fn admit(&mut self, message: Message) -> Result<(), (GatewayFailure, Lane)> {
        let received = TokioInstant::now();
        let envelope = Envelope::parse(&message)
            .map_err(|failure| (failure, ClientRequest::error_stream_id(payload(&message))))?;
        let lane = envelope.lane;
        if !envelope.create {
            let worker = self
                .lanes
                .get(&lane)
                .and_then(Option::as_ref)
                .filter(|worker| worker.active);
            if payload(&message).len() <= MAX_CONTROL_BYTES
                && worker.is_some_and(|worker| worker.inputs.controls.try_send(message).is_ok())
            {
                return Ok(());
            }
            return Err((
                GatewayFailure::invalid_request(
                    "control has no active response or its queue is full",
                ),
                lane,
            ));
        }
        if lane.is_some()
            && !self.lanes.contains_key(&lane)
            && self.lanes.keys().filter(|lane| lane.is_some()).count() >= MAX_NAMED_STREAMS
        {
            return Err((super::connection_responses::stream_limit_failure(), lane));
        }
        self.pending
            .push(lane.clone(), message, received)
            .map_err(|failure| (failure, lane.clone()))?;
        self.lanes.entry(lane).or_default();
        Ok(())
    }

    fn schedule(
        &mut self,
        runtime: &Arc<GatewayRuntime>,
        key: &AuthenticatedKey,
        headers: &HeaderMap,
    ) -> bool {
        while self.active() < MAX_ACTIVE {
            let Some(queued) = self.pending.take_ready(|lane| {
                self.lanes
                    .get(lane)
                    .and_then(Option::as_ref)
                    .is_none_or(|worker| !worker.active)
            }) else {
                break;
            };
            if self
                .lanes
                .get(&queued.lane)
                .and_then(Option::as_ref)
                .is_none()
            {
                self.next_worker += 1;
                let id = self.next_worker;
                let (socket, inputs) = LaneSocket::new(
                    id,
                    self.output.clone(),
                    self.activity.clone(),
                    self.cancelled.clone(),
                );
                let (runtime, key, headers, lane) = (
                    runtime.clone(),
                    key.clone(),
                    headers.clone(),
                    queued.lane.clone(),
                );
                self.workers.push(
                    async move {
                        handle_connection(
                            &mut WebSocket::from_lane(socket),
                            runtime,
                            key,
                            headers,
                            None,
                        )
                        .await;
                        (lane, id)
                    }
                    .boxed(),
                );
                self.lanes.insert(
                    queued.lane.clone(),
                    Some(Worker {
                        id,
                        inputs,
                        active: false,
                    }),
                );
            }
            let Some(worker) = self.lanes.get_mut(&queued.lane).and_then(Option::as_mut) else {
                return false;
            };
            match worker
                .inputs
                .requests
                .try_send((queued.message, queued.received))
            {
                Ok(()) => worker.active = true,
                Err(mpsc::error::TrySendError::Closed((message, received))) => {
                    // A retired worker may finish between its ready notification
                    // and the dispatcher observing completion. Keep this request.
                    self.pending.restore_front(queue::Queued {
                        lane: queued.lane.clone(),
                        message,
                        received,
                    });
                    self.lanes.insert(queued.lane, None);
                }
                Err(mpsc::error::TrySendError::Full(_)) => return false,
            }
        }
        true
    }

    fn ready(&mut self, id: u64) {
        if let Some(worker) = self
            .lanes
            .values_mut()
            .flatten()
            .find(|worker| worker.id == id)
        {
            worker.active = false;
        }
    }

    fn finished(&mut self, lane: Lane, id: u64) {
        if let Some(slot) = self.lanes.get_mut(&lane)
            && slot.as_ref().is_some_and(|worker| worker.id == id)
        {
            *slot = None;
        }
    }
}

/// One physical reader/writer; each lane retains the existing HTTP request owner.
pub(super) async fn serve_http(
    downstream: axum::extract::ws::WebSocket,
    runtime: Arc<GatewayRuntime>,
    key: AuthenticatedKey,
    headers: HeaderMap,
) {
    let (mut writer, mut reader) = downstream.split();
    match serve_http_io(&mut reader, &mut writer, runtime, key, headers).await {
        Exit::PeerClose => {
            // Axum queued the reply when it read Close. The owners are already drained.
            let _ = timeout(io::CLOSE_TIMEOUT, writer.flush()).await;
        }
        Exit::InitialTimeout => {
            if let Ok(downstream) = writer.reunite(reader) {
                send_gateway_error(
                    &mut WebSocket::new(downstream),
                    &GatewayFailure::request_timeout(),
                    None,
                    None,
                )
                .await;
            }
        }
        Exit::ConnectionLimit => {
            if let Ok(downstream) = writer.reunite(reader) {
                close_at_connection_limit(&mut WebSocket::new(downstream)).await;
            }
        }
        Exit::Rotation { unserved } => {
            if let Ok(downstream) = writer.reunite(reader) {
                close_for_rotation(&mut WebSocket::new(downstream), unserved).await;
            }
        }
        Exit::Retired => {
            if let Ok(downstream) = writer.reunite(reader) {
                close_retired_connection(&mut WebSocket::new(downstream)).await;
            }
        }
        Exit::Stopped => {}
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Exit {
    Stopped,
    Retired,
    PeerClose,
    InitialTimeout,
    ConnectionLimit,
    Rotation { unserved: bool },
}

async fn serve_http_io(
    reader: &mut (impl Stream<Item = Result<Message, axum::Error>> + Unpin),
    writer: &mut (impl Sink<Message> + Unpin),
    runtime: Arc<GatewayRuntime>,
    key: AuthenticatedKey,
    headers: HeaderMap,
) -> Exit {
    let (output, outputs) = mpsc::channel(MAX_ACTIVE);
    // Errors and heartbeat traffic cannot steal the lanes' output slots.
    let (local, local_outputs) = mpsc::channel(MAX_LOCAL_OUTPUTS);
    let (activity, mut activities) = mpsc::channel(64);
    let (cancel, cancelled) = watch::channel(false);
    let mut dispatcher = Dispatcher {
        lanes: BTreeMap::new(),
        pending: Pending::default(),
        workers: FuturesUnordered::new(),
        next_worker: 0,
        output,
        activity,
        cancelled,
    };
    let opened = TokioInstant::now();
    let initial_deadline = opened + INITIAL_MESSAGE_TIMEOUT;
    let expires_at = opened + RESPONSES_WEBSOCKET_LIFETIME;
    let rotate_at = expires_at - ROTATION_RESERVE;
    let mut unserved = false;
    let mut prepared = false;
    let mut last_activity = TokioInstant::now();
    let mut heartbeat = interval_at(
        last_activity + WEBSOCKET_HEARTBEAT_INTERVAL,
        WEBSOCKET_HEARTBEAT_INTERVAL,
    );
    heartbeat.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut writing = false;
    let exit = {
        // Keep a single write future across polls, so reading the next frame
        // neither waits for this write nor cancels it.
        let writes = socket::write_outputs(writer, outputs, local_outputs, &mut writing);
        tokio::pin!(writes);
        loop {
            if TokioInstant::now() >= expires_at {
                break Exit::ConnectionLimit;
            }
            let rotating = TokioInstant::now() >= rotate_at;
            if rotating {
                // Ready is sent after the terminal write is acknowledged.
                // Never wake an idle worker to take another queued turn.
                if dispatcher.active() == 0 {
                    break Exit::Rotation {
                        unserved: unserved || !dispatcher.pending.is_empty(),
                    };
                }
            } else if !dispatcher.schedule(&runtime, &key, &headers) {
                break Exit::Stopped;
            }
            tokio::select! {
                () = &mut writes => break Exit::Stopped,
                // schedule has assigned every ready turn. Only the physical
                // socket, never a single idle lane, may close after retirement.
                () = runtime.wait_for_retirement(), if dispatcher.active() == 0 => break Exit::Retired,
                _ = sleep_until(expires_at) => break Exit::ConnectionLimit,
                _ = sleep_until(rotate_at), if !rotating => continue,
                _ = sleep_until(initial_deadline), if !prepared => break Exit::InitialTimeout,
                _ = sleep_until(last_activity + WEBSOCKET_IDLE_TIMEOUT), if dispatcher.active() == 0 => break Exit::Stopped,
                _ = heartbeat.tick() => {
                    if local.try_send(Message::Ping(Default::default())).is_err() {
                        break Exit::Stopped;
                    }
                }
                incoming = reader.next() => {
                    last_activity = TokioInstant::now();
                    match incoming {
                        Some(Ok(message @ (Message::Text(_) | Message::Binary(_)))) => {
                            if TokioInstant::now() >= rotate_at && is_generation(&message) {
                                unserved = true;
                                continue;
                            }
                            if let Err((failure, lane)) = dispatcher.admit(message) {
                                let error = failure::gateway_error_event(&failure, None, lane.as_deref());
                                if local.try_send(Message::Text(error.to_string().into())).is_err() {
                                    break Exit::Stopped;
                                }
                            }
                        }
                        // The physical socket replies to Ping itself.
                        Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                        Some(Ok(Message::Close(_))) => break Exit::PeerClose,
                        _ => break Exit::Stopped,
                    }
                }
                Some(activity) = activities.recv() => {
                    last_activity = TokioInstant::now();
                    match activity {
                        Activity::Ready(id) => dispatcher.ready(id),
                        Activity::Prepared => prepared = true,
                    }
                }
                Some((lane, id)) = dispatcher.workers.next(), if !dispatcher.workers.is_empty() => {
                    last_activity = TokioInstant::now();
                    dispatcher.finished(lane, id);
                }
            }
        }
    };
    if exit == Exit::ConnectionLimit {
        crate::usage::mark_client_socket_limit();
    }
    // Dropping the writer wakes every pending acknowledgement. Let each
    // owner record cancellation and release its lease before closing.
    let _ = cancel.send(true);
    dispatcher.pending = Pending::default();
    while !dispatcher.workers.is_empty() {
        tokio::select! {
            _ = dispatcher.workers.next() => {}
            _ = activities.recv() => {}
        }
    }
    if writing {
        // A partial write cannot be resumed to send an error or close frame.
        Exit::Stopped
    } else {
        exit
    }
}
