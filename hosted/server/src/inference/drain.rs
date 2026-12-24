use tokio::sync::watch;

/// Tracks active admissions and upgraded sockets independently of HTTP bodies.
#[derive(Clone, Default)]
pub struct TextDrain(watch::Sender<bool>);

impl TextDrain {
    pub fn begin(&self) {
        self.0.send_replace(true);
    }

    /// Wait after the HTTP listener has drained, so no new HTTP work can be tracked.
    pub async fn wait(&self) {
        self.0.closed().await;
    }

    pub(super) fn track(&self) -> watch::Receiver<bool> {
        self.0.subscribe()
    }

    pub(super) fn upgrade(&self) -> Option<watch::Receiver<bool>> {
        let receiver = self.track();
        let running = !*receiver.borrow();
        running.then_some(receiver)
    }
}
