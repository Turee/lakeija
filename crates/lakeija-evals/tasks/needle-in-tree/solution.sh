sed -i 's|echo \$(( \$1 - \$2 )) # broken|echo $(( $1 + $2 ))|' src/mod27/part33.sh
