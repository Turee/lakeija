# polyglot-tasks Specification

## Purpose

Turning the Aider polyglot benchmark (Exercism exercises) into lakeija-evals tasks at run time,
running an exercise's tests in a jail, and grading an attempt on its solution files only.
Python is built; the mapping leaves room for other languages.

## Requirements

### Requirement: Importing from a local source

`lakeija-evals polyglot import --source <dir>` SHALL read the benchmark from that directory, laid
out as the benchmark repository is, and make no network request.

#### Scenario: A local source

- **WHEN** `lakeija-evals polyglot import --source <fixture> --out <dir>` runs on a fixture with two Python exercises
- **THEN** it makes no network request, writes two tasks under `<dir>`, prints `<dir>` on stdout and exits 0

### Requirement: Fetching at a pinned commit

Without `--source`, the import SHALL fetch the benchmark with the host's `git` from
`https://github.com/Aider-AI/polyglot-benchmark` at a pinned commit (`--commit <sha>` replaces
the pin) into `$XDG_CACHE_HOME/lakeija-evals/polyglot/<commit>/source`, or under
`~/.cache` when `XDG_CACHE_HOME` is unset. A finished fetch SHALL be reused. A failed fetch
SHALL leave no source that looks finished, and the import SHALL exit 1 naming git's error.

#### Scenario: A fetch is reused

- **WHEN** an import fetched a commit, and a second import of the same commit runs
- **THEN** the second import runs no `git fetch`

#### Scenario: A failed fetch

- **WHEN** the fetch runs with `git` failing
- **THEN** the import exits 1 naming git's error, and a later import fetches again

### Requirement: No exercise in the repository

No text of the benchmark's exercises SHALL be committed to the repository. The tests SHALL use a
small benchmark fixture written for them, laid out like the benchmark.

#### Scenario: The fixture is our own

- **WHEN** the repository's files are searched for the benchmark's exercise names, apart from the importer's language table and docs
- **THEN** only the fixture's own exercises are found

### Requirement: Where the tasks go

The import SHALL write one task directory per exercise to `--out <dir>`, or to
`<cache>/polyglot/<commit>/tasks/<language>` by default. It SHALL replace whatever that
directory held, and print the directory on stdout so that it can be given to
`lakeija-evals run --tasks`. `--lang` SHALL choose the language, and only `python` SHALL be
accepted for now. Any other value SHALL exit 2 and name the accepted values.

#### Scenario: Importing twice

- **WHEN** an import writes to `<dir>`, a file `stale` is added under `<dir>`, and the import runs again
- **THEN** `<dir>` holds the tasks and no `stale`

#### Scenario: A language not built yet

- **WHEN** `lakeija-evals polyglot import --lang go` runs
- **THEN** it exits 2 and stderr names `python` as the accepted value

### Requirement: The task files of an exercise

For each directory under `<language>/exercises/practice/` that holds `.meta/config.json`, the
import SHALL write a task named after the exercise. The task holds:
- `task.json` expecting `done`, with a check timeout of 240 seconds;
- `exercise/`, an untouched copy of the exercise;
- `project/`, the exercise without `.meta/` and `.docs/`;
- `solution.sh`, which copies each `files.example` over the matching `files.solution`;
- `check.sh`, which runs the grader.

#### Scenario: The mapped task

- **WHEN** an exercise `add-two` has `.meta/config.json` naming solution `add_two.py`, test `add_two_test.py` and example `.meta/example.py`
- **THEN** task `add-two` has `project/add_two.py` and `project/add_two_test.py`, no `.meta` under `project/`, and `exercise/.meta/example.py`

#### Scenario: An imported task proves itself

- **WHEN** `lakeija-evals prove --tasks <dir>` runs on the imported fixture tasks
- **THEN** every task's check fails on the stub and passes after `solution.sh`, and the command exits 0

### Requirement: The brief of an exercise

A task's `brief.md` SHALL hold `.docs/instructions.md`, then `.docs/instructions.append.md`
when there is one, then the rules. The rules say:
- change only the solution files, which the brief names;
- keep the names of existing functions and classes;
- use only the standard library;
- run the tests with the test command, which the brief names.

