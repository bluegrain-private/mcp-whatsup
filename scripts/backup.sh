#!/usr/bin/env bash
set -euo pipefail
umask 077
cd "$(dirname "$0")/.."
set -a
source "${BACKUP_ENV_FILE:-.env}"
set +a
: "${BACKUP_STAGING_DIR:?set an existing encrypted staging directory}"
: "${BACKUP_AGE_RECIPIENT:?set an age public recipient}"
output=${1:?usage: scripts/backup.sh /path/to/backup.tar.age}
[[ ! -e "$output" ]] || { echo 'Backup output already exists' >&2; exit 1; }
command -v age >/dev/null
stage=''
partial=''
services=$(docker compose ps --status running --services)
running_services=()
while IFS= read -r service; do
  case "$service" in
    api|worker|keycloak) running_services+=("$service") ;;
  esac
done <<< "$services"
cleanup() {
  result=$?
  trap - EXIT
  [[ -z "$partial" ]] || rm -f -- "$partial"
  [[ -z "$stage" ]] || rm -rf -- "$stage"
  for service in "${running_services[@]}"; do
    docker compose start "$service" >/dev/null || result=1
  done
  exit "$result"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
stage=$(mktemp -d "$BACKUP_STAGING_DIR/whatsup-backup.XXXXXX")
partial=$(mktemp "$(dirname "$output")/.whatsup-backup.XXXXXX")
# Quiesce both protocol and identity writers for a consistent single-host backup.
docker compose stop api worker keycloak >/dev/null
docker compose exec -T postgres pg_dump -U postgres -d whatsup -Fc > "$stage/whatsup.dump"
docker compose exec -T postgres pg_dump -U postgres -d keycloak -Fc > "$stage/keycloak.dump"
tar -C "$PROTOCOL_DATA_DIR" -cf "$stage/protocol.tar" .
printf '%s\n' 'whatsup-backup-v1' > "$stage/FORMAT"
tar -C "$stage" -cf - . | age -r "$BACKUP_AGE_RECIPIENT" > "$partial"
sync -f "$partial"
ln -- "$partial" "$output"
rm -- "$partial"
partial=''
sync -f "$(dirname "$output")"
printf 'Encrypted backup saved to %s\n' "$output"
