. "$(dirname "${BASH_SOURCE[0]}")/format.sh"

summary() {
    fmt_row "files" "$1"
    fmt_row "lines" "$2"
}
