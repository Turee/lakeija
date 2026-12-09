mkdir -p src
for d in $(seq -w 1 40); do
    mkdir -p "src/mod$d"
    for f in $(seq -w 1 50); do
        cat > "src/mod$d/part$f.sh" <<EOF
# module $d part $f
combine_${d}_${f}() {
    echo \$(( \$1 + \$2 ))
}
EOF
    done
done
sed -i 's|echo \$(( \$1 + \$2 ))|echo $(( $1 - $2 )) # broken|' src/mod27/part33.sh
