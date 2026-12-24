use crate::error_codes;
use serde::{Deserialize, Serialize};

/// Usage scopes come from explicit task markers, not model names or prompts.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum UsageWorkload {
    Conversation,
    Memory,
    Background,
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) struct CodexUsageTask {
    pub(crate) origin: &'static str,
    pub(crate) recorded: &'static str,
    pub(crate) blocked: &'static str,
    pub(crate) workload: UsageWorkload,
}

macro_rules! codex_task {
    ($origin:literal, $workload:ident, $blocked:expr) => {
        CodexUsageTask {
            origin: $origin,
            recorded: concat!("codex_", $origin),
            blocked: $blocked,
            workload: UsageWorkload::$workload,
        }
    };
}

pub(crate) static ACTIVITY_SUMMARY: CodexUsageTask = codex_task!(
    "activity_summary",
    Background,
    error_codes::CODEX_BACKGROUND_BLOCKED_ACTIVITY_SUMMARY
);
pub(crate) static TASK_TITLE: CodexUsageTask = codex_task!(
    "task_title",
    Background,
    error_codes::CODEX_BACKGROUND_BLOCKED_TASK_TITLE
);
pub(crate) static MEMORY_EXTRACTION: CodexUsageTask = codex_task!(
    "memory_extraction",
    Memory,
    error_codes::CODEX_BACKGROUND_BLOCKED_MEMORY_EXTRACTION
);
pub(crate) static MEMORY_CONSOLIDATION: CodexUsageTask = codex_task!(
    "memory_consolidation",
    Memory,
    error_codes::CODEX_BACKGROUND_BLOCKED_MEMORY_CONSOLIDATION
);
pub(crate) static WAKE: CodexUsageTask =
    codex_task!("wake", Background, "codex_background_blocked_wake");

const TASKS: [&CodexUsageTask; 5] = [
    &ACTIVITY_SUMMARY,
    &TASK_TITLE,
    &MEMORY_EXTRACTION,
    &MEMORY_CONSOLIDATION,
    &WAKE,
];

impl UsageWorkload {
    /// Classify the runtime's pre-dispatch origin, before usage is finalized.
    pub fn from_request_origin(origin: Option<&str>) -> Self {
        TASKS
            .into_iter()
            .find(|task| Some(task.origin) == origin)
            .map_or(Self::Conversation, |task| task.workload)
    }
}

/// Both forms classify retained usage; blocked markers are still error codes.
pub fn codex_history_markers(
    workload: Option<UsageWorkload>,
) -> impl Iterator<Item = &'static str> {
    TASKS
        .into_iter()
        .filter(move |task| workload.is_none_or(|workload| task.workload == workload))
        .flat_map(|task| [task.recorded, task.blocked])
}

/// An exact, allowlisted origin for the marker on a successful observation.
pub fn observed_codex_task_origin(marker: &str) -> Option<&'static str> {
    TASKS
        .into_iter()
        .find(|task| task.recorded == marker)
        .map(|task| task.origin)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn task_markers_keep_workload_and_error_roles_distinct() {
        let markers = codex_history_markers(None).collect::<BTreeSet<_>>();
        assert_eq!(markers.len(), TASKS.len() * 2);
        for task in TASKS {
            assert_eq!(
                UsageWorkload::from_request_origin(Some(task.origin)),
                task.workload
            );
            assert!(
                codex_history_markers(Some(task.workload)).any(|marker| marker == task.blocked)
            );
            assert_eq!(observed_codex_task_origin(task.recorded), Some(task.origin));
            assert_eq!(observed_codex_task_origin(task.blocked), None);
        }
        assert_eq!(
            observed_codex_task_origin("codex_memory_extraction_extra"),
            None
        );
    }
}
