//! `plugins/ask.py::AskPlugin` in name only, as [`crate::cel`]: the question is
//! asked by its own effect (`electricity_vm::exec::tool`), which knows the step's
//! path and the answers of the run.

use crate::{CheckResult, ToolCall, ToolError, ToolPlugin, ToolResult};
use async_trait::async_trait;
use electricity_value::Value;

pub struct AskPlugin;

#[async_trait(?Send)]
impl ToolPlugin for AskPlugin {
    fn name(&self) -> &str {
        "ask"
    }

    async fn execute(&self, _params: Value, _call: &ToolCall<'_>) -> Result<ToolResult, ToolError> {
        Err(ToolError::message(
            "ask: the question is asked by its step.",
        ))
    }

    fn check(&self) -> CheckResult {
        CheckResult {
            ok: true,
            ..Default::default()
        }
    }
}
