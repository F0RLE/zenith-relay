INSERT INTO relay_hosted.request_diagnostic_kinds VALUES
    ('relay_continuation_unavailable','dispatch','relay','protocol','warning','diagnostics.geminiContinuationUnavailable','confirmed',false,NULL),
    ('upstream_previous_response_not_found','upstream_read','provider','protocol','warning','diagnostics.upstreamParentMissing','confirmed',true,'interrupted'),
    ('messages_overloaded','upstream_read','provider','unknown','warning','diagnostics.messagesOverloaded','confirmed',true,'interrupted');
