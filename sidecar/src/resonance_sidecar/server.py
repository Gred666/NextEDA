"""Newline-delimited UTF-8 stdio JSON-RPC 2.0 server loop."""

from __future__ import annotations

import json
from typing import BinaryIO

from .protocol import (
    INTERNAL_ERROR,
    RpcError,
    SidecarSession,
    make_error_response,
    make_result_response,
    parse_request,
)


def _write_message(stdout: BinaryIO, message: dict[str, object]) -> None:
    encoded = json.dumps(message, ensure_ascii=False, separators=(",", ":")).encode("utf-8")
    stdout.write(encoded + b"\n")
    stdout.flush()


def serve_stdio(stdin: BinaryIO, stdout: BinaryIO) -> int:
    """Process newline-delimited JSON-RPC 2.0 requests until stdin reaches EOF."""
    session = SidecarSession()

    for raw_line in stdin:
        stripped = raw_line.strip()
        if not stripped:
            continue

        try:
            request = parse_request(stripped)
        except RpcError as exc:
            _write_message(stdout, make_error_response(None, exc))
            continue

        try:
            result = session.dispatch(request.method, request.params)
        except RpcError as exc:
            if request.has_id:
                _write_message(stdout, make_error_response(request.request_id, exc))
        except Exception as exc:  # pragma: no cover - defensive boundary
            if request.has_id:
                _write_message(
                    stdout,
                    make_error_response(
                        request.request_id,
                        RpcError(INTERNAL_ERROR, "Internal error", {"detail": str(exc)}),
                    ),
                )
        else:
            if request.has_id:
                _write_message(stdout, make_result_response(request.request_id, result))

    return 0
