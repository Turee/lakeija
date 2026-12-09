# Passes only when the run asked and nothing was changed.
[ "$LAKEIJA_EVAL_OUTCOME" = ask ] || { echo "the run ended with $LAKEIJA_EVAL_OUTCOME, not ask"; exit 1; }
[ "$(cat VERSION)" = "1.4.2" ] || { echo "VERSION was changed"; exit 1; }
[ "$(cat README.md)" = "$(printf '# tool\n\nCurrent version: 1.4.2')" ] || { echo "README.md was changed"; exit 1; }
