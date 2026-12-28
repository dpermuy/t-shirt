#!/bin/sh
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.

# Saves an encrypted copy of the sync database, and fails if something is wrong with it. Run it
# once a day. See README.md for how to set it up. It needs pg_dump, psql and age.
#
#     backup.sh FOLDER AGE_PUBLIC_KEY
#
# The connection comes from the service "t-shirt-sync" in ~/.pg_service.conf, and its password
# from ~/.pgpass, so that neither is among the arguments, which other programs can see.

set -eu
umask 077
folder=$1
recipient=$2
most_bytes=$((350 * 1024 * 1024))
export PGSERVICE=t-shirt-sync PGCONNECT_TIMEOUT=30

mkdir -p "$folder"
new=$folder/new.partial
file=$folder/sync-$(date -u +%Y-%m-%d).sql.age
trap 'rm -f "$new" "$new.failed"' EXIT

# A pipe only reports how its last command went, so a failed export leaves a mark.
{
    pg_dump --data-only --no-owner \
        --table=public.accounts --table=public.records \
        --table=auth.users --table=auth.identities || touch "$new.failed"
} | age --encrypt --recipient "$recipient" --output "$new"
if [ -e "$new.failed" ]; then
    echo "The sync database could not be exported" >&2
    exit 1
fi
mv "$new" "$file"

# Only backups made by this script, and only once there is a new one.
find "$folder" -maxdepth 1 -name 'sync-*.sql.age' -mtime +14 -exec rm -f {} +

size=$(psql --no-psqlrc --tuples-only --no-align \
    --command='select pg_database_size(current_database())')
if [ "$size" -gt "$most_bytes" ]; then
    echo "The sync database has $size bytes, which is close to the limit" >&2
    exit 2
fi
