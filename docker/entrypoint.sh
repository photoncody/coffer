#!/bin/sh
# Starts Coffer as the user given by PUID/PGID (like linuxserver.io images).
#
# The container starts as root, makes sure the data folder belongs to
# PUID:PGID, then drops to that user. If the container is already started as
# another user (docker run --user / compose `user:`), Coffer just runs as it.
set -e

if [ "$(id -u)" != "0" ]; then
    exec coffer "$@"
fi

PUID="${PUID:-1000}"
PGID="${PGID:-1000}"
case "$PUID$PGID" in
    *[!0-9]*|'') echo "coffer: PUID and PGID must be numbers (got PUID=$PUID PGID=$PGID)" >&2; exit 78 ;;
esac
umask "${UMASK:-022}"

if [ "${1:-serve}" = "serve" ]; then
    data="${COFFER_DATA_PATH:-/data}"
    mkdir -p "$data"
    if [ "$(stat -c %u:%g "$data")" != "$PUID:$PGID" ]; then
        echo "coffer: giving $data to $PUID:$PGID"
        chown -R "$PUID:$PGID" "$data"
    fi

    echo "coffer: running as $PUID:$PGID (umask $(umask))"
fi

exec su-exec "$PUID:$PGID" coffer "$@"
