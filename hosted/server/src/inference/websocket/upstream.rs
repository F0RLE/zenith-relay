use super::{Continuation, EventTag, HostedTextRequest, Key, Transport, is_ascii_token};
use ring::hmac;
use serde_json::Value;
use uuid::Uuid;
use zenith_relay_core::gateway::hosted::{
    HostedResponsesConnection, HostedResponsesPrefix, HostedResponsesReplay,
};

#[derive(Default)]
pub(super) struct NativeHistory(Option<Completed>);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ReplayMode {
    Off,
    Seed,
    Infer,
}

struct Completed {
    id: String,
    model: String,
    lane: Option<String>,
    request: Uuid,
    turn: NativeTurn,
    prefix: Option<HostedResponsesPrefix>,
}

pub(super) struct NativeTurn {
    connection: HostedResponsesConnection,
    parent: Option<Uuid>,
    stable: hmac::Tag,
    namespace: hmac::Tag,
    features: i16,
    replay: Option<HostedResponsesReplay>,
    auto_history: bool,
}

impl NativeHistory {
    pub(super) fn has_parent(&self) -> bool {
        self.0.is_some()
    }

    pub(super) async fn wait_for_end(&self) {
        match &self.0 {
            Some(saved) => saved.turn.connection.wait_for_end().await,
            None => std::future::pending().await,
        }
    }

    pub(super) fn prepare(
        &self,
        key: &Key,
        lane: Option<&str>,
        text: &mut HostedTextRequest,
        parent: Option<&str>,
        mode: ReplayMode,
    ) -> Result<NativeTurn, hmac::Tag> {
        let auto_history = mode == ReplayMode::Infer;
        let mut mac = hmac::Context::with_key(&key.mac);
        mac.update(if auto_history {
            b"native-responses-websocket-append-only-v1\0"
        } else {
            b"native-responses-websocket-v1\0"
        });
        mac.update(lane.unwrap_or_default().as_bytes());
        mac.update(b"\0");
        // Repeats bind the original frame, independent of the current checkpoint.
        mac.update(text.body());
        let stable = mac.sign();
        let saved = self
            .0
            .as_ref()
            .filter(|saved| saved.model == text.model && saved.lane.as_deref() == lane);
        let candidate = saved
            .filter(|_| auto_history)
            .and_then(|saved| Some((saved.prefix.as_ref()?, saved.id.as_str())));
        let (replay, inferred) = if mode != ReplayMode::Off && parent.is_none() {
            match text.websocket_replay(&key.mac, candidate) {
                Some((replay, true)) => (Some(replay), candidate.map(|(_, id)| id)),
                Some((replay, false)) => (Some(replay), None),
                None => (None, None),
            }
        } else {
            (None, None)
        };
        let (mut features, namespace) = text.websocket_terms(&key.mac).ok_or(stable)?;
        let (connection, parent) = if let Some(id) = parent.or(inferred) {
            let saved = saved
                .filter(|saved| {
                    saved.id == id && saved.turn.namespace.as_ref() == namespace.as_ref()
                })
                .ok_or(stable)?;
            // The upstream may reuse earlier tools and reasoning state.
            features |= saved.turn.features & 6;
            (saved.turn.connection.clone(), Some(saved.request))
        } else {
            (HostedResponsesConnection::default(), None)
        };
        Ok(NativeTurn {
            connection,
            parent,
            stable,
            namespace,
            features,
            replay,
            auto_history,
        })
    }

    pub(super) fn record(
        &mut self,
        key: &Key,
        tag: &EventTag<'_>,
        model: &str,
        response: &Value,
        mut turn: NativeTurn,
    ) {
        if let Some((id, request)) = response["id"]
            .as_str()
            .filter(|id| is_ascii_token(id, 256))
            .zip(tag.request)
        {
            let prefix = turn
                .replay
                .take()
                .and_then(|replay| replay.complete(&key.mac, response));
            self.0 = Some(Completed {
                id: id.to_owned(),
                model: model.to_owned(),
                lane: tag.lane.map(str::to_owned),
                request,
                turn,
                prefix,
            });
        }
    }
}

impl NativeTurn {
    pub(super) fn transport(&self) -> Transport<'_> {
        Transport::WebSocket {
            continuation: self.parent.map(|parent| Continuation {
                parent,
                stable: self.stable,
            }),
            connection: &self.connection,
            stable: self.stable,
            features: self.features,
            auto_history: self.auto_history,
        }
    }
}
