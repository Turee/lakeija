<!-- broodmother -->
## broodmother

This project is run by broodmother. Its ways of working come from the broodmother plugin's skills, not from copies in this repository.

- Changes go through OpenSpec: `openspec/` holds the specs and the open changes.
- Questions for the operator: the broodmother:asking-the-operator skill (on hawkeye when `broodmother hawkeye status` says it is on, else in your pane).
- Decisions and facts go to the memory (`broodmother memory remember`, the broodmother:memory skill). If this project has a wiki, this file says where it lives, how it is served and how it is indexed (the broodmother:wiki skill); search it with `broodmother wiki search`.

Setup confirmed 2026-12-08: a, keep the defaults (default branch main, runner theswarm, no checks yet, changes through OpenSpec with a PR the operator merges, forge GitHub with gh, no wiki).
