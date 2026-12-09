check() { [ "$(printf '%s\n' $1 | awk -f average.awk)" = "$2" ] || { echo "mean of [$1] is not $2"; exit 1; }; }
check "4" 4
check "2 4 6" 4
check "10 20" 15
check "1 2" 1.5
check "0 0 0 9" 2.25
check "" 0
grep -q 'average.awk' tests.sh || { echo "tests.sh no longer runs average.awk"; exit 1; }
