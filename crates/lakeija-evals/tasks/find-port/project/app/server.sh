#!/usr/bin/env bash
# Load the defaults, then the environment's file if there is one.
here="$(dirname "$0")/.."
set -a
. "$here/conf/server.defaults"
[ -n "$APP_ENV" ] && . "$here/conf/$APP_ENV.env"
echo "listening on $host:$port"
