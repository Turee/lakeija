git init -q
c() { git add -A; git commit -q -m "$1"; }
printf '[server]\nport = 8000\nmode = plain\n' > config.ini; echo 'run() { echo plain; }' > app.sh; c "Initial config"
printf '[server]\nport = 8000\nmode = plain\n[cache]\nsize = 10\n' > config.ini; c "Add cache"
printf '[server]\nport = 8080\nmode = fast\n[cache]\nsize = 10\n' > config.ini; echo 'run() { echo fast; }' > app.sh; c "Go fast"
printf '[server]\nport = 8080\nmode = fast\n[cache]\nsize = 64\n[log]\nlevel = debug\n' > config.ini; c "Bigger cache and logging"
printf '[server]\nport = 9999\nmode = fast\n[log]\nlevel = trace\n' > config.ini; c "Experiment"
printf '[server]\nport = 9999\nmode = fast\n[log]\nlevel = trace\n# todo\n' > config.ini; echo 'run() { echo fast; echo done; }' > app.sh; c "Notes"
