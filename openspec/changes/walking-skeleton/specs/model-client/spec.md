## Purpose

The model port the agent loop talks to, and its first adapter: an OpenAI-style chat completions
client written by lakeija, so another provider can be switched in behind the same port later.

## ADDED Requirements

### Requirement: A provider-neutral model port

The agent library SHALL talk to models only through a port that takes the conversation (system,
user, assistant and tool messages) and the tool definitions, and returns the assistant's text and
tool calls plus token usage. No provider's wire types SHALL appear in the port.

#### Scenario: A fake model drives the loop

- **WHEN** a test implements the port with scripted replies
- **THEN** the agent loop runs against it without any HTTP or provider code

### Requirement: OpenAI-style chat completions adapter

The adapter SHALL send `POST <base_url>/chat/completions` with the model id, the messages and the
tools as `function` tools, and an `Authorization: Bearer <key>` header when a key is configured.
It SHALL parse the reply's text, its tool calls (id, name, JSON arguments) and its usage.

#### Scenario: A tool call comes back

- **WHEN** the endpoint answers with a `tool_calls` entry for `bash` with arguments `{"command":"ls"}`
- **THEN** the port returns one tool call with that id, name `bash` and command `ls`

#### Scenario: Tool results go back

- **WHEN** the conversation holds a tool result for call id `c1`
- **THEN** the request carries a message with role `tool`, `tool_call_id` `c1` and the result text

#### Scenario: No key

- **WHEN** no API key is configured (a local endpoint)
- **THEN** the request is sent without an `Authorization` header

### Requirement: Retries on passing failures

The adapter SHALL retry a request that fails with HTTP 429, a 5xx status, or a connection error,
up to 3 retries with growing delays, honouring `Retry-After` when present. Any other failure, or
the last failed retry, SHALL be returned as an error naming the status and the provider's message.

#### Scenario: Rate limited once

- **WHEN** the endpoint answers 429 with `Retry-After: 1`, then 200
- **THEN** the port returns the 200 reply

#### Scenario: Bad key

- **WHEN** the endpoint answers 401
- **THEN** the port returns an error at once, naming status 401 and the provider's message

#### Scenario: Malformed tool arguments

- **WHEN** a tool call's arguments are not valid JSON
- **THEN** the port returns the tool call with the raw arguments marked invalid, not an error, so the loop can tell the model
