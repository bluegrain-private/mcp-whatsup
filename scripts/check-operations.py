#!/usr/bin/env python3
"""Read-only local health, disk and encrypted-backup freshness checks."""
import argparse
import json
from pathlib import Path
import shutil
import subprocess
import time

p = argparse.ArgumentParser()
p.add_argument('--data-dir', required=True)
p.add_argument('--backup-dir', required=True)
p.add_argument('--backup-max-hours', type=float, default=30)
p.add_argument('--disk-min-free-gib', type=float, default=10)
a = p.parse_args()
assert a.backup_max_hours > 0 and a.disk_min_free_gib > 0
failures = []
raw = subprocess.check_output(['docker', 'compose', 'ps', '--format', 'json'], text=True)
try:
    rows = json.loads(raw)
    if isinstance(rows, dict):
        rows = [rows]
except json.JSONDecodeError:
    rows = [json.loads(line) for line in raw.splitlines() if line]
services = {r['Service']: r for r in rows}
for name in ['postgres', 'keycloak', 'api', 'worker', 'caddy']:
    s = services.get(name, {})
    if s.get('State') != 'running' or s.get('Health', '') not in ('', 'healthy'):
        failures.append(f'{name}: unavailable or unhealthy')
free = shutil.disk_usage(a.data_dir).free / (1024 ** 3)
if free < a.disk_min_free_gib:
    failures.append(f'disk: {free:.1f} GiB free')
backups = list(Path(a.backup_dir).glob('*.tar.age'))
age = (time.time() - max(b.stat().st_mtime for b in backups)) / 3600 if backups else float('inf')
if age > a.backup_max_hours:
    failures.append('backup: last completed encrypted backup is missing or stale')
print(json.dumps({'ok': not failures, 'disk_free_gib': round(free, 1), 'backup_age_hours': round(age, 1) if backups else None, 'failures': failures}))
raise SystemExit(bool(failures))
