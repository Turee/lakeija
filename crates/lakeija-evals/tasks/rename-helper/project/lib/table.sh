. "$(dirname "${BASH_SOURCE[0]}")/format.sh"

table() {
    # table K=V...: one fmt_row per pair
    local pair
    for pair in "$@"; do
        fmt_row "${pair%%=*}" "${pair#*=}"
    done
}
