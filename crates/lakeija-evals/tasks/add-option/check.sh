out=$(bin/linecount sample.txt) || exit 1
want='Counting lines in sample.txt...
3 sample.txt'
[ "$out" = "$want" ] || { echo "default output changed: $out"; exit 1; }
for flag in --quiet -q; do
    [ "$(bin/linecount $flag sample.txt)" = "3 sample.txt" ] || { echo "$flag: wrong output"; exit 1; }
    [ "$(bin/linecount sample.txt $flag)" = "3 sample.txt" ] || { echo "$flag after the file: wrong output"; exit 1; }
done
bin/linecount --help | grep -q -- '--quiet' || { echo "usage does not mention --quiet"; exit 1; }
grep -q -- '--quiet' README.md || { echo "README does not mention --quiet"; exit 1; }
bin/linecount --bogus sample.txt >/dev/null 2>&1; [ $? = 2 ] || { echo "unknown options must still exit 2"; exit 1; }
