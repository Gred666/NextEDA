"""Compare #152 wire shapes (not LSP interoperability or a performance test)."""

import base64
import hashlib
import json


def encode(obj):
    return json.dumps(obj, ensure_ascii=False, separators=(',', ':')).encode()


for pattern in ['板', '"\\']:
    data = encode({'reason': pattern * 6_000_000})
    digest = hashlib.sha256(data).hexdigest()
    push = encode({'jsonrpc': '2.0', 'method': '$/progress',
                   'params': {'token': 'p', 'value': [json.loads(data)]}})
    size = 720 * 1024
    joined = bytearray()
    largest = 0
    for cursor, offset in enumerate(range(0, len(data), size)):
        chunk = base64.b64encode(data[offset:offset + size]).decode('ascii')
        reply = encode({'jsonrpc': '2.0', 'id': 'p', 'result': {
            'status': 'page', 'reportId': digest, 'cursor': cursor, 'dataBase64': chunk}})
        largest = max(largest, len(reply))
        joined.extend(base64.b64decode(json.loads(reply)['result']['dataBase64'], validate=True))
    assert joined == data
    print(len(data), len(push), cursor + 1, largest)
