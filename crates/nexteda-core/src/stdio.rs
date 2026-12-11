use nexteda_protocol::{
    ApprovalReply, CurrentProject, DesktopResult, Empty, ErrorId, Failure, Id, Initialize, JsonRpc,
    Object, ProjectBinding, ProjectRef, Reply, RpcError, Success, ThreadStarted, UnavailableReason,
    UnavailableReport, VerificationReportResult, error_code,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, value::RawValue};
use std::io::{self, BufRead, Read, Write};

const MAX_LINE_BYTES: usize = 16 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request<'a> {
    #[serde(rename = "jsonrpc")]
    _jsonrpc: JsonRpc,
    id: Id,
    method: String,
    #[serde(borrow)]
    params: Option<&'a RawValue>,
}

#[derive(Default)]
struct Connection {
    initialized: bool,
    threads_started: u64,
}

pub fn serve(mut input: impl BufRead, mut output: impl Write) -> io::Result<()> {
    let mut connection = Connection::default();
    let mut line = Vec::new();
    let mut frame = OutputFrame::default();
    loop {
        line.clear();
        let read = (&mut input)
            .take(MAX_LINE_BYTES as u64 + 1)
            .read_until(b'\n', &mut line)?;
        if read == 0 {
            return Ok(());
        }
        let reply = if line.last() == Some(&b'\n') {
            connection.receive(&line)
        } else if read > MAX_LINE_BYTES {
            // Discard this frame without retaining its remaining bytes.
            input.skip_until(b'\n')?;
            Some(failure(
                ErrorId::Unknown(()),
                rpc_error(error_code::PARSE_ERROR, "JSON-RPC 单行超过 16 MiB"),
            ))
        } else {
            Some(failure(
                ErrorId::Unknown(()),
                rpc_error(error_code::PARSE_ERROR, "JSON-RPC 行缺少换行符"),
            ))
        };
        if let Some(reply) = reply {
            frame.send(reply, &mut output)?;
        }
    }
}

#[derive(Default)]
struct OutputFrame {
    bytes: Vec<u8>,
    overflow: bool,
}

impl Write for OutputFrame {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > MAX_LINE_BYTES - self.bytes.len() {
            self.overflow = true;
            return Err(io::Error::other("JSON-RPC 响应超过 16 MiB"));
        }
        self.bytes.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl OutputFrame {
    fn encode(&mut self, message: &impl Serialize) -> io::Result<bool> {
        self.bytes.clear();
        self.overflow = false;
        match serde_json::to_writer(&mut *self, message) {
            Ok(()) => Ok(true),
            Err(_) if self.overflow => Ok(false),
            Err(err) => Err(err.into()),
        }
    }

    fn send(&mut self, reply: Reply<DesktopResult>, output: &mut impl Write) -> io::Result<()> {
        // Buffer the complete frame: no prefix of a rejected response may reach the peer.
        if !self.encode(&reply)? {
            let id = match reply {
                Reply::Success(Object(success)) => ErrorId::Known(success.id),
                Reply::Error(Object(failure)) => failure.id,
            };
            let too_big = |id| {
                failure(
                    id,
                    rpc_error(error_code::EXECUTION_FAILED, "JSON-RPC 响应超过 16 MiB"),
                )
            };
            // A request can fit while echoing its ID in even this short failure does not.
            if !self.encode(&too_big(id))? && !self.encode(&too_big(ErrorId::Unknown(())))? {
                return Err(io::Error::other("JSON-RPC 超限错误本身无法分帧"));
            }
        }
        output.write_all(&self.bytes)?;
        output.write_all(b"\n")?;
        output.flush()
    }
}

impl Connection {
    fn receive(&mut self, line: &[u8]) -> Option<Reply<DesktopResult>> {
        let Request {
            id, method, params, ..
        } = match serde_json::from_slice(line) {
            Ok(request) => request,
            Err(_) => return reject_non_request(line),
        };
        Some(match self.dispatch(&method, params) {
            Ok(result) => Reply::Success(Object(Success {
                jsonrpc: JsonRpc::V2,
                id,
                result: Object(result),
            })),
            Err(error) => failure(ErrorId::Known(id), error),
        })
    }

