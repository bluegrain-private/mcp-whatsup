#!/usr/bin/env python3
"""Render Compose with disposable dummy credentials and check exact env allowlists."""
import json
import os
from pathlib import Path
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parent.parent
ALLOWED = {
    'postgres': 'POSTGRES_DB POSTGRES_PASSWORD API_DB_PASSWORD WORKER_DB_PASSWORD KEYCLOAK_DB_PASSWORD',
    'migrate': 'DATABASE_URL ENCRYPTION_KEY',
    'db-grants': 'PGPASSWORD',
    'keycloak': 'PUBLIC_URL GOOGLE_CLIENT_ID GOOGLE_CLIENT_SECRET OIDC_CLIENT_SECRET KC_BOOTSTRAP_ADMIN_USERNAME KC_BOOTSTRAP_ADMIN_PASSWORD KC_DB_POOL_INITIAL_SIZE KC_DB_POOL_MIN_SIZE KC_DB_POOL_MAX_SIZE KC_DB KC_DB_URL KC_DB_USERNAME KC_DB_PASSWORD KC_HOSTNAME KC_HTTP_MANAGEMENT_HEALTH_ENABLED',
    'api': 'DATABASE_URL ENCRYPTION_KEY PUBLIC_URL OIDC_ISSUER OIDC_CLIENT_ID OIDC_CLIENT_SECRET DB_POOL_SIZE BILLING_MODE STRIPE_TEST_SECRET_KEY STRIPE_TEST_PRICE_ID STRIPE_TEST_PORTAL_CONFIGURATION ACTIVE_ACCOUNT_LIMIT REQUESTS_PER_MINUTE ADMISSION_PER_MINUTE AUTH_CONCURRENCY SSE_PER_GRANT JOBS_PER_ACCOUNT MEDIA_QUOTA_BYTES SENDS_PER_HOUR SENDS_PER_DAY',
    'worker': 'DATABASE_URL ENCRYPTION_KEY DB_POOL_SIZE ACTIVE_ACCOUNT_LIMIT JOBS_PER_ACCOUNT MEDIA_QUOTA_BYTES DATA_DIR',
    'caddy': 'DOMAIN AUTH_DOMAIN',
}

def dummy_env(root):
    values = {}
    for line in (ROOT / '.env.example').read_text().splitlines():
        if line and not line.startswith('#'):
            key, value = line.split('=', 1)
            values[key] = 'dummy-local-only' if 'CHANGE_ME' in value else value
    values.update(ENCRYPTION_KEY='07' * 32, POSTGRES_DATA_DIR=str(root / 'postgres'),
                  PROTOCOL_DATA_DIR=str(root / 'protocol'))
    return values

if __name__ == '__main__':
    with tempfile.TemporaryDirectory(prefix='whatsup-compose-check-') as directory:
        root = Path(directory)
        env_path = root / 'dummy.env'
        env_path.write_text(''.join(f'{k}={v}\n' for k, v in dummy_env(root).items()))
        # Clear ambient Compose interpolation variables; never inspect operator credentials.
        environment = {k: v for k, v in os.environ.items() if k not in dummy_env(root)}
        rendered = subprocess.check_output(['docker', 'compose', '--env-file', str(env_path),
                                            'config', '--format', 'json'], cwd=ROOT, env=environment)
        services = json.loads(rendered)['services']
        assert set(services) == set(ALLOWED)
        for name, allowed in ALLOWED.items():
            actual = set(services[name].get('environment', {}))
            assert actual == set(allowed.split()), (name, actual ^ set(allowed.split()))
        assert services['api']['environment']['DB_POOL_SIZE'] == '10'
        assert services['worker']['environment']['DB_POOL_SIZE'] == '10'
        assert services['keycloak']['environment']['KC_DB_POOL_MAX_SIZE'] == '20'
    print('Compose environment isolation and pool defaults passed (dummy credentials).')
