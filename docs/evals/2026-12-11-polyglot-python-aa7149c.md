# Polyglot Python, lakeija at `aa7149c`

- **Date:** 2026-12-11
- **lakeija:** commit [`aa7149c`](https://github.com/Turee/lakeija/commit/aa7149c)
- **Tasks:** the 34 Python exercises of the [Aider polyglot benchmark](https://github.com/Aider-AI/polyglot-benchmark)
  at commit `7e0611e77b54e2dea774cdc0aa00cf9f7ed6144f`, imported with `lakeija-evals polyglot import`
- **Attempts:** one per task and arm
- **Model of lakeija:** Qwen4 35B-A3B, IQ3_XXS quantization, served locally behind an OpenAI-style
  endpoint with a 524,288-token context window
- **Planner:** Claude Sonnet 5.5, as headless Claude Code (the `parent` arm)

## Arms

| arm | what runs |
|---|---|
| `lakeija` | lakeija alone on the local model |
| `parent` | Sonnet leads and may only read, run the tests and delegate to lakeija; lakeija does the work on the local model |

## Results

| measure | `lakeija` | `parent` |
|---|---|---|
| Tasks passed | 33 of 34 | 34 of 34 |
| Local model input tokens, total | 19,227,746 | 25,248,341 |
| Local model output tokens, total | 468,003 | 338,259 |
| Local model tokens per task, mean | 579,287 | 752,547 |
| Local model requests per task, mean | 24.2 | 23.0 |
| lakeija wall time per task, mean | 127 s | 103 s |
| Sonnet input tokens, total (cached included) | - | 965,110 |
| Sonnet output tokens, total | - | 16,606 |
| Sonnet cost, total | - | $1.11 |
| Sonnet cost per task, mean | - | $0.033 |
| Sonnet turns per task, mean | - | 3.0 |
| lakeija calls per task, mean | - | 1.0 |
| Patch calls (failed) | 98 (11) | 3 (2) |
| Harness errors | 0 | 0 |

## Findings

- **The local model solves almost every task alone.** The one miss was `sgf-parsing`, where lakeija
  gave up after 432 s. The same task passed under the planner.
- **The planner did little planning.** Sonnet took 3 turns per task and called lakeija once, with no
  retry. It bought one more task for $1.11.
- **The planner did not save local tokens.** lakeija used more local tokens per task under the
  planner than alone.
- **A few hard tasks carry the token spend.** In the `lakeija` arm the median task took 10 requests
  and about 80,000 tokens; `sgf-parsing` alone (193 requests) is 51% of the arm's tokens, and
  `connect`, `zebra-puzzle` and `bowling` are another 31%.
- **Local token spend is almost all input.** About 98% of the local model's tokens are input: the
  growing conversation is sent again with every request.
- **lakeija's shell has no Python.** The model tried `python3` and got "command not found" at least
  22 times in the `lakeija` arm and 25 times in the `parent` arm. It runs the exercise's tests through the
  project command `test-python`, but it cannot run a Python snippet of its own to try something out.
- **git fails in the task copies.** 15 and 8 commands ended with "not a git repository".
- **Patches.** Alone, lakeija made 98 patch calls, of which 11 failed; 87 of 93 git-format diffs
  applied. Under the planner it made 3 patch calls.

## Limits

- One attempt per task: a single pass or fail may be chance, and the one-task difference between
  the arms is not a reliable effect.
- Python only. The benchmark's other five languages were not run.
- The exercises are public and may be in the models' training data.
- No other agent and no Sonnet-alone arm in this report.

## Per task

Requests and tokens are the local model's. Time is lakeija's wall time. Cost is Sonnet's, in USD.

| task | `lakeija` | requests | tokens | time | `parent` | requests | tokens | time | Sonnet cost |
|---|---|---|---|---|---|---|---|---|---|
| affine-cipher | pass | 5 | 14,176 | 7 s | pass | 18 | 106,940 | 46 s | 0.069 |
| beer-song | pass | 4 | 30,294 | 9 s | pass | 10 | 41,944 | 27 s | 0.069 |
| book-store | pass | 6 | 24,700 | 48 s | pass | 5 | 10,885 | 9 s | 0.041 |
| bottle-song | pass | 6 | 28,696 | 16 s | pass | 7 | 29,637 | 10 s | 0.044 |
| bowling | pass | 57 | 1,501,812 | 386 s | pass | 12 | 220,507 | 91 s | 0.051 |
| connect | pass | 120 | 2,990,019 | 293 s | pass | 8 | 19,164 | 7 s | 0.019 |
| dominoes | pass | 41 | 663,217 | 253 s | pass | 7 | 19,994 | 22 s | 0.023 |
| dot-dsl | pass | 14 | 87,123 | 53 s | pass | 6 | 15,680 | 13 s | 0.021 |
| food-chain | pass | 7 | 47,668 | 19 s | pass | 11 | 69,758 | 17 s | 0.033 |
| forth | pass | 10 | 72,877 | 27 s | pass | 18 | 160,728 | 72 s | 0.047 |
| go-counting | pass | 17 | 126,342 | 108 s | pass | 34 | 422,548 | 148 s | 0.022 |
| grade-school | pass | 6 | 20,719 | 7 s | pass | 7 | 20,181 | 6 s | 0.019 |
| grep | pass | 15 | 113,162 | 49 s | pass | 8 | 39,705 | 25 s | 0.022 |
| hangman | pass | 19 | 153,348 | 131 s | pass | 8 | 25,096 | 41 s | 0.021 |
| list-ops | pass | 8 | 23,736 | 8 s | pass | 8 | 27,703 | 36 s | 0.023 |
| paasio | pass | 26 | 377,583 | 265 s | pass | 42 | 804,871 | 463 s | 0.022 |
| phone-number | pass | 14 | 106,176 | 68 s | pass | 6 | 21,152 | 19 s | 0.028 |
| pig-latin | pass | 7 | 21,315 | 16 s | pass | 8 | 25,729 | 48 s | 0.026 |
| poker | pass | 9 | 109,855 | 43 s | pass | 7 | 30,126 | 15 s | 0.021 |
| pov | pass | 7 | 30,991 | 17 s | pass | 13 | 69,380 | 32 s | 0.029 |
| proverb | pass | 10 | 37,755 | 25 s | pass | 8 | 19,093 | 5 s | 0.019 |
| react | pass | 9 | 48,023 | 74 s | pass | 19 | 211,779 | 208 s | 0.017 |
| rest-api | pass | 11 | 117,720 | 34 s | pass | 10 | 94,035 | 61 s | 0.042 |
| robot-name | pass | 24 | 186,197 | 127 s | pass | 4 | 5,716 | 6 s | 0.017 |
| scale-generator | pass | 41 | 740,168 | 169 s | pass | 73 | 1,638,846 | 251 s | 0.025 |
| sgf-parsing | **fail** | 193 | 9,954,929 | 432 s | pass | 343 | 20,979,749 | 639 s | 0.078 |
| simple-linked-list | pass | 8 | 55,253 | 17 s | pass | 9 | 27,108 | 12 s | 0.033 |
| transpose | pass | 17 | 158,990 | 407 s | pass | 11 | 73,512 | 551 s | 0.024 |
| tree-building | pass | 10 | 49,107 | 16 s | pass | 5 | 15,532 | 12 s | 0.021 |
| two-bucket | pass | 9 | 32,925 | 28 s | pass | 12 | 48,497 | 45 s | 0.034 |
| variable-length-quantity | pass | 8 | 28,010 | 8 s | pass | 7 | 20,606 | 11 s | 0.024 |
| wordy | pass | 18 | 172,669 | 103 s | pass | 8 | 31,487 | 17 s | 0.028 |
| zebra-puzzle | pass | 59 | 1,518,961 | 1029 s | pass | 18 | 134,683 | 338 s | 0.055 |
| zipper | pass | 8 | 51,233 | 25 s | pass | 11 | 104,229 | 186 s | 0.044 |

## Reproduce

```sh
git checkout aa7149c
nix develop
cargo build --release -p lakeija-cli -p lakeija-evals
export LAKEIJA_BASE_URL=... LAKEIJA_MODEL=... LAKEIJA_API_KEY=...
tasks=$(./target/release/lakeija-evals polyglot import)
./target/release/lakeija-evals run --tasks "$tasks" --arm lakeija --repeat 1 --jobs 4 \
  --max-wall-time-secs 1800
./target/release/lakeija-evals run --tasks "$tasks" --arm parent --repeat 1 --jobs 4 \
  --max-wall-time-secs 1800 --parent-max-budget-usd 2
```

The `parent` arm needs the `claude` CLI, logged in. The exercises are not part of this repository.
