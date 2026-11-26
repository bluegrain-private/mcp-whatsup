#!/bin/sh
set -eu
psql -v ON_ERROR_STOP=1 --username "$POSTGRES_USER" --dbname "$POSTGRES_DB" --set=api_password="$API_DB_PASSWORD" --set=worker_password="$WORKER_DB_PASSWORD" --set=keycloak_password="$KEYCLOAK_DB_PASSWORD" <<'SQL'
CREATE ROLE whatsup_api LOGIN NOSUPERUSER NOBYPASSRLS PASSWORD :'api_password';
CREATE ROLE whatsup_worker LOGIN NOSUPERUSER BYPASSRLS PASSWORD :'worker_password';
CREATE ROLE whatsup_keycloak LOGIN NOSUPERUSER NOBYPASSRLS PASSWORD :'keycloak_password';
CREATE DATABASE keycloak OWNER whatsup_keycloak;
SQL
