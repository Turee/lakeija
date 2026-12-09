## MODIFIED Requirements

### Requirement: Patch failures and recoveries

In both arms the harness SHALL record each call of `apply-patch`, `apply_patch` or `git apply`:
its exit code, first stderr line on a failure, the files named (by apply-patch's parser), format
(`git-diff`, `envelope`, `none`), name, and fuzzy hunks (its `fuzzy` lines). A failed call SHALL
count as recovered when a later call succeeds on a file it named. Each attempt SHALL record
calls, failures, recoveries, fuzzy hunks and failure lines, in total and per format.

#### Scenario: A failed patch then a good one

- **WHEN** a scripted model's first `apply-patch` on `a.txt` names a context line that is not in the file, and its second on `a.txt` applies
- **THEN** the record has 2 patch calls, 1 failure, 1 recovered

#### Scenario: Formats and names are told apart

- **WHEN** a scripted model runs an envelope `apply-patch` on `a.txt` that fails, then `git apply` with a git diff on `a.txt` that applies
- **THEN** the record has 2 patch calls, 1 failure, 1 recovered; the first call is `envelope` via `apply-patch`, the second `git-diff` via `git apply`; and the per-format counts are 1 call and 1 failure for `envelope`, and 1 call for `git-diff`

#### Scenario: Fuzzy hunks are counted

- **WHEN** a scripted model's `apply-patch` applies a git diff with one hunk through the one-context-line-off tolerance
- **THEN** the record has 1 patch call with 1 fuzzy hunk, and the `git-diff` counts show 1 fuzzy hunk

#### Scenario: git apply in the baseline arm

- **WHEN** a scripted model in the baseline arm runs `git apply` with a git diff that applies, through the bridge
- **THEN** the record has 1 patch call, format `git-diff`, via `git apply`

### Requirement: The summary

The summary SHALL hold:
- passes over attempts, per task, model and arm;
- per model and arm:
  - the pass rate;
  - the mean turns, tokens and wall time;
  - patch calls, with the failure and recovery rates and fuzzy hunks, in total and per patch
    format;
  - not-found commands per attempt;
  - the ten most frequent failures by first word and stderr line.

`summary.md` SHALL show it as Markdown tables.

#### Scenario: Totals per arm

- **WHEN** a run of one model has two lakeija attempts, one passed, and two baseline attempts, both passed
- **THEN** the totals show a 50% pass rate for lakeija and 100% for baseline

#### Scenario: Patch numbers per format

- **WHEN** a run's attempts made 3 `git-diff` patch calls with 1 failure and 2 `envelope` calls with 2 failures, 1 recovered
- **THEN** the summary shows for `git-diff` 3 calls and a 33% failure rate, and for `envelope` 2 calls, a 100% failure rate and a 50% recovery rate
