"""Newline-delimited UTF-8 stdio JSON-RPC 2.0 server loop."""

from __future__ import annotations

import json
from typing import BinaryIO

from .protocol import (
    INTERNAL_ERROR,
    InvalidMessage,
    Notification,
    RpcError,
    SidecarSession,
    failure,
    parse_line,
    success,
)


def _write_message(stdout: BinaryIO, message: dict[str, object]) -> None:
    encoded = json.dumps(message, ensure_ascii=False, separators=(",", ":")).encode("utf-8")
    stdout.write(encoded + b"\n")
    stdout.flush()


def serve_stdio(stdin: BinaryIO, stdout: BinaryIO) -> int:
    """Process newline-delimited JSON-RPC 2.0 requests until stdin reaches EOF."""
    session = SidecarSession()

    for raw_line in stdin:
        stripped = raw_line.rstrip(b"\r\n")
        if not stripped.strip():
            continue

        try:
            message = parse_line(stripped)
        except InvalidMessage as exc:
            _write_message(stdout, failure(exc.request_id, exc.error))
            continue

        if isinstance(message, Notification):
            continue

        try:
            result = session.dispatch(message)
        except RpcError as exc:
            _write_message(stdout, failure(message.request_id, exc))
        except Exception:  # pragma: no cover - defensive boundary
            _write_message(
                stdout,
                failure(message.request_id, RpcError(INTERNAL_ERROR, "侧车内部错误")),
            )
        else:
            _write_message(stdout, success(message.request_id, result))

    return 0
