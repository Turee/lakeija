awk '$3 == "ERROR" { n[$4]++ } END { for (c in n) print n[c], c }' app.log | sort -k1,1nr -k2,2 > report.txt
