-- Keep existing receipts and verified supply. No new browser checks can be
-- approved or claimed; catalog leases and operator qualification stay separate.
DROP FUNCTION relay_hosted.approve_web_model_check(text, bytea, uuid, uuid, bigint, jsonb);
DROP FUNCTION relay_hosted.owner_web_model_check(text, bytea, uuid, uuid);
DROP FUNCTION relay_hosted.take_web_model_check(text);
DROP FUNCTION relay_hosted.step_web_model_check(text, jsonb, text);
DROP FUNCTION relay_hosted.finish_web_model_check(text, uuid);
DROP FUNCTION relay_hosted.record_web_source_catalog(text, jsonb, text[]);
