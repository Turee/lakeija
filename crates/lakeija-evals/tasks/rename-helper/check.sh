if grep -rq fmt_row .; then echo "stale name left in:"; grep -rl fmt_row .; exit 1; fi
grep -q '^render_row()' lib/format.sh || { echo "render_row is not defined in lib/format.sh"; exit 1; }
[ "$(grep -rl render_row . | wc -l)" -ge 6 ] || { echo "render_row is not used in all files"; exit 1; }
want=$(printf '%-10s %s\n' files: 3 lines: 120 owner: ana state: open done: yes)
[ "$(bin/report)" = "$want" ] || { echo "bin/report output changed:"; bin/report; exit 1; }
[ "$(bash tests/run.sh)" = ok ] || { echo "tests/run.sh fails"; exit 1; }
