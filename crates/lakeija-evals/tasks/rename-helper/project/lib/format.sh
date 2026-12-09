# Formatting helpers.

# fmt_row LABEL VALUE: print one aligned "label: value" row.
fmt_row() {
    printf '%-10s %s\n' "$1:" "$2"
}
