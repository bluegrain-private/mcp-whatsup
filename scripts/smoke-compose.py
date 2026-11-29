#!/usr/bin/env python3
"""Start a disposable local stack with dummy credentials and no linked accounts."""
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import tempfile
import uuid

ROOT = Path(__file__).resolve().parent.parent
spec = importlib.util.spec_from_file_location('compose_check', ROOT / 'scripts/verify-compose.py')
config = importlib.util.module_from_spec(spec)
spec.loader.exec_module(config)

def run(args, **kwargs):
    return subprocess.run(args, check=True, **kwargs)

if __name__ == '__main__':
    with tempfile.TemporaryDirectory(prefix='whatsup-smoke-') as directory:
        root = Path(directory)
        (root / 'protocol').mkdir()
        (root / 'postgres').mkdir()
        values = config.dummy_env(root)
        values.update(PUBLIC_URL='http://localhost:8080', OIDC_ISSUER='http://localhost:9999/realms/whatsup')
        envfile = root / 'dummy.env'
        envfile.write_text(''.join(f'{k}={v}\n' for k, v in values.items()))
        overlay = root / 'overlay.json'
        tag = os.environ.get('SMOKE_APP_IMAGE', 'whatsup:hardening')
        overlay.write_text(json.dumps({'services': {
            'api': {'image': tag, 'ports': ['127.0.0.1::8080']},
            'worker': {'image': tag}, 'migrate': {'image': tag}}}))
        environment = {k: v for k, v in os.environ.items() if k not in values}
        project = 'whatsup-smoke-' + uuid.uuid4().hex[:10]
        command = ['docker', 'compose', '--project-name', project, '--env-file', str(envfile), '-f', str(ROOT / 'compose.yaml'), '-f', str(overlay)]
        def dc(*args, **kwargs):
            return run(command + list(args), env=environment, cwd=ROOT, **kwargs)
        # Set ownership only on this script's new temporary protocol directory.
        run(['docker', 'run', '--rm', '-u', '0', '-v', f'{root / "protocol"}:/data', '--entrypoint', 'chown', 'postgres:16.14-alpine', '10001:10001', '/data'])
        try:
            dc('up', '-d', '--no-build', '--wait', '--wait-timeout', '180', 'api', 'worker')
            dc('exec', '-T', 'api', 'curl', '-fsS', 'http://localhost:8080/ready', stdout=subprocess.DEVNULL)
            dc('exec', '-T', 'worker', 'worker', '--health')
            raw = subprocess.check_output(command + ['ps', '-a', '--format', 'json'], env=environment, text=True)
            try:
                rows = json.loads(raw)
                if isinstance(rows, dict): rows = [rows]
            except json.JSONDecodeError:
                rows = [json.loads(line) for line in raw.splitlines() if line]
            for row in rows:
                if row['Service'] in ['migrate', 'db-grants']:
                    assert row['ExitCode'] == 0
                elif row['Service'] in ['postgres', 'keycloak', 'api', 'worker']:
                    assert row['Health'] == 'healthy', row['Service']
            roles = subprocess.check_output(command + ['exec', '-T', 'postgres', 'psql', '-U', 'postgres', '-d', 'whatsup', '-Atc', "SELECT rolname,rolsuper,rolbypassrls FROM pg_roles WHERE rolname LIKE 'whatsup_%' ORDER BY rolname"], env=environment, text=True)
            assert 'whatsup_api|f|f' in roles and 'whatsup_worker|f|t' in roles and 'whatsup_keycloak|f|f' in roles
            privileges = subprocess.check_output(command + ['exec', '-T', 'postgres', 'psql', '-U', 'postgres', '-d', 'whatsup', '-Atc', "SELECT has_table_privilege('whatsup_api','workspace_access','UPDATE'),has_table_privilege('whatsup_worker','workspace_access','UPDATE'),has_table_privilege('whatsup_worker','billing_workspaces','SELECT'),has_table_privilege('whatsup_api','billing_workspaces','DELETE')"], env=environment, text=True).strip()
            assert privileges == 'f|f|f|f', 'runtime entitlement/billing privileges are too broad'
            for name in ['DB_POOL_SIZE','JOBS_PER_ACCOUNT','MEDIA_QUOTA_BYTES','ACTIVE_ACCOUNT_LIMIT','AUTH_CONCURRENCY','ADMISSION_PER_MINUTE','SSE_PER_GRANT','REQUESTS_PER_MINUTE','SENDS_PER_HOUR','SENDS_PER_DAY']:
                invalid = subprocess.run(['docker','run','--rm','-e','DATABASE_URL=postgres://localhost/unused','-e','ENCRYPTION_KEY='+'07'*32,'-e',name+'=0',tag,'worker'], capture_output=True, text=True)
                assert invalid.returncode != 0 and 'positive' in invalid.stderr, name
            print('PASS fresh migrations/grants, healthy API/worker/Keycloak/PostgreSQL, isolated roles, positive config validation; zero linked accounts')
        finally:
            dc('down', '-v', '--remove-orphans')
            run(['docker','run','--rm','-u','0','-v',f'{root}:/cleanup','--entrypoint','sh','postgres:16.14-alpine','-c','rm -rf /cleanup/postgres /cleanup/protocol'])
