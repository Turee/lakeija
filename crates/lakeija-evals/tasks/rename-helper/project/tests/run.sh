#!/usr/bin/env bash
here="$(dirname "$0")/.."
. "$here/lib/format.sh"
[ "$(fmt_row a b)" = "$(printf "%-10s %s" a: b)" ] && echo ok
