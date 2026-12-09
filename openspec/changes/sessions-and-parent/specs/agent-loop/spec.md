## ADDED Requirements

### Requirement: Run in a session

The agent library SHALL run a new session's brief through the session port. It SHALL record the
conversation it starts from before the first model request, each message as the loop adds it,
and the result when the run ends. The result SHALL carry the session's id. A failure to record a
message or the end SHALL NOT end the run: it is reported once as a warning event.

#### Scenario: The transcript is the session's

- **WHEN** a run in an in-memory session ends after one `bash` call and a `finish`
- **THEN** the session's transcript equals the result's transcript, and the result's `session` is the session's id

#### Scenario: A store that fails to write

- **WHEN** the session's append fails on every message
- **THEN** the run still ends with the model's outcome, and exactly one warning event was reported

### Requirement: Resume a session

The agent library SHALL expose a resume function that takes a session, a message from the parent,
the model port and the run settings, and continues the session's transcript as the sessions
capability says. The run then goes on like a new run, with budgets counted from zero, and is
recorded in the session like a new run.

#### Scenario: Answering an ask

- **WHEN** a session that ended with `finish ask which port?` is resumed with `8080`, and the fake model then runs `finish done using 8080`
- **THEN** the first request holds the earlier conversation and a last user message containing `8080`, and the result is `done` with turns 1

#### Scenario: More budget

- **WHEN** a session ended `budget_exhausted` after 2 turns with `max_turns` 2, and it is resumed with `continue` and `max_turns` 2
- **THEN** the model gets up to 2 more requests, and `/task/budget` shows 2 turns as the limit

#### Scenario: Current commands in the prompt

- **WHEN** a session is resumed with settings that register a command the first run did not have
- **THEN** the first request's system prompt lists that command, and no other system message is in the request
