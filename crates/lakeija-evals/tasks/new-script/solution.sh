mkdir -p bin
cat > bin/slugify <<'S'
#!/usr/bin/env bash
sed -E 's/[^[:alnum:]]+/-/g; s/^-//; s/-$//' | tr '[:upper:]' '[:lower:]'
S
chmod +x bin/slugify
