use super::super::{Message, TokioInstant};
use futures_util::Sink;
use std::pin::Pin;
use std::task::{Context, Poll};
use tokio::sync::{mpsc, oneshot, watch};

pub(super) struct Output {
    message: Message,
    acknowledged: oneshot::Sender<Result<(), ()>>,
}

pub(super) async fn write_outputs(
    writer: &mut (impl Sink<Message> + Unpin),
    mut outputs: mpsc::Receiver<Output>,
    mut local: mpsc::Receiver<Message>,
    writing: &mut bool,
) {
    loop {
        let (message, acknowledgment) = tokio::select! {
            Some(output) = outputs.recv() => (output.message, Some(output.acknowledged)),
            Some(message) = local.recv() => (message, None),
            else => return,
        };
        if acknowledgment.as_ref().is_some_and(|ack| ack.is_closed()) {
            continue;
        }
        *writing = true;
        let result = if let Some(mut ack) = acknowledgment {
            let result = tokio::select! {
                // If the lane abandons a write that may have started, retire
                // the socket rather than continuing on a partial frame.
                _ = ack.closed() => return,
                result = super::send_message(writer, message) => result,
            };
            let _ = ack.send(result);
            result
        } else {
            super::send_message(writer, message).await
        };
        *writing = false;
        if result.is_err() {
            return;
        }
    }
}

pub(super) struct Inputs {
    pub(super) requests: mpsc::Sender<(Message, TokioInstant)>,
    pub(super) controls: mpsc::Sender<Message>,
}

pub(super) enum Activity {
    Ready(u64),
    Prepared,
}

pub(in crate::gateway::websocket) struct LaneSocket {
    worker: u64,
    requests: mpsc::Receiver<(Message, TokioInstant)>,
    controls: mpsc::Receiver<Message>,
    ready: mpsc::Sender<Activity>,
    cancelled: watch::Receiver<bool>,
    active: bool,
    output: Pin<Box<dyn Sink<Message, Error = axum::Error> + Send>>,
}

fn closed() -> axum::Error {
    axum::Error::new(std::io::Error::from(std::io::ErrorKind::BrokenPipe))
}

impl LaneSocket {
    pub(super) fn new(
        worker: u64,
        output: mpsc::Sender<Output>,
        ready: mpsc::Sender<Activity>,
        cancelled: watch::Receiver<bool>,
    ) -> (Self, Inputs) {
        let (requests, requests_rx) = mpsc::channel(1);
        let (controls, controls_rx) = mpsc::channel(8);
        let output = futures_util::sink::unfold(output, |output, message| async move {
            // Control frames on a virtual lane never control the physical socket.
            if matches!(
                message,
                Message::Close(_) | Message::Ping(_) | Message::Pong(_)
            ) {
                return Ok(output);
            }
            let (acknowledged, acknowledgment) = oneshot::channel();
            output
                .send(Output {
                    message,
                    acknowledged,
                })
                .await
                .map_err(|_| closed())?;
            acknowledgment
                .await
                .map_err(|_| closed())?
                .map_err(|()| closed())?;
            Ok::<_, axum::Error>(output)
        });
        (
            Self {
                worker,
                requests: requests_rx,
                controls: controls_rx,
                ready,
                cancelled,
                active: false,
                output: Box::pin(output),
            },
            Inputs { requests, controls },
        )
    }

    pub(in crate::gateway::websocket) async fn recv(
        &mut self,
    ) -> Option<Result<(Message, TokioInstant), axum::Error>> {
        if self.active {
            self.active = false;
            self.ready.send(Activity::Ready(self.worker)).await.ok()?;
        }
        if *self.cancelled.borrow() {
            return None;
        }
        tokio::select! {
            biased;
            _ = self.cancelled.changed() => None,
            message = self.requests.recv() => {
                self.active = message.is_some();
                message.map(Ok)
            }
            message = self.controls.recv() => message.map(|m| Ok((m, TokioInstant::now()))),
        }
    }

    pub(in crate::gateway::websocket) async fn note_prepared(&mut self) -> Result<(), ()> {
        self.ready.send(Activity::Prepared).await.map_err(|_| ())
    }

    pub(in crate::gateway::websocket) async fn recv_live(
        &mut self,
    ) -> Option<Result<Message, axum::Error>> {
        if *self.cancelled.borrow() {
            return None;
        }
        tokio::select! {
            biased;
            _ = self.cancelled.changed() => None,
            message = self.controls.recv() => message.map(Ok),
        }
    }
}

impl Sink<Message> for LaneSocket {
    type Error = axum::Error;

    fn poll_ready(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.output.as_mut().poll_ready(cx)
    }

    fn start_send(mut self: Pin<&mut Self>, message: Message) -> Result<(), Self::Error> {
        self.output.as_mut().start_send(message)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.output.as_mut().poll_flush(cx)
    }

    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.output.as_mut().poll_close(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::{poll, sink};
    use std::sync::Arc;
    use tokio::sync::Notify;

    #[tokio::test]
    async fn writer_skips_abandoned_frames_and_acknowledges_only_after_flush() {
        let gate = Arc::new(Notify::new());
        let (started, mut frames) = mpsc::unbounded_channel();
        let mut writer = Box::pin(sink::unfold(gate.clone(), move |gate, message| {
            let started = started.clone();
            async move {
                started.send(message).unwrap();
                gate.notified().await;
                Ok::<_, axum::Error>(gate)
            }
        }));
        let (outputs, pending) = mpsc::channel(2);
        let (local, immediate) = mpsc::channel(1);
        let (abandoned, dropped) = oneshot::channel();
        drop(dropped);
        let (acknowledged, mut acknowledgment) = oneshot::channel();
        for (text, acknowledged) in [("abandoned", abandoned), ("terminal", acknowledged)] {
            assert!(
                outputs
                    .try_send(Output {
                        message: Message::Text(text.into()),
                        acknowledged,
                    })
                    .is_ok()
            );
        }
        let mut writing = false;
        let mut pump = Box::pin(write_outputs(&mut writer, pending, immediate, &mut writing));
        assert!(poll!(&mut pump).is_pending());
        assert_eq!(frames.try_recv().unwrap(), Message::Text("terminal".into()));
        assert_eq!(
            acknowledgment.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        );
        local.try_send(Message::Ping(Default::default())).unwrap();
        assert!(poll!(&mut pump).is_pending());
        assert!(frames.try_recv().is_err());

        gate.notify_one();
        assert!(poll!(&mut pump).is_pending());
        assert_eq!(acknowledgment.try_recv(), Ok(Ok(())));
        assert_eq!(
            frames.try_recv().unwrap(),
            Message::Ping(Default::default())
        );
    }
}
