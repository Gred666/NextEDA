"""v1 sidecar side of the NextEDA stdio JSON-RPC contract.

The contract is defined in docs/协议.md and generated from crates/nexteda-protocol
into sidecar/schema/protocol.json (never hand-edited). The core is the requester on
this connection: it sends ``initialize`` and then ``ping``; the sidecar only replies.
"""

from __future__ import annotations

import json
import re
from dataclasses import dataclass
from typing import Any

from . import SUPPORTED_PROTOCOL_VERSIONS

# JSON-RPC 2.0 errors
PARSE_ERROR = -32700
INVALID_REQUEST = -32600
METHOD_NOT_FOUND = -32601
INVALID_PARAMS = -32602
INTERNAL_ERROR = -32603
# v1 application errors
NO_COMMON_VERSION = 1001
STATE_CONFLICT = 1002

_ENVELOPE_KEYS = frozenset({"jsonrpc", "id", "method", "params"})
_U32_MAX = 2**32 - 1


@dataclass(slots=True)
class RpcError(Exception):
    """v1 error object: only ``code`` and ``message`` (no ``data``)."""

    code: int
    message: str

    def to_dict(self) -> dict[str, Any]:
        return {"code": int(self.code), "message": self.message}


@dataclass(slots=True)
class Request:
    """A request whose envelope matched the v1 contract."""

    request_id: str
    method: str
    params: Any
    has_params: bool


@dataclass(slots=True)
class Notification:
    """A message without ``id``; JSON-RPC forbids replying to it."""

    method: str


class InvalidMessage(Exception):
    """An inbound line that must be answered with an error.

    ``request_id`` is the request's ID when it could be identified, otherwise ``None``
    (sent as ``"id": null``).
    """

    def __init__(self, request_id: str | None, error: RpcError) -> None:
        super().__init__(error.message)
        self.request_id = request_id
        self.error = error


class _DuplicateKey(ValueError):
    """Raised by the object hook; carries no key text, which may be unencodable."""


class _NonJsonConstant(ValueError):
    """``NaN``/``Infinity``: accepted by Python's decoder, rejected by JSON and the core."""


def _no_duplicate_keys(pairs: list[tuple[str, Any]]) -> dict[str, Any]:
    obj: dict[str, Any] = {}
    for key, value in pairs:
        if key in obj:
            raise _DuplicateKey
        obj[key] = value
    return obj


def _reject_constant(_name: str) -> Any:
    raise _NonJsonConstant


# JSON escapes such as "\ud800" decode to a lone surrogate, which has no UTF-8 encoding:
# echoing it (an ID, a method or field name in an error) would crash our own output.
_LONE_SURROGATE = re.compile("[\ud800-\udfff]")


def _has_lone_surrogate(value: Any) -> bool:
    # Iterative: the decoder allows nesting deep enough to exhaust the recursion limit here.
    pending = [value]
    while pending:
        item = pending.pop()
        if type(item) is str:
            if not item.isascii() and _LONE_SURROGATE.search(item):
                return True
        elif type(item) is list:
            pending.extend(item)
        elif type(item) is dict:
            pending.extend(item.keys())
            pending.extend(item.values())
    return False


def _is_id(value: Any) -> bool:
    return type(value) is str and value != ""


