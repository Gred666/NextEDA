"""End-to-end stdio JSON-RPC tests for the Resonance Python sidecar."""

from __future__ import annotations

import json
import os
import queue
import subprocess
import sys
import threading
from typing import Any


def _isolated_env() -> dict[str, str]:
    """Strip host Python/conda env vars per D25."""
    return {
        k: v
        for k, v in os.environ.items()
        if not k.startswith(("PYTHON", "CONDA_")) and k != "VIRTUAL_ENV"
    }


class SidecarClient:
    """Bounded-timeout stdio JSON-RPC 2.0 client for a live sidecar subprocess."""

    def __init__(self, timeout: float = 5.0) -> None:
        self._timeout = timeout
        self._proc = subprocess.Popen(
            [sys.executable, "-I", "-m", "resonance_sidecar"],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            env=_isolated_env(),
        )
        self._lines: queue.Queue[bytes | None] = queue.Queue()
        self._reader = threading.Thread(target=self._read_stdout, daemon=True)
        self._reader.start()

    def _read_stdout(self) -> None:
        assert self._proc.stdout is not None
        for line in self._proc.stdout:
            self._lines.put(line)
        self._lines.put(None)

    def send_raw(self, payload: bytes) -> None:
        assert self._proc.stdin is not None
        self._proc.stdin.write(payload)
        self._proc.stdin.flush()

    def request(self, message: dict[str, Any]) -> dict[str, Any]:
        self.send_raw(json.dumps(message).encode("utf-8") + b"\n")
        return self.read_response()

    def read_response(self) -> dict[str, Any]:
        line = self._lines.get(timeout=self._timeout)
        assert line is not None, "Sidecar closed stdout unexpectedly"
        return json.loads(line.decode("utf-8"))

    def close(self) -> tuple[int, bytes]:
        if self._proc.stdin is not None and not self._proc.stdin.closed:
            self._proc.stdin.close()
        code = self._proc.wait(timeout=self._timeout)
        self._reader.join(timeout=self._timeout)
        stderr = self._proc.stderr.read() if self._proc.stderr is not None else b""
        return code, stderr

    def __enter__(self) -> SidecarClient:
        return self

    def __exit__(self, *_: object) -> None:
        if self._proc.poll() is None:
            self._proc.kill()
            self._proc.wait(timeout=self._timeout)


def test_cli_version() -> None:
    proc = subprocess.run(
        [sys.executable, "-I", "-m", "resonance_sidecar", "--version"],
        capture_output=True,
        text=True,
        env=_isolated_env(),
        timeout=5,
        check=False,
    )
    assert proc.returncode == 0
    assert proc.stdout.strip() == "resonance-sidecar 0.1.0"
    assert proc.stderr == ""


def test_initialize_and_ping_flow() -> None:
    with SidecarClient() as client:
        init = client.request(
            {
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {"protocol_version": "0.1", "client_name": "pytest"},
            }
        )
        assert init == {
            "jsonrpc": "2.0",
            "id": 1,
            "result": {
                "protocol_version": "0.1",
                "server_name": "resonance-sidecar",
                "server_version": "0.1.0",
                "api_stability": "experimental",
                "capabilities": ["ping"],
            },
        }
        assert client.request({"jsonrpc": "2.0", "id": 2, "method": "ping"}) == {
            "jsonrpc": "2.0",
            "id": 2,
            "result": {"pong": True},
        }
        assert client.request(
            {"jsonrpc": "2.0", "id": "p3", "method": "ping", "params": {"nonce": "abc"}}
        ) == {"jsonrpc": "2.0", "id": "p3", "result": {"pong": True, "nonce": "abc"}}
        code, stderr = client.close()
    assert code == 0
    assert stderr == b""


def test_handshake_guards_and_strict_validation() -> None:
    with SidecarClient() as client:
        assert client.request({"jsonrpc": "2.0", "id": 1, "method": "ping"})["error"]["code"] == (
            -32002
        )
        bad_ver = client.request(
            {
                "jsonrpc": "2.0",
                "id": 2,
                "method": "initialize",
                "params": {"protocol_version": "99.0"},
            }
        )
        assert bad_ver["error"]["code"] == -32001
        assert bad_ver["error"]["data"]["supported"] == ["0.1"]
        unknown_init = client.request(
            {
                "jsonrpc": "2.0",
                "id": 3,
                "method": "initialize",
                "params": {"protocol_version": "0.1", "unexpected": True},
            }
        )
        assert unknown_init["error"]["code"] == -32602
        assert "result" in client.request(
            {
                "jsonrpc": "2.0",
                "id": 4,
                "method": "initialize",
                "params": {"protocol_version": "0.1"},
            }
        )
        dup = client.request(
            {
                "jsonrpc": "2.0",
                "id": 5,
                "method": "initialize",
                "params": {"protocol_version": "0.1"},
            }
        )
        assert dup["error"]["code"] == -32600
        bad_ping = client.request(
            {"jsonrpc": "2.0", "id": 6, "method": "ping", "params": {"extra": 1}}
        )
        assert bad_ping["error"]["code"] == -32602
        code, stderr = client.close()
    assert code == 0
    assert stderr == b""


def test_protocol_errors_and_notifications() -> None:
    with SidecarClient() as client:
        client.send_raw(b"{not-json\n")
        assert client.read_response()["error"]["code"] == -32700
        assert client.request({"jsonrpc": "2.0", "id": True, "method": "ping"})["error"][
            "code"
        ] == (-32600)
        assert client.request({"jsonrpc": "2.0", "id": 1, "method": "no_such"})["error"][
            "code"
        ] == (-32601)
        # Notification without id must not emit a response; next request still succeeds.
        client.send_raw(
            json.dumps(
                {"jsonrpc": "2.0", "method": "initialize", "params": {"protocol_version": "0.1"}}
            ).encode("utf-8")
            + b"\n"
        )
        pong = client.request({"jsonrpc": "2.0", "id": 2, "method": "ping"})
        assert pong == {"jsonrpc": "2.0", "id": 2, "result": {"pong": True}}
        code, stderr = client.close()
    assert code == 0
    assert stderr == b""
