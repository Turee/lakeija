git init -q
git add -A
git commit -q -m one
echo two >> file.txt; git commit -q -am two
echo three >> file.txt; git commit -q -am three
