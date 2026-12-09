[ -f report.txt ] || { echo "no report.txt"; exit 1; }
want='20 E42
4 E05
4 E09
4 E17'
got=$(awk 'NF { print $1, $2 }' report.txt)
[ "$got" = "$want" ] || { echo "report.txt is wrong; got:"; cat report.txt; exit 1; }
