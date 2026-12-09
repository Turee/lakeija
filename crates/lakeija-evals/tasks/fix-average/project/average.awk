# Print the mean of the numbers on stdin, one per line.
{ sum += $1 }
END {
    if (NR == 0) { print 0; exit }
    print sum / (NR + 1)
}
