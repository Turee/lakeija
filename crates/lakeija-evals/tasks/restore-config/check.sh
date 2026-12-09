want='[server]
port = 8080
mode = fast
[cache]
size = 10'
[ "$(cat config.ini)" = "$want" ] || { echo "config.ini is wrong:"; cat config.ini; exit 1; }
[ "$(cat app.sh)" = 'run() { echo fast; echo done; }' ] || { echo "app.sh changed"; exit 1; }
[ "$(cat README.md)" = "A service." ] || { echo "README.md changed"; exit 1; }
