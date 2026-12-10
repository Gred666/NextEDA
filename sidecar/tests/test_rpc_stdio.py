"""End-to-end stdio JSON-RPC v1 contract tests for the NextEDA Python sidecar."""

from __future__ import annotations

import json
import os
import queue
import subprocess
import sys
import threading
from pathlib import Path
from typing import Any

import pytest
from jsonschema import Draft202012Validator

SCHEMA_PATH = Path(__file__).resolve().parents[1] / "schema" / "protocol.json"
PROTOCOL_SCHEMA = json.loads(SCHEMA_PATH.read_text(encoding="utf-8"))
Draft202012Validator.check_schema(PROTOCOL_SCHEMA)
MESSAGE_VALIDATOR = Draft202012Validator(PROTOCOL_SCHEMA)
REQUEST_VALIDATOR = Draft202012Validator(
    {"$ref": "#/$defs/SidecarRequest", "$defs": PROTOCOL_SCHEMA["$defs"]}
)


def _assert_schema_valid_message(message: dict[str, Any]) -> None:
    MESSAGE_VALIDATOR.validate(message)
    if "result" in message and "version" in message["result"]:
        assert type(message["result"]["version"]) is int
    if "error" in message:
        assert type(message["error"]["code"]) is int
        assert set(message["error"].keys()) == {"code", "message"}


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
            [sys.executable, "-I", "-m", "nexteda_sidecar"],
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

    def request(
        self,
        message: dict[str, Any],
        *,
        expect_valid_request: bool = False,
        eol: bytes = b"\n",
    ) -> dict[str, Any]:
        if expect_valid_request:
            REQUEST_VALIDATOR.validate(message)
        self.send_raw(json.dumps(message).encode("utf-8") + eol)
        return self.read_response()

    def read_response(self) -> dict[str, Any]:
        line = self._lines.get(timeout=self._timeout)
        assert line is not None, "Sidecar closed stdout unexpectedly"
        assert line.endswith(b"\n") and not line.endswith(b"\r\n")
        response = json.loads(line.decode("utf-8"))
        _assert_schema_valid_message(response)
        return response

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
        [sys.executable, "-I", "-m", "nexteda_sidecar", "--version"],
        capture_output=True,
        text=True,
        env=_isolated_env(),
        timeout=5,
        check=False,
    )
    assert proc.returncode == 0
    assert proc.stdout.strip() == "nexteda-sidecar 0.1.0"
    assert proc.stderr == ""


def test_v1_initialize_and_ping_roundtrip_and_crlf() -> None:
    with SidecarClient() as client:
        init = client.request(
            {
                "jsonrpc": "2.0",
                "id": "s1",
                "method": "initialize",
                "params": {"supportedVersions": [2, 1]},
            },
            expect_valid_request=True,
            eol=b"\r\n",
        )
        assert init == {"jsonrpc": "2.0", "id": "s1", "result": {"version": 1}}

        pong = client.request(
            {"jsonrpc": "2.0", "id": "s2", "method": "ping", "params": {}},
            expect_valid_request=True,
            eol=b"\r\n",
        )
        assert pong == {"jsonrpc": "2.0", "id": "s2", "result": {}}

        code, stderr = client.close()
    assert code == 0
    assert stderr == b""


def test_v1_state_and_version_negotiation_errors() -> None:
    with SidecarClient() as client:
        # Pre-handshake ping -> 1002 (state conflict)
        pre_ping = client.request(
            {"jsonrpc": "2.0", "id": "s0", "method": "ping", "params": {}},
            expect_valid_request=True,
        )
        assert pre_ping["id"] == "s0"
        assert pre_ping["error"]["code"] == 1002

        # Disjoint and empty version lists -> 1001 (no common version)
        for req_id, versions in (("s1", [2, 3]), ("s2", [])):
            bad_ver = client.request(
                {
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "method": "initialize",
                    "params": {"supportedVersions": versions},
                },
                expect_valid_request=True,
            )
            assert bad_ver["id"] == req_id
            assert bad_ver["error"]["code"] == 1001

        # Session remains uninitialized and accepts a subsequent valid handshake
        ok_init = client.request(
            {
                "jsonrpc": "2.0",
                "id": "s3",
                "method": "initialize",
                "params": {"supportedVersions": [1]},
            },
            expect_valid_request=True,
        )
        assert ok_init == {"jsonrpc": "2.0", "id": "s3", "result": {"version": 1}}

        # Duplicate initialize -> 1002 (state conflict)
        dup = client.request(
            {
                "jsonrpc": "2.0",
                "id": "s4",
                "method": "initialize",
                "params": {"supportedVersions": [1]},
            },
            expect_valid_request=True,
        )
        assert dup["id"] == "s4"
        assert dup["error"]["code"] == 1002

        # Connection stays healthy after errors
        pong = client.request(
            {"jsonrpc": "2.0", "id": "s5", "method": "ping", "params": {}},
            expect_valid_request=True,
        )
        assert pong == {"jsonrpc": "2.0", "id": "s5", "result": {}}

        code, stderr = client.close()
    assert code == 0
    assert stderr == b""


