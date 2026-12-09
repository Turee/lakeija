# Eval summary

## Made with

- Arms: lakeija
- Models: small
- Repeats per task: fix-it 2, write-it 2
- Host tools (this run): GNU bash, version 5.2.37(1)-release; python3 on the jail's PATH: yes; perl: no; bwrap: bubblewrap 0.11.0

## Passes per task

| task | small / lakeija |
|---|---|
| fix-it | 1/2 |
| write-it | 2/2 |

## Totals

| model | arm | pass rate | mean turns | mean tokens | mean wall time | patch calls | patch failures | patch recoveries | fuzzy hunks | not found per attempt | harness errors |
|---|---|---|---|---|---|---|---|---|---|---|---|
| small | lakeija | 75% (3/4) | 4.0 | 1200 | 2.5s | 3 | 1 (33%) | 1 (100%) | 0 | 0.50 | 0 |

## Most frequent failures

### small / lakeija

| count | command | stderr |
|---|---|---|
| 4 | rev | rev: command not found |
