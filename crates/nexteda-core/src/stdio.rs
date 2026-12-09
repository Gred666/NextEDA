use nexteda_protocol::{
    ApprovalReply, CurrentProject, DesktopResult, Empty, ErrorId, Failure, Id, Initialize, JsonRpc,
    Object, ProjectBinding, ProjectRef, Reply, RpcError, Success, ThreadStarted, UnavailableReason,
    UnavailableReport, VerificationReportResult, error_code,
};
use serde::{Deserialize, de::DeserializeOwned};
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
            serde_json::to_writer(&mut output, &reply)?;
            output.write_all(b"\n")?;
            output.flush()?;
        }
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