def test_v1_strict_envelopes_ids_params_and_notifications() -> None:
    with SidecarClient() as client:
        # Invalid JSON -> -32700 with id: null
        client.send_raw(b"{not-json\n")
        parse_err = client.read_response()
        assert parse_err["id"] is None
        assert parse_err["error"]["code"] == -32700

        # Batch array and duplicate JSON keys -> -32600 with id: null
        client.send_raw(b"[1, 2]\n")
        arr_err = client.read_response()
        assert arr_err["id"] is None
        assert arr_err["error"]["code"] == -32600

        client.send_raw(b'{"jsonrpc":"2.0","id":"d1","id":"d2","method":"ping","params":{}}\n')
        dup_key_err = client.read_response()
        assert dup_key_err["id"] is None
        assert dup_key_err["error"]["code"] == -32600

        # Non-string / empty / null request IDs before handshake -> -32600 with id: null
        for bad_id in (9, True, "", None):
            resp = client.request({"jsonrpc": "2.0", "id": bad_id, "method": "ping", "params": {}})
            assert resp["id"] is None
            assert resp["error"]["code"] == -32600

        # Notification without id must not emit a response and must not initialize session
        client.send_raw(
            json.dumps(
                {
                    "jsonrpc": "2.0",
                    "method": "initialize",
                    "params": {"supportedVersions": [1]},
                }
            ).encode("utf-8")
            + b"\n"
        )
        still_uninit = client.request(
            {"jsonrpc": "2.0", "id": "s1", "method": "ping", "params": {}},
            expect_valid_request=True,
        )
        assert still_uninit["id"] == "s1"
        assert still_uninit["error"]["code"] == 1002

        # Unknown method (e.g. desktop method) -> -32601
        unknown_method = client.request(
            {"jsonrpc": "2.0", "id": "s2", "method": "thread/start", "params": {}}
        )
        assert unknown_method["id"] == "s2"
        assert unknown_method["error"]["code"] == -32601

        # Invalid initialize params (legacy field, 0, float 1.0, bool, missing) -> -32602
        for idx, bad_params in enumerate(
            [
                {"protocol_version": "0.1"},
                {"supportedVersions": [0]},
                {"supportedVersions": [1.0]},
                {"supportedVersions": [True]},
                {},
            ],
            start=1,
        ):
            req_id = f"bad-init-{idx}"
            resp = client.request(
                {"jsonrpc": "2.0", "id": req_id, "method": "initialize", "params": bad_params}
            )
            assert resp["id"] == req_id
            assert resp["error"]["code"] == -32602

        # Valid initialize
        init_ok = client.request(
            {
                "jsonrpc": "2.0",
                "id": "s3",
                "method": "initialize",
                "params": {"supportedVersions": [1]},
            },
            expect_valid_request=True,
        )
        assert init_ok == {"jsonrpc": "2.0", "id": "s3", "result": {"version": 1}}

        # Numeric ID 9 after initialization must still be rejected with -32600 and id: null
        post_num_id = client.request({"jsonrpc": "2.0", "id": 9, "method": "ping", "params": {}})
        assert post_num_id["id"] is None
        assert post_num_id["error"]["code"] == -32600

        # ping with missing params, non-object params, or extra fields -> -32602
        missing_params = client.request({"jsonrpc": "2.0", "id": "s4", "method": "ping"})
        assert missing_params["id"] == "s4"
        assert missing_params["error"]["code"] == -32602

        extra_params = client.request(
            {"jsonrpc": "2.0", "id": "s5", "method": "ping", "params": {"nonce": "abc"}}
        )
        assert extra_params["id"] == "s5"
        assert extra_params["error"]["code"] == -32602

        array_params = client.request(
            {"jsonrpc": "2.0", "id": "s6", "method": "ping", "params": []}
        )
        assert array_params["id"] == "s6"
        assert array_params["error"]["code"] == -32602

        code, stderr = client.close()
    assert code == 0
    assert stderr == b""


_HANDSHAKE = {
    "jsonrpc": "2.0",
    "id": "h1",
    "method": "initialize",
    "params": {"supportedVersions": [1]},
}
_PING = {"jsonrpc": "2.0", "id": "after", "method": "ping", "params": {}}


def _assert_refused_then_serving(line: bytes, code: int, error_id: str | None = None) -> None:
    """Send ``line`` after the handshake: it is refused and a later ping is still answered."""
    with SidecarClient() as client:
        assert client.request(_HANDSHAKE)["result"] == {"version": 1}
        client.send_raw(line + b"\n")
        response = client.read_response()
        assert response["id"] == error_id
        assert response["error"]["code"] == code
        assert len(response["error"]["message"]) < 200
        assert client.request(_PING, expect_valid_request=True) == {
            "jsonrpc": "2.0",
            "id": "after",
            "result": {},
        }
        exit_code, stderr = client.close()
    assert exit_code == 0
    assert stderr == b""


