use super::super::{
    attempt_error_response, dispatch::TextPreparation,
    rejection::adapter_error_response_for_origin, state::RetryState,
};
use super::{
    RequestCatalog,
    attachments::{AttachmentFailure, attach_input_images},
    discovery::{
        DiscoverySession, capture_prepared_context, execution::prepare_dispatch_with_catalog,
    },
};
use crate::runtime::{AuthorizationIncarnation, ExecutorRoute};
use crate::scheduler::rotation::SharedRequestBudget;
use crate::usage::ToolUseDiagnostics;
use crate::{AdapterError, ErrorOrigin, GatewayRuntime};
use axum::body::Body;
use axum::http::Response;
use serde_json::Value;

pub(in crate::gateway::execution) struct InitialDispatchContext<'a> {
    pub runtime: &'a GatewayRuntime,
    pub route: &'a ExecutorRoute,
    pub budget: &'a SharedRequestBudget,
    pub local_key_id: &'a str,
    pub tool_use: &'a mut ToolUseDiagnostics,
}

pub(in crate::gateway::execution) struct PreparedDispatch {
    pub body: Value,
    pub encoded: Vec<u8>,
    pub session: Option<DiscoverySession>,
    pub attachment_owner: Option<AuthorizationIncarnation>,
}

pub(in crate::gateway::execution) enum PreparationFailure {
    Catalog(AdapterError),
    Attachment(AttachmentFailure),
}

impl PreparationFailure {
    pub(in crate::gateway::execution) fn respond_or_retry(
        self,
        retry: &mut RetryState,
        origin: ErrorOrigin,
        request_id: &str,
    ) -> Option<Response<Body>> {
        match self {
            Self::Catalog(error) => Some(adapter_error_response_for_origin(
                error,
                origin,
                Some(request_id),
            )),
            Self::Attachment(AttachmentFailure::Reject(failure)) => {
                Some(attempt_error_response(*failure, None, origin, request_id))
            }
            Self::Attachment(AttachmentFailure::Retry(failure)) => {
                retry.last_failure = Some(*failure);
                retry.last_failure_origin = origin;
                None
            }
        }
    }
}

pub(in crate::gateway::execution) async fn prepare_initial_dispatch(
    original: (&Value, RequestCatalog),
    upstream: Value,
    ctx: InitialDispatchContext<'_>,
    preparation: &mut TextPreparation<'_>,
) -> Result<PreparedDispatch, PreparationFailure> {
    let (request, catalog) = original;
    let (mut body, session) = prepare_dispatch_with_catalog(
        (request, catalog),
        upstream,
        ctx.budget,
        ctx.tool_use,
        ctx.runtime,
        ctx.local_key_id,
        ctx.route.client_context_id.as_deref(),
    )
    .map_err(PreparationFailure::Catalog)?;
    preparation.finish_catalog();

    let attachments_started = preparation.start_phase();
    preparation.diagnostics.attachments = attachments_started.map(|_| Default::default());
    let attachment_owner = attach_input_images(
        ctx.runtime,
        &ctx.route.candidate_id,
        &ctx.route.upstream_url,
        &ctx.route.upstream_headers,
        &mut body,
        preparation.diagnostics.attachments.as_mut(),
    )
    .await
    .map_err(PreparationFailure::Attachment)?;
    preparation.diagnostics.attachments_ms =
        attachments_started.map(|start| start.elapsed().as_millis() as u64);

    let encoded = preparation.encode_body(&body, |body| {
        capture_prepared_context(request, body, ctx.tool_use);
    });
    Ok(PreparedDispatch {
        body,
        encoded,
        session,
        attachment_owner,
    })
}
