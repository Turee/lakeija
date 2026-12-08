# model-client Specification

## Purpose

The model port the agent loop talks to, with its first two adapters: an OpenAI-style chat
completions client written by lakeija, and a scripted fake so the loop is tested without a network.

## Requirements

### Requirement: A provider-neutral model port

The agent library SHALL talk to models only through a port that takes the conversation (system,
user, assistant and tool messages) and the tool definitions, and returns the assistant's text and
tool calls plus token usage. No provider's wire types SHALL appear in the port.

#### Scenario: Port types only

- **WHEN** the loop builds a request and reads a reply
- **THEN** it uses only lakeija's own message, tool-call and usage types

### Requirement: A scripted fake model

The library SHALL provide a fake adapter of the port that returns scripted replies in order and
records every request it received, for tests of the loop and of hosts.

#### Scenario: Scripted replies

- **WHEN** the fake is scripted with a `bash` call and then a text reply
- **THEN** the first request gets the `bash` call, the second the text, and both requests can be inspected afterwards

#### Scenario: Script runs out

- **WHEN** the fake is asked for more replies than were scripted
- **THEN** it returns a model error saying the script is exhausted

### Requirement: OpenAI-style chat completions adapter

The adapter SHALL send `POST <base_url>/chat/completions` with the model id, the messages and the
tools as `function` tools, and an `Authorization: Bearer <key>` header when a key is set. It SHALL
parse the reply's text, its tool calls (id, name, arguments) and its usage.

#### Scenario: A tool call comes back

- **WHEN** the endpoint answers with a `tool_calls` entry for `bash` with arguments `{"command":"ls"}`
- **THEN** the port returns one tool call with that id, name `bash` and command `ls`

#### Scenario: Tool results go back

- **WHEN** the conversation holds a tool result for call id `c1`
- **THEN** the request carries a message with role `tool`, `tool_call_id` `c1` and the result text

#### Scenario: No key

- **WHEN** no API key is set (a local endpoint)
- **THEN** the request is sent without an `Authorization` header

#### Scenario: Malformed tool arguments

- **WHEN** a tool call's arguments are not valid JSON
- **THEN** the port returns the tool call with the raw arguments marked invalid, not an error, so the loop can tell the model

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
