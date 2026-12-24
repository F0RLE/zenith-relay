-- Settlement can set execution before closing the accounting hold. Match the
-- same occupied -> free transition used by text_workspace_dispatch_full.
CREATE OR REPLACE TRIGGER notify_text_capacity
    AFTER UPDATE OF execution,closed_at ON relay_hosted.text_requests
    FOR EACH ROW WHEN (OLD.closed_at IS NULL AND OLD.execution IN ('dispatched','uncertain')
        AND (NEW.closed_at IS NOT NULL OR NEW.execution NOT IN ('dispatched','uncertain')))
    EXECUTE FUNCTION relay_hosted.notify_text_capacity();