def parse_line(raw_line: bytes) -> Request | Notification:
    """Decode one line and check the v1 request envelope."""
    try:
        text = raw_line.decode("utf-8")
    except UnicodeDecodeError as exc:
        raise InvalidMessage(None, RpcError(PARSE_ERROR, f"无法解析 JSON：{exc}")) from exc
    try:
        payload = json.loads(
            text, object_pairs_hook=_no_duplicate_keys, parse_constant=_reject_constant
        )
    except json.JSONDecodeError as exc:
        raise InvalidMessage(None, RpcError(PARSE_ERROR, f"无法解析 JSON：{exc}")) from exc
    except _DuplicateKey as exc:
        raise InvalidMessage(None, RpcError(INVALID_REQUEST, "JSON 对象包含重复键")) from exc
    except _NonJsonConstant as exc:
        raise InvalidMessage(
            None, RpcError(PARSE_ERROR, "无法解析 JSON：不允许 NaN、Infinity")
        ) from exc
    except RecursionError as exc:
        raise InvalidMessage(None, RpcError(PARSE_ERROR, "无法解析 JSON：嵌套过深")) from exc
    except ValueError as exc:
        # Remaining ValueError: an integer literal over Python's digit limit.
        raise InvalidMessage(None, RpcError(PARSE_ERROR, "无法解析 JSON：数值过长")) from exc
    if _has_lone_surrogate(payload):
        raise InvalidMessage(
            None, RpcError(PARSE_ERROR, "无法解析 JSON：字符串含孤立的 UTF-16 代理码位")
        )

    if type(payload) is not dict:
        raise InvalidMessage(None, RpcError(INVALID_REQUEST, "每行必须是一个 JSON 对象"))

    raw_id = payload.get("id")
    known_id = raw_id if _is_id(raw_id) else None

    def invalid(message: str) -> InvalidMessage:
        return InvalidMessage(known_id, RpcError(INVALID_REQUEST, message))

    unknown = sorted(set(payload) - _ENVELOPE_KEYS)
    if unknown:
        raise invalid(f"请求包含未定义的字段：{', '.join(unknown)}")
    if type(payload.get("jsonrpc")) is not str or payload.get("jsonrpc") != "2.0":
        raise invalid('jsonrpc 必须是字符串 "2.0"')
    method = payload.get("method")
    if type(method) is not str or not method:
        raise invalid("method 必须是非空字符串")
    if "id" not in payload:
        return Notification(method)
    if known_id is None:
        raise invalid("id 必须是非空字符串")
    return Request(known_id, method, payload.get("params"), "params" in payload)


def _require_object(request: Request) -> dict[str, Any]:
    if not request.has_params or type(request.params) is not dict:
        raise RpcError(INVALID_PARAMS, f"{request.method} 的 params 必须是 JSON 对象")
    return request.params


def _is_version(value: Any) -> bool:
    # bool is an int subclass and floats such as 1.0 are rejected by the Rust core.
    return type(value) is int and 1 <= value <= _U32_MAX


class SidecarSession:
    """Per-connection state: the handshake must succeed before any business request."""

    def __init__(self) -> None:
        self.version: int | None = None

    def dispatch(self, request: Request) -> dict[str, Any]:
        if request.method == "initialize":
            return self._initialize(_require_object(request))
        if request.method == "ping":
            return self._ping(_require_object(request))
        raise RpcError(METHOD_NOT_FOUND, f"未知方法：{request.method}")

    def _initialize(self, params: dict[str, Any]) -> dict[str, Any]:
        if self.version is not None:
            raise RpcError(STATE_CONFLICT, "已完成握手，不能重复 initialize")
        unknown = sorted(set(params) - {"supportedVersions"})
        if unknown:
            raise RpcError(INVALID_PARAMS, f"initialize 包含未定义的参数：{', '.join(unknown)}")
        if "supportedVersions" not in params:
            raise RpcError(INVALID_PARAMS, "initialize 缺少 supportedVersions")
        offered = params["supportedVersions"]
        if type(offered) is not list or not all(_is_version(v) for v in offered):
            raise RpcError(INVALID_PARAMS, "supportedVersions 必须是正整数数组")
        common = SUPPORTED_PROTOCOL_VERSIONS.intersection(offered)
        if not common:
            supported = "、".join(f"v{v}" for v in sorted(SUPPORTED_PROTOCOL_VERSIONS))
            raise RpcError(NO_COMMON_VERSION, f"没有共同的协议版本，侧车支持 {supported}")
        self.version = int(max(common))
        return {"version": self.version}

    def _ping(self, params: dict[str, Any]) -> dict[str, Any]:
        if self.version is None:
            raise RpcError(STATE_CONFLICT, "尚未完成握手，先发 initialize")
        if params:
            raise RpcError(INVALID_PARAMS, "ping 的 params 必须是空对象")
        return {}


def success(request_id: str, result: dict[str, Any]) -> dict[str, Any]:
    return {"jsonrpc": "2.0", "id": request_id, "result": result}


def failure(request_id: str | None, error: RpcError) -> dict[str, Any]:
    return {"jsonrpc": "2.0", "id": request_id, "error": error.to_dict()}
