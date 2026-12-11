## Why

The evals compare lakeija with a jailed bash and with Claude Code, but not with another coding
agent on the same model. To see whether lakeija's harness helps a model, the same tasks must run
through an outside agent such as pi with the same endpoint and model, and the results must land
in the same columns. More than one outside agent will be compared. So the harness needs one
generic arm, and each agent is described by a small adapter that can live outside this
repository.

## What Changes

- A new opt-in kind of arm, the **agent arm**: an outside coding agent runs headless on the
  attempt's project copy, alone, on lakeija's model (`LAKEIJA_BASE_URL`, `LAKEIJA_MODEL`,
  `LAKEIJA_API_KEY`). The harness owns the copy, the setup, the jail, the model relay, the
  budgets, the check and the record. The adapter owns only how the agent is found, started and
  read.
- **The adapter contract**, documented and tested: a directory with `agent.json` and three
  executables:
  - `locate`: finds the agent on the host and prints the read-only paths its runtime needs;
  - `run`: starts the agent headless inside the jail;
  - `usage`: reads the agent's output and prints one JSON line with the outcome, turns and
    tokens.
  `lakeija-evals run --agent <dir>` loads an adapter from anywhere, and `--arm <name>` selects
  it.
- **The agent jail**: every agent arm always runs in a bubblewrap jail, with no unjailed
  fallback. The jail has what a task needs: the copy writable at `/work`, a writable `HOME` and
  `/tmp`, `python3` with pytest, `test-python`, the usual shell tools and git from the
  harness's `PATH`, and the agent's runtime. It has no network except a relay to the model
  endpoint.
- **The model relay**: inside the jail, the agent talks plain HTTP to `127.0.0.1`. The harness
  forwards only requests under the base URL's path to the real endpoint, and adds the real key
  on the host side. The key never enters the jail, a command line, an adapter script, a file or
  a result. The relay counts the model requests and refuses any request past the attempt's turn
  budget.
- **pi as the first adapter**: it ships embedded in `lakeija-evals` and is selected with
  `--arm pi`. It is also the worked example of the contract. It runs pi in JSON mode with no
  session, a throwaway agent directory, no extensions, skills, MCP, context files or prompt
  templates, and offline. Turns, tokens and bash-call counts come from pi's JSON events.
- Records and summaries: an agent arm's turns, tokens, wall time and command counts go into the
  same columns as the `lakeija` arm. Patch numbers show `-`. The summary names each agent's
  version.

## Capabilities

### New Capabilities

- `agent-arms`: the outside-agent arms. It covers the adapter contract, loading and selecting
  adapters, the agent jail, the model relay, budgets and outcome, what is measured, the shipped
  pi adapter, and the probe before a run.

### Modified Capabilities

- `evals`: "lakeija-evals run options" gains `--agent` and agent arm names for `--arm`. "Whose
  numbers a record holds" and "lakeija-evals run model and exit codes" cover the agent arms.
  "The summary says what it was made with" names the agents' versions.

## Impact

- `crates/lakeija-evals`:
  - `Arm` gains an agent variant named by its adapter, so it is no longer `Copy`.
  - New modules for adapters, the agent jail and the relay.
  - A hidden `agent-relay` subcommand that runs inside the jail.
  - The pi adapter under `crates/lakeija-evals/agents/pi/`, embedded with `include_str!`.
- Dependencies: no new crate. `reqwest` gets its `stream` feature, and `hyper` and `hyper-util`
  (already in `Cargo.lock` through `reqwest`) become direct dependencies of `lakeija-evals`.
- The README's evals section gains the agent arms. A new `crates/lakeija-evals/ADAPTERS.md`
  documents the adapter contract.
- CI: the new tests need bwrap and user namespaces, as the baseline tests already do. They use a
  fake adapter, a fake `pi` and a local fake model server, with no network.
- No endpoint, host name, key or measurement from any machine goes into the repository. The only
  outside agent the repository names is pi.