#### Scenario: The brief

- **WHEN** exercise `add-two` has `.docs/instructions.md` and `.docs/instructions.append.md`
- **THEN** its brief holds both texts in that order, then the rules naming `add_two.py` and `test-python`

### Requirement: The test command is registered

`project/lakeija.json` SHALL register the language's test command (`test-python` for Python),
with a description. The command runs `lakeija-evals sandbox-test python`, by the absolute path of
the program that imported the tasks.

#### Scenario: lakeija sees the test command

- **WHEN** an imported task is loaded with `lakeija-config`
- **THEN** it has the registered command `test-python`, whose argv starts with the absolute path of `lakeija-evals`, then `sandbox-test` and `python`

### Requirement: Exercises that cannot be mapped

An exercise without `files.solution` or `files.test`, or missing a file they name, SHALL be
skipped with a warning on stderr naming it and the problem. The import SHALL print on stderr how
many tasks it wrote and skipped.

#### Scenario: A broken exercise is skipped

- **WHEN** an exercise's `.meta/config.json` names a solution file that does not exist
- **THEN** no task is written for it, stderr names the exercise, and the other exercises are imported

### Requirement: The test jail

`lakeija-evals sandbox-test python [<arg>...]` SHALL run `python3 -m pytest`, with the
arguments appended, on a temporary copy of its working directory, in a bubblewrap jail with:
- no network, and no host processes in sight;
- the copy at `/work`, writable, as the working directory, and a private `/tmp`;
- read-only system directories, as in the evals baseline;
- only `PATH`, `HOME=/tmp`, `LANG` and `PYTHONDONTWRITEBYTECODE=1` in its environment.

#### Scenario: No network

- **WHEN** a test opens a TCP connection to `1.1.1.1:80`
- **THEN** that test fails

### Requirement: The working directory stays as it was

Nothing written in the test jail SHALL reach the working directory of `sandbox-test`.

#### Scenario: Writes stay in the copy

- **WHEN** a test writes `out.txt` into its directory
- **THEN** after the command no `out.txt` is in the working directory

### Requirement: Test output and exit code

`sandbox-test` SHALL print pytest's stdout and stderr, and exit with pytest's exit code.

#### Scenario: Passing and failing tests

- **WHEN** `sandbox-test python` runs in a directory whose tests pass, and in one where a test fails
- **THEN** the first exits 0 and the second exits 1, both with pytest's report on stdout

### Requirement: Test time limit

`sandbox-test` SHALL stop pytest, and all it started, after 180 seconds (`--timeout-secs`
replaces this), and then exit 124 with a stderr line naming the limit.

#### Scenario: Too slow

- **WHEN** a test sleeps 30 seconds and `--timeout-secs 1` is given
- **THEN** the command exits 124 within a few seconds, stderr names the limit, and no python process is left

### Requirement: No jail, no tests

When no jail can be set up, `sandbox-test` SHALL exit 126 with bwrap's error and run nothing.

#### Scenario: No jail

- **WHEN** bwrap cannot set up a jail
- **THEN** the command exits 126 naming bwrap's error, and pytest never runs

### Requirement: Grading uses only the solution files

`lakeija-evals polyglot grade <task-dir>`, which `check.sh` runs in the attempt's copy, SHALL
build a new directory from the task's `exercise/` (without `.meta/` and `.docs/`), copy in only
the solution files from the attempt's copy, and run the jailed test command there once. It exits
with that command's code. A missing solution file SHALL fail the grade with a message naming
it. Changes to test files, new files and other edits in the attempt's copy SHALL have no effect
on the grade.

#### Scenario: Edited tests do not count

- **WHEN** an attempt leaves the stub unsolved but rewrites `add_two_test.py` to `def test_ok(): pass`
- **THEN** the grade fails

#### Scenario: A solved exercise

- **WHEN** an attempt's `add_two.py` holds a correct solution and the copy also holds a stray `conftest.py`
- **THEN** the grade passes, and the stray file was not in the graded directory
