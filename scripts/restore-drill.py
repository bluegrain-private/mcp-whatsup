#!/usr/bin/env python3
"""Isolated synthetic encrypted backup/restore, including interrupted backup cleanup.
Never reads .env or constructs a WhatsApp provider. Removes its own Compose project.
"""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time
import uuid

ROOT = Path(__file__).resolve().parent.parent
IMAGE = 'postgres:16.14-alpine'

def run(args, **kwargs):
    return subprocess.run(args, check=True, **kwargs)

if __name__ == '__main__':
    project = 'whatsup-drill-' + uuid.uuid4().hex[:10]
    with tempfile.TemporaryDirectory(prefix=project) as directory:
        root = Path(directory)
        for folder in ['protocol', 'staging', 'restored']:
            (root / folder).mkdir()
        account = '10000000-0000-0000-0000-000000000001'
        (root / 'protocol' / account).mkdir()
        protocol = root / 'protocol' / account / 'protocol.fixture'
        protocol.write_bytes(b'synthetic protocol snapshot')
        identity = root / 'identity.agekey'
        run(['age-keygen', '-o', str(identity)], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        recipient = subprocess.check_output(['age-keygen', '-y', str(identity)], text=True).strip()
        compose = root / 'compose.json'
        services = {'postgres': {'image': IMAGE, 'environment': {'POSTGRES_PASSWORD': 'synthetic-only'},
                                 'ports': ['127.0.0.1::5432'],
                                 'healthcheck': {'test': ['CMD', 'pg_isready', '-U', 'postgres'], 'interval': '1s', 'retries': 30}}}
        for name in ['api', 'worker', 'keycloak']:
            services[name] = {'image': IMAGE, 'entrypoint': ['sleep', 'infinity']}
        compose.write_text(json.dumps({'services': services}))
        environment = os.environ | {'COMPOSE_FILE': str(compose), 'COMPOSE_PROJECT_NAME': project}
        # Reproduce minimal CI/operator hosts where optional ripgrep is absent.
        # A missing filter must never erase the services to restart after backup.
        tools_dir = root / 'tools'
        tools_dir.mkdir()
        rg_stub = tools_dir / 'rg'
        rg_stub.write_text('#!/bin/sh\nexit 127\n')
        rg_stub.chmod(0o700)
        environment['PATH'] = str(tools_dir) + os.pathsep + os.environ.get('PATH', os.defpath)
        envfile = root / 'backup.env'
        envfile.write_text(f'PROTOCOL_DATA_DIR={root / "protocol"}\nBACKUP_STAGING_DIR={root / "staging"}\nBACKUP_AGE_RECIPIENT={recipient}\n')
        environment['BACKUP_ENV_FILE'] = str(envfile)
        def dc(*args, **kwargs):
            return run(['docker', 'compose', *args], env=environment, **kwargs)
        def sql(database, statement):
            return subprocess.check_output(['docker', 'compose', 'exec', '-T', 'postgres', 'psql', '-U', 'postgres', '-d', database, '-v', 'ON_ERROR_STOP=1', '-Atc', statement], env=environment, text=True).strip()
        try:
            dc('up', '-d', '--wait', stdout=subprocess.DEVNULL)
            # A previously stopped service must remain stopped on success and failure.
            dc('stop', 'api', stdout=subprocess.DEVNULL)
            sql('postgres', 'CREATE DATABASE whatsup')
            sql('postgres', 'CREATE DATABASE keycloak')
            port = subprocess.check_output(['docker', 'compose', 'port', 'postgres', '5432'], env=environment, text=True).strip().rsplit(':', 1)[1]
            db_env = os.environ | {'DATABASE_URL': f'postgres://postgres:synthetic-only@127.0.0.1:{port}/whatsup', 'ENCRYPTION_KEY': '07' * 32}
            run(['cargo', 'run', '--locked', '--bin', 'migrate'], cwd=ROOT, env=db_env, stdout=subprocess.DEVNULL)
            sql('whatsup', f"""INSERT INTO users(id,subject) VALUES('20000000-0000-0000-0000-000000000001','synthetic-owner');
INSERT INTO accounts(id,owner_id,expected_phone) VALUES('{account}','20000000-0000-0000-0000-000000000001','+18095550123');
INSERT INTO grants(id,owner_id,client_id,label) VALUES('30000000-0000-0000-0000-000000000001','20000000-0000-0000-0000-000000000001','synthetic','synthetic');
INSERT INTO outbox(id,owner_id,account_id,grant_id,idempotency_key,protocol_id,recipient,payload,state,request_fingerprint) VALUES('40000000-0000-0000-0000-000000000001','20000000-0000-0000-0000-000000000001','{account}','30000000-0000-0000-0000-000000000001','synthetic','synthetic','+18095550123','{{}}','dispatching',decode(repeat('07',32),'hex'));""")
            sql('keycloak', "CREATE TABLE identity_fixture(subject text); INSERT INTO identity_fixture VALUES('synthetic-identity')")
            backup = root / 'synthetic.tar.age'
            dc_running = lambda: set(subprocess.check_output(['docker', 'compose', 'ps', '--status', 'running', '--services'], env=environment, text=True).split())
            before = dc_running()
            run(['bash', 'scripts/backup.sh', str(backup)], cwd=ROOT, env=environment)
            assert dc_running() == before
            # Encryption failure cleans staging/partial output and restores prior state.
            invalid = root / 'invalid.env'
            invalid.write_text(envfile.read_text().replace(recipient, 'invalid-recipient'))
            failure = subprocess.run(['bash', 'scripts/backup.sh', str(root / 'failed.tar.age')], cwd=ROOT, env=environment | {'BACKUP_ENV_FILE': str(invalid)}, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            assert failure.returncode != 0 and dc_running() == before
            assert not (root / 'failed.tar.age').exists() and not list(root.glob('.whatsup-backup.*'))
            assert not list((root / 'staging').iterdir())
            archive = root / 'decrypted.tar'
            run(['age', '-d', '-i', str(identity), '-o', str(archive), str(backup)])
            assert backup.read_bytes().startswith(b'age-encryption.org/')
            run(['tar', '-C', str(root / 'restored'), '-xf', str(archive)])
            assert (root / 'restored' / 'FORMAT').read_text().strip() == 'whatsup-backup-v1'
            sql('postgres', 'CREATE DATABASE restored_app')
            sql('postgres', 'CREATE DATABASE restored_identity')
            for source, target in [('whatsup', 'restored_app'), ('keycloak', 'restored_identity')]:
                with (root / 'restored' / f'{source}.dump').open('rb') as dump:
                    dc('exec', '-T', 'postgres', 'pg_restore', '-U', 'postgres', '-d', target, '--exit-on-error', stdin=dump)
            restored_protocol = root / 'restored-protocol'
            restored_protocol.mkdir()
            run(['tar', '-C', str(restored_protocol), '-xf', str(root / 'restored' / 'protocol.tar')])
            assert hashlib.sha256(protocol.read_bytes()).digest() == hashlib.sha256((restored_protocol / account / 'protocol.fixture').read_bytes()).digest()
            assert sql('restored_identity', 'SELECT subject FROM identity_fixture') == 'synthetic-identity'
            restored_env = db_env | {'DATABASE_URL': db_env['DATABASE_URL'].replace('/whatsup', '/restored_app'), 'DATA_DIR': str(restored_protocol), 'RESTORE_DRILL': '1'}
            run(['cargo', 'test', '--locked', '--features', 'restore-drill', '--test', 'recovery', '--', '--include-ignored'], cwd=ROOT, env=restored_env)
            assert sql('restored_app', 'SELECT state FROM outbox') == 'unknown'
            print('PASS encrypted app/identity/protocol restore, in-flight send recovery, atomic backup failure cleanup, prior service state preservation')
        finally:
            dc('down', '-v', '--remove-orphans', stdout=subprocess.DEVNULL)