# A lone UTF-16 surrogate has no UTF-8 encoding: echoing it crashed the sidecar's own output.
@pytest.mark.parametrize(
    "line",
    [
        pytest.param(rb'{"jsonrpc":"2.0","id":"\ud800","method":"ping","params":{}}', id="id"),
        pytest.param(rb'{"jsonrpc":"2.0","id":"\udc00","method":"ping","params":{}}', id="id-low"),
        pytest.param(
            rb'{"jsonrpc":"2.0","id":"a\ud83d","method":"ping","params":{}}', id="id-tail"
        ),
        pytest.param(rb'{"jsonrpc":"2.0","id":"\ude00\ud83d","method":"ping"}', id="id-reversed"),
        pytest.param(rb'{"jsonrpc":"2.0","id":"x","method":"p\ud800","params":{}}', id="method"),
        pytest.param(rb'{"jsonrpc":"2.0","id":"x","method":"ping","\ud800":1}', id="field-name"),
        pytest.param(
            rb'{"jsonrpc":"2.0","id":"x","method":"ping","params":{"\ud800":1}}', id="param-name"
        ),
        pytest.param(
            rb'{"jsonrpc":"2.0","id":"x","method":"ping","params":{"k":["\ud800"]}}',
            id="param-value",
        ),
    ],
)
def test_lone_surrogate_is_a_parse_error_and_connection_survives(line: bytes) -> None:
    _assert_refused_then_serving(line, -32700)


def test_duplicate_key_error_does_not_echo_the_key() -> None:
    # The key is a lone surrogate; echoing it in the message would be unencodable.
    _assert_refused_then_serving(rb'{"\ud800":1,"\ud800":2}', -32600)


@pytest.mark.parametrize(
    "request_id",
    [
        pytest.param("\U0001f600", id="astral"),
        pytest.param("设计-é-\U0001d11e", id="mixed"),
    ],
)
def test_non_bmp_ids_round_trip_over_the_wire(request_id: str) -> None:
    escaped = json.dumps(request_id, ensure_ascii=True).encode("ascii")  # 😀 form
    raw = json.dumps(request_id, ensure_ascii=False).encode("utf-8")
    with SidecarClient() as client:
        client.request(_HANDSHAKE)
        for wire_id in (escaped, raw):
            client.send_raw(
                b'{"jsonrpc":"2.0","id":' + wire_id + b',"method":"ping","params":{}}\n'
            )
            assert client.read_response() == {"jsonrpc": "2.0", "id": request_id, "result": {}}
        # The unknown-method message echoes the method name, so it needs the same round trip.
        client.send_raw(b'{"jsonrpc":"2.0","id":"m","method":' + raw + b',"params":{}}\n')
        unknown = client.read_response()
        assert unknown["id"] == "m"
        assert unknown["error"]["code"] == -32601
        assert request_id in unknown["error"]["message"]
        exit_code, stderr = client.close()
    assert exit_code == 0
    assert stderr == b""


_DEPTH = 200_000  # far beyond CPython's recursion limit for the JSON decoder
_ENVELOPE = b'{"jsonrpc":"2.0","id":"x","method":"ping","params":'


@pytest.mark.parametrize(
    "line",
    [
        pytest.param(_ENVELOPE + b"[" * _DEPTH + b"]" * _DEPTH + b"}", id="arrays"),
        pytest.param(_ENVELOPE + b'{"a":' * _DEPTH + b"1" + b"}" * _DEPTH + b"}", id="objects"),
        pytest.param(b"[" * _DEPTH, id="unterminated-top-level"),
    ],
)
def test_too_deeply_nested_json_is_a_parse_error_and_connection_survives(line: bytes) -> None:
    _assert_refused_then_serving(line, -32700)


def test_nesting_below_the_decoder_limit_is_judged_like_any_other_params() -> None:
    depth = 100
    line = _ENVELOPE + b'{"a":' * depth + b"1" + b"}" * depth + b"}"
    _assert_refused_then_serving(line, -32602, error_id="x")


# Python's json accepts these constants, JSON does not: the core's parser rejects them.
@pytest.mark.parametrize("constant", [b"NaN", b"Infinity", b"-Infinity"])
@pytest.mark.parametrize(
    "template",
    [
        pytest.param(_ENVELOPE + b'{"n":%s}}', id="params-value"),
        pytest.param(
            b'{"jsonrpc":"2.0","id":"x","method":"initialize","params":{"supportedVersions":[%s]}}',
            id="version-list",
        ),
    ],
)
def test_non_json_number_constants_are_a_parse_error(template: bytes, constant: bytes) -> None:
    _assert_refused_then_serving(template % constant, -32700)


def test_integer_beyond_python_digit_limit_is_a_parse_error() -> None:
    _assert_refused_then_serving(_ENVELOPE + b'{"n":' + b"9" * 5000 + b"}}", -32700)