    fn dispatch(
        &mut self,
        method: &str,
        params: Option<&RawValue>,
    ) -> Result<DesktopResult, RpcError> {
        if method == "initialize" {
            if self.initialized {
                return Err(rpc_error(error_code::STATE_CONFLICT, "核心已经完成握手"));
            }
            let init = decode_params::<Initialize>(params)?;
            let negotiated = init.negotiate()?;
            self.initialized = true;
            return Ok(DesktopResult::Initialized(negotiated));
        }

        if !self.initialized {
            return Err(rpc_error(error_code::STATE_CONFLICT, "核心尚未完成握手"));
        }
        match method {
            "thread/start" => {
                decode_params::<Empty>(params)?;
                let number = self.threads_started.checked_add(1).ok_or_else(|| {
                    rpc_error(error_code::INTERNAL_ERROR, "核心无法继续分配线程 ID")
                })?;
                let thread_id = Id::try_from(format!("th{number}"))
                    .map_err(|error| rpc_error(error_code::INTERNAL_ERROR, error))?;
                self.threads_started = number;
                Ok(DesktopResult::ThreadStarted(ThreadStarted { thread_id }))
            }
            "project/current" => {
                decode_params::<Empty>(params)?;
                Ok(DesktopResult::ProjectCurrent(CurrentProject {
                    project_id: ProjectBinding::Unbound(()),
                }))
            }
            "verification/report" => {
                decode_params::<ProjectRef>(params)?;
                Ok(DesktopResult::VerificationReport(
                    VerificationReportResult::Unavailable(Object(UnavailableReport {
                        reason: UnavailableReason::NoProject,
                        message: None,
                        epoch: None,
                    })),
                ))
            }
            _ => Err(rpc_error(error_code::METHOD_NOT_FOUND, "核心未实现此方法")),
        }
    }
}

fn reject_non_request(line: &[u8]) -> Option<Reply<DesktopResult>> {
    let Ok(frame) = serde_json::from_slice::<Value>(line) else {
        return Some(failure(
            ErrorId::Unknown(()),
            rpc_error(error_code::PARSE_ERROR, "无法解析 JSON"),
        ));
    };
    if frame.get("jsonrpc").and_then(Value::as_str) == Some("2.0")
        && frame.get("method").is_some_and(Value::is_string)
        && frame.get("id").is_none()
    {
        return None;
    }
    if serde_json::from_slice::<Reply<ApprovalReply>>(line).is_ok() {
        // Nothing is pending in this dispatcher, so late replies have no effect.
        return None;
    }
    let id = frame
        .get("id")
        .and_then(Value::as_str)
        .and_then(|id| Id::try_from(id.to_owned()).ok())
        .map_or(ErrorId::Unknown(()), ErrorId::Known);
    Some(failure(
        id,
        rpc_error(error_code::INVALID_REQUEST, "无效的 JSON-RPC 请求"),
    ))
}

fn decode_params<T: DeserializeOwned>(params: Option<&RawValue>) -> Result<T, RpcError> {
    params
        .and_then(|raw| serde_json::from_str::<Object<T>>(raw.get()).ok())
        .map(|Object(value)| value)
        .ok_or_else(|| rpc_error(error_code::INVALID_PARAMS, "JSON-RPC 参数不符合方法契约"))
}

fn failure(id: ErrorId, error: RpcError) -> Reply<DesktopResult> {
    Reply::Error(Object(Failure {
        jsonrpc: JsonRpc::V2,
        id,
        error: Object(error),
    }))
}

fn rpc_error(code: i32, message: &str) -> RpcError {
    RpcError {
        code,
        message: message.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn report_reply() -> Reply<DesktopResult> {
        serde_json::from_value(json!({
            "jsonrpc":"2.0", "id":"report", "result":{"status":"ready", "report":{
                "projectId":"p1", "snapshotHash":"s1", "revision":"1", "engineVersion":"0.1.0",
                "packs":{"fixture":"1"}, "derivers":{}, "standing":{"kind":"current"},
                "gate":{"verdict":"pass","unwaivedFailures":[],"gatingInsufficient":[],
                    "coverageGaps":[],"requiredPacksDisabled":[]},
                "findings":[{"id":"f1","ruleId":"1","ruleVersion":"1","packId":"fixture",
                    "severity":"info","state":"pass","reason":"","objects":[],
                    "ruleSources":[],"factSources":[],"blocksGate":false,"waivable":false}],
                "coverage":[]
            }}
        }))
        .unwrap()
    }

    #[test]
    fn limits_published_reports_by_encoded_bytes() {
        let mut frame = OutputFrame::default();
        let mut output = Vec::new();
        let mut reply = report_reply();
        let overhead = serde_json::to_vec(&reply).unwrap().len();
        let available = MAX_LINE_BYTES - overhead;
        let set_reason = |reply: &mut Reply<DesktopResult>, reason: String| {
            let Reply::Success(Object(Success {
                result:
                    Object(DesktopResult::VerificationReport(VerificationReportResult::Ready(Object(
                        published,
                    )))),
                ..
            })) = reply
            else {
                panic!("expected a published report");
            };
            published.report.0.findings[0].reason = reason;
        };
        let reason = "板".repeat(available / 3) + &"a".repeat(available % 3);
        set_reason(&mut reply, reason.clone());
        frame.send(reply, &mut output).unwrap();
        assert_eq!(output.len(), MAX_LINE_BYTES + 1);
        assert_eq!(output[MAX_LINE_BYTES], b'\n');

        output.clear();
        let mut reply = report_reply();
        set_reason(&mut reply, reason + "板");
        frame.send(reply, &mut output).unwrap();
        // Not a partial success followed by an error; the entire output is one short failure.
        assert!(output.len() < 256);
        let failure: Value = serde_json::from_slice(&output).unwrap();
        assert_eq!(failure["id"], "report");
        assert_eq!(failure["error"]["code"], error_code::EXECUTION_FAILED);
    }
}
