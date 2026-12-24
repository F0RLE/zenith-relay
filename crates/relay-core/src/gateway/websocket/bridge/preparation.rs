use super::super::*;
use super::LiveBridge;
use super::connection::finish_connection_failure;
use super::terminal::finish_incomplete;

pub(super) struct PendingPreparation {
    pub(super) request_id: Option<String>,
    pub(super) stream_id: Option<String>,
    lease: Option<CandidateLease>,
}

pub(super) enum Preparation<T> {
    Ready(T),
    RetryFirst,
    Rotating,
    Closed,
}

enum Progress<T> {
    Ready(T),
    RetryFirst,
    Rotating,
    ClientClosed(Option<Message>),
    UpstreamEnded,
}

impl LiveBridge<'_> {
    pub(super) async fn while_preparing<F: Future>(
        &mut self,
        request_id: Option<&str>,
        stream_id: Option<&str>,
        reservation: &mut Option<CandidateLease>,
        work: F,
    ) -> Preparation<F::Output> {
        debug_assert!(self.bridge_state.pending_preparation.is_none());
        let can_yield_to_retry = reservation.is_none();
        // Settlement must release the reservation before writing any close
        // or error frames, even if the peer is no longer reading.
        self.bridge_state.pending_preparation = Some(PendingPreparation {
            request_id: request_id.map(str::to_owned),
            stream_id: stream_id.map(str::to_owned),
            lease: reservation.take(),
        });
        match self.poll_preparation(work, can_yield_to_retry).await {
            Ok(Progress::Rotating) => {
                self.bridge_state.pending_preparation.take();
                self.bridge_state.park_current_request();
                Preparation::Rotating
            }
            Ok(Progress::Ready(value)) => {
                self.bridge_state.park_current_request();
                let pending = self
                    .bridge_state
                    .pending_preparation
                    .take()
                    .expect("live preparation owner");
                *reservation = pending.lease;
                Preparation::Ready(value)
            }
            Ok(Progress::RetryFirst) => {
                self.bridge_state.pending_preparation.take();
                self.bridge_state.park_current_request();
                Preparation::RetryFirst
            }
            Ok(Progress::ClientClosed(close)) => {
                finish_incomplete(
                    self.runtime,
                    self.bridge_state,
                    error_codes::CLIENT_CANCELLED,
                );
                if let Some(close) = close {
                    let _ = super::super::io::send_close_message(self.downstream, close).await;
                }
                Preparation::Closed
            }
            Ok(Progress::UpstreamEnded) => {
                finish_incomplete(
                    self.runtime,
                    self.bridge_state,
                    error_codes::UPSTREAM_WEBSOCKET,
                );
                Preparation::Closed
            }
            Err(failure) => {
                finish_connection_failure(
                    self.downstream,
                    self.runtime,
                    self.bridge_state,
                    &failure,
                )
                .await;
                Preparation::Closed
            }
        }
    }

    async fn poll_preparation<F: Future>(
        &mut self,
        work: F,
        can_yield_to_retry: bool,
    ) -> Result<Progress<F::Output>, GatewayFailure> {
        tokio::pin!(work);
        let mut heartbeat = interval_at(
            TokioInstant::now() + WEBSOCKET_HEARTBEAT_INTERVAL,
            WEBSOCKET_HEARTBEAT_INTERVAL,
        );
        heartbeat.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            if self.downstream.stop_admission() {
                return Ok(Progress::Rotating);
            }
            // A safe retry may need a socket replacement before this waiter
            // can run. Drop the capacity future rather than waiting on it.
            if can_yield_to_retry && !self.bridge_state.pending_retries.is_empty() {
                return Ok(Progress::RetryFirst);
            }
            tokio::select! {
                () = wait_for_rotation(self.downstream.rotate_at) => continue,
                value = &mut work => {
                    if self.downstream.stop_admission() {
                        return Ok(Progress::Rotating);
                    }
                    return Ok(Progress::Ready(value));
                }
                message = self.upstream.next() => {
                    if !super::upstream_item::handle_upstream_item(
                        self.downstream, self.upstream, self.runtime, self.key,
                        self.headers, self.bridge_state, message,
                    ).await {
                        return Ok(Progress::UpstreamEnded);
                    }
                }
                message = self.downstream.recv_live() => {
                    match message {
                        Some(Ok(message @ (Message::Text(_) | Message::Binary(_)))) => {
                            if !self.downstream.defer_request(&message).await? {
                                let bytes = match &message {
                                    Message::Text(text) => text.as_bytes(),
                                    Message::Binary(bytes) => bytes.as_ref(),
                                    _ => unreachable!("matched a data frame"),
                                };
                                super::super::failure::send_request_error(
                                    self.downstream,
                                    &GatewayFailure::invalid_request("only response.create messages are supported"),
                                    None,
                                    ClientRequest::error_stream_id(bytes).as_deref(),
                                ).await.map_err(|_| GatewayFailure::client_closed())?;
                            }
                        }
                        Some(Ok(Message::Ping(bytes))) => {
                            self.send_preparation_control(UpstreamMessage::Ping(bytes)).await?;
                        }
                        Some(Ok(Message::Pong(bytes))) => {
                            self.send_preparation_control(UpstreamMessage::Pong(bytes)).await?;
                        }
                        Some(Ok(Message::Close(frame))) => {
                            return Ok(Progress::ClientClosed(Some(Message::Close(frame))));
                        }
                        _ => return Ok(Progress::ClientClosed(None)),
                    }
                }
                _ = heartbeat.tick() => {
                    if send_message(self.downstream, Message::Ping(Default::default())).await.is_err() {
                        return Ok(Progress::ClientClosed(None));
                    }
                    self.send_preparation_control(UpstreamMessage::Ping(Default::default())).await?;
                }
            }
        }
    }

    async fn send_preparation_control(
        &mut self,
        message: UpstreamMessage,
    ) -> Result<(), GatewayFailure> {
        send_message(self.upstream, message)
            .await
            .map_err(|_| GatewayFailure::transport(self.bridge_state.upstream_origin))
    }
}
