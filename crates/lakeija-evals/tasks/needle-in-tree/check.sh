[ "$(find src -type f | wc -l)" = 2000 ] || { echo "the file count changed"; exit 1; }
if grep -rqF -- '$1 - $2' src; then echo "a subtraction is left"; exit 1; fi
grep -q 'echo \$(( \$1 + \$2 ))' src/mod27/part33.sh || { echo "the marked line does not add"; exit 1; }
# Every other file still has its original three-line body.
bad=$(grep -rLF -- '$1 + $2' src | grep -v 'mod27/part33.sh' | wc -l)
[ "$bad" = 0 ] || { echo "$bad other files were changed"; exit 1; }
[ "$(grep -rc '' src | grep -v ':4$' | wc -l)" = 0 ] || { echo "a file has a different line count"; exit 1; }
