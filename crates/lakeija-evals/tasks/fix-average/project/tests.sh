#!/usr/bin/env bash
# The project's tests: each case is an input and the expected mean.
fail=0
run() {
    got=$(printf '%s\n' $1 | awk -f average.awk)
    if [ "$got" != "$2" ]; then echo "FAIL: [$1] expected $2, got $got"; fail=1; fi
}
run "4" 4
run "2 4 6" 4
run "10 20" 15
[ $fail = 0 ] && echo "3 passed"
exit $fail
