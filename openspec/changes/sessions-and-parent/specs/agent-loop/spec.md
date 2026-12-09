## ADDED Requirements

### Requirement: Message events

Through the progress callback, the run SHALL report the conversation it starts from as one
event before the first model request, then each message as the loop adds it, so that a host can
persist the transcript while the run goes on.

#### Scenario: Messages reported as they are added

- **WHEN** a run ends after one `bash` call and a `finish`
- **THEN** the starting conversation followed by the message events, in order, equals the result's transcript

### Requirement: Resume a transcript

The agent library SHALL expose a resume function that takes the brief, an earlier transcript, a
message from the parent, the model port and the run settings, and continues that conversation as
the sessions capability says. The run then goes on like a new run, with budgets counted from
zero. The conversation it reports as its start SHALL be the whole prepared conversation.

#### Scenario: Answering an ask

- **WHEN** a transcript that ended with `finish ask which port?` is resumed with `8080`, and the fake model then runs `finish done using 8080`
- **THEN** the first request holds the earlier conversation and a last user message containing `8080`, and the result is `done` with turns 1

#### Scenario: More budget

- **WHEN** a run ended `budget_exhausted` after 2 turns with `max_turns` 2, and it is resumed with `continue` and `max_turns` 2
- **THEN** the model gets up to 2 more requests

#### Scenario: Current commands in the prompt

- **WHEN** a transcript is resumed with settings that register a command the first run did not have
- **THEN** the first request's system prompt lists that command, and no other system message is in the request
