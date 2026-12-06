"""Resonance Python stdio JSON-RPC sidecar."""

__version__ = "0.1.0"
SERVER_NAME = "resonance-sidecar"
# Application protocol versions this sidecar implements (docs/协议.md「传输与协商」).
SUPPORTED_PROTOCOL_VERSIONS: frozenset[int] = frozenset({1})
