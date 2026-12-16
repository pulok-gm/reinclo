#!/usr/bin/env bash
set -euo pipefail

DB_URL="${DATABASE_URL:-sqlite://data/reinclo.db}"
DB_PATH="${DB_URL#sqlite://}"
BACKUP_DIR="${DATABASE_BACKUP_DIR:-data/backups}"
RETENTION_DAYS="${DATABASE_BACKUP_RETENTION_DAYS:-14}"

mkdir -p "$BACKUP_DIR"

if [[ ! -f "$DB_PATH" ]]; then
  echo "Database file not found: $DB_PATH" >&2
  exit 1
fi

if ! command -v sqlite3 >/dev/null 2>&1; then
  echo "sqlite3 is required for consistent backups" >&2
  exit 1
fi

stamp="$(date -u +%Y%m%dT%H%M%SZ)"
backup="$BACKUP_DIR/reinclo-$stamp.db"

sqlite3 "$DB_PATH" ".backup '$backup'"
find "$BACKUP_DIR" -maxdepth 1 -type f -name 'reinclo-*.db' -mtime "+$RETENTION_DAYS" -delete

echo "Database backup created: $backup"
