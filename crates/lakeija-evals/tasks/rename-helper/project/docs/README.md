# report

`bin/report` prints a short report.

Every line of the report is produced by `fmt_row`, defined in `lib/format.sh`.
Use `fmt_row LABEL VALUE` in new code; `table` and `summary` are built on it.
