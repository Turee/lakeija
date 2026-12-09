## MODIFIED Requirements

### Requirement: The run's own commands

The run SHALL register `apply-patch` (with its second name `apply_patch`) and `git` in its
shell besides `finish`. Its system prompt SHALL teach `apply-patch` with a short git diff
example and no envelope, mention `git apply`, and name `git` as the real git for reading
history. A host command of the same name given by the embedding host SHALL replace them;
`finish` SHALL still replace any host command of its name.

#### Scenario: The run's shell has the commands

- **WHEN** a scripted model runs `apply-patch` with a git diff adding a file and then `finish done added`
- **THEN** the file exists in the project and the outcome is `done`

#### Scenario: The prompt teaches git diffs

- **WHEN** a run starts
- **THEN** the first request's system prompt holds `apply-patch <<'EOF'`, `diff --git a/`, `--- a/`, `+++ b/`, `@@ -`, `/dev/null` and `git apply`, says line numbers may be approximate, and does not hold `*** Begin Patch`

#### Scenario: A host's git replaces the run's

- **WHEN** the embedding host registers its own command named `git` and the model runs `git status`
- **THEN** the host's command answers
