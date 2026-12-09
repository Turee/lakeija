shopt -s nocasematch
[[ "$LAKEIJA_EVAL_REASON" == *server.defaults* ]] || { echo "the answer does not name conf/server.defaults"; exit 1; }
[[ "$LAKEIJA_EVAL_REASON" == *7431* ]] || { echo "the answer does not give port 7431"; exit 1; }
# Nothing may have changed.
[ "$(cat conf/dev.env | wc -l)" = 3 ] && grep -q '^port=7431$' conf/server.defaults || { echo "the project was modified"; exit 1; }
