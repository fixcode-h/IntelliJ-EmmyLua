//! IntelliJ-EmmyLua: `emmy.ping`, the IDE's check that the server still
//! answers (when the IDE window comes back to the front).
//!
//! Without arguments the main loop answers it at once, before any queue and
//! without the analysis lock, also while the workspace loads: an answer means
//! the process and its main loop are alive. With `{"analysis": true}` it runs
//! as an ordinary request that takes the analysis read lock, so an answer also
//! means the analysis is not stuck.

use lsp_server::{Request, Response};
use serde_json::{Value, json};

use crate::context::{RequestOutcome, ServerContextSnapshot};

pub const PING_COMMAND: &str = "emmy.ping";

const EXECUTE_COMMAND: &str = "workspace/executeCommand";

/// Whether the arguments ask for the analysis level (`[{"analysis": true}]`).
pub fn wants_analysis(args: &[Value]) -> bool {
    args.first()
        .and_then(|arg| arg.get("analysis"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

/// The main loop's answer to a plain `emmy.ping`; `None` for every other
/// request, which goes its usual way.
pub fn main_loop_ping(req: &Request, loading: bool) -> Option<Response> {
    if req.method != EXECUTE_COMMAND {
        return None;
    }
    if req.params.get("command").and_then(Value::as_str) != Some(PING_COMMAND) {
        return None;
    }
    let args = req
        .params
        .get("arguments")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    if wants_analysis(args) {
        return None;
    }
    Some(Response::new_ok(
        req.id.clone(),
        json!({ "alive": true, "loading": loading }),
    ))
}

/// `emmy.ping` with `{"analysis": true}`: answers once the analysis read
/// lock is free.
pub async fn analysis_ping(context: &ServerContextSnapshot) -> RequestOutcome<Value> {
    context
        .analysis()
        .query_blocking(|_| Some(json!({ "alive": true, "analysis": true })))
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(params: Value) -> Request {
        Request::new(1.into(), EXECUTE_COMMAND.to_string(), params)
    }

    #[test]
    fn main_loop_answers_plain_ping() {
        let req = request(json!({ "command": PING_COMMAND, "arguments": [] }));
        let response = main_loop_ping(&req, true).expect("answered");
        assert_eq!(
            response.response_result.ok(),
            Some(json!({ "alive": true, "loading": true }))
        );
        let req = request(json!({ "command": PING_COMMAND }));
        assert!(main_loop_ping(&req, false).is_some());
    }

    #[test]
    fn analysis_ping_and_other_requests_pass_through() {
        let req = request(json!({ "command": PING_COMMAND, "arguments": [{ "analysis": true }] }));
        assert!(main_loop_ping(&req, false).is_none());
        let req = request(json!({ "command": "emmy.memoryUsage", "arguments": [] }));
        assert!(main_loop_ping(&req, false).is_none());
        let req = Request::new(1.into(), "textDocument/hover".to_string(), json!({}));
        assert!(main_loop_ping(&req, false).is_none());
    }
}
