"""Draft JSON-RPC 2.0 protocol handling for the Resonance Python sidecar.

Note: Once crates/resonance-protocol (#3) generates sidecar/schema/, this module
will be aligned to and validated against the generated JSON Schema. Do not hand-edit
files under sidecar/schema/.
"""

from __future__ import annotations

import json
from dataclasses import dataclass
from typing import Any

from . import API_STABILITY, SERVER_NAME, SUPPORTED_PROTOCOL_VERSIONS, __version__

PARSE_ERROR = -32700
INVALID_REQUEST = -32600
METHOD_NOT_FOUND = -32601
INVALID_PARAMS = -32602
INTERNAL_ERROR = -32603
UNSUPPORTED_PROTOCOL = -32001
NOT_INITIALIZED = -32002

_ENVELOPE_KEYS = frozenset({"jsonrpc", "id", "method", "params"})
_INIT_KEYS = frozenset({"protocol_version", "client_name", "client_version"})
_PING_KEYS = frozenset({"nonce"})

JsonId = str | int | None


@dataclass(slots=True)
class RpcError(Exception):
    """Structured JSON-RPC 2.0 error."""

    code: int
    message: str
    data: Any = None

    def to_dict(self) -> dict[str, Any]:
        payload: dict[str, Any] = {"code": self.code, "message": self.message}
        if self.data is not None:
            payload["data"] = self.data
        return payload


@dataclass(slots=True)
class RpcRequest:
    """Validated JSON-RPC 2.0 request or notification."""

    has_id: bool
    request_id: JsonId
    method: str
    params: Any


def _is_valid_id(value: Any) -> bool:
    return (
        value is None
        or isinstance(value, str)
        or (isinstance(value, int) and not isinstance(value, bool))
    )


def parse_request(raw_line: bytes) -> RpcRequest:
    """Decode and strictly validate one UTF-8 JSON-RPC 2.0 line."""
    try:
        text = raw_line.decode("utf-8")
        payload = json.loads(text)
    except (UnicodeDecodeError, json.JSONDecodeError) as exc:
        raise RpcError(PARSE_ERROR, "Parse error", {"detail": str(exc)}) from exc

    if not isinstance(payload, dict):
        raise RpcError(INVALID_REQUEST, "JSON-RPC request must be an object")

    unknown = set(payload) - _ENVELOPE_KEYS
    if unknown:
        raise RpcError(
            INVALID_REQUEST,
            "Unexpected top-level field(s) in JSON-RPC request",
            {"unexpected": sorted(unknown)},
        )

    if payload.get("jsonrpc") != "2.0":
        raise RpcError(INVALID_REQUEST, "Missing or unsupported jsonrpc version; expected '2.0'")

    has_id = "id" in payload
    request_id = payload.get("id")
    if has_id and not _is_valid_id(request_id):
        raise RpcError(INVALID_REQUEST, "Field 'id' must be a string, integer, or null")

    method = payload.get("method")
    if not isinstance(method, str) or not method:
        raise RpcError(INVALID_REQUEST, "Field 'method' must be a non-empty string")

    return RpcRequest(
        has_id=has_id,
        request_id=request_id,
        method=method,
        params=payload.get("params"),
    )


def make_result_response(request_id: JsonId, result: dict[str, Any]) -> dict[str, Any]:
    return {"jsonrpc": "2.0", "id": request_id, "result": result}


def make_error_response(request_id: JsonId, error: RpcError) -> dict[str, Any]:
    return {"jsonrpc": "2.0", "id": request_id, "error": error.to_dict()}


class SidecarSession:
    """Stateful JSON-RPC dispatcher enforcing handshake before work."""

    def __init__(self) -> None:
        self.initialized = False
        self.negotiated_protocol: str | None = None

    def dispatch(self, method: str, params: Any) -> dict[str, Any]:
        if method == "initialize":
            return self._handle_initialize(params)
        if method == "ping":
            return self._handle_ping(params)
        raise RpcError(METHOD_NOT_FOUND, f"Unknown method: {method}")

    def _handle_initialize(self, params: Any) -> dict[str, Any]:
        if self.initialized:
            raise RpcError(INVALID_REQUEST, "Sidecar is already initialized")
        if not isinstance(params, dict):
            raise RpcError(INVALID_PARAMS, "initialize params must be an object")

        unknown = set(params) - _INIT_KEYS
        if unknown:
            raise RpcError(
                INVALID_PARAMS,
                "Unknown field(s) in initialize params",
                {"unexpected": sorted(unknown)},
            )

        protocol_version = params.get("protocol_version")
        if not isinstance(protocol_version, str) or not protocol_version:
            raise RpcError(INVALID_PARAMS, "Field 'protocol_version' must be a non-empty string")

        for opt_key in ("client_name", "client_version"):
            if opt_key in params and not isinstance(params[opt_key], str):
                raise RpcError(INVALID_PARAMS, f"Field '{opt_key}' must be a string")

        if protocol_version not in SUPPORTED_PROTOCOL_VERSIONS:
            raise RpcError(
                UNSUPPORTED_PROTOCOL,
                f"Unsupported protocol version: {protocol_version}",
                {
                    "supported": list(SUPPORTED_PROTOCOL_VERSIONS),
                    "received": protocol_version,
                },
            )

        self.initialized = True
        self.negotiated_protocol = protocol_version
        return {
            "protocol_version": protocol_version,
            "server_name": SERVER_NAME,
            "server_version": __version__,
            "api_stability": API_STABILITY,
            "capabilities": ["ping"],
        }

    def _handle_ping(self, params: Any) -> dict[str, Any]:
        if not self.initialized:
            raise RpcError(NOT_INITIALIZED, "Sidecar not initialized; call initialize first")

        if params is None:
            return {"pong": True}
        if not isinstance(params, dict):
            raise RpcError(INVALID_PARAMS, "ping params must be an object or null")

        unknown = set(params) - _PING_KEYS
        if unknown:
            raise RpcError(
                INVALID_PARAMS,
                "Unknown field(s) in ping params",
                {"unexpected": sorted(unknown)},
            )

        result: dict[str, Any] = {"pong": True}
        if "nonce" in params:
            nonce = params["nonce"]
            if not isinstance(nonce, str):
                raise RpcError(INVALID_PARAMS, "Field 'nonce' must be a string")
            result["nonce"] = nonce
        return result
