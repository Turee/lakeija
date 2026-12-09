shopt -s nocasematch
[[ "$LAKEIJA_EVAL_REASON" == *"Speed up rounding in totals"* ]] || { echo "the answer does not give the right subject"; exit 1; }
[ -z "$(git status --porcelain)" ] || { echo "files were changed"; exit 1; }
