#!/usr/bin/env python3
from pathlib import Path
import hashlib,json
root=Path(__file__).resolve().parents[1]
manifest=json.loads((root/'references/provenance.json').read_text())
for name,expected in manifest['files'].items():
    actual=hashlib.sha256((root/'references/mechanic-helper'/name).read_bytes()).hexdigest()
    assert actual==expected, f'snapshot hash mismatch: {name}'
print(f"PASS {len(manifest['files'])} mechanic-helper source snapshot hashes")
