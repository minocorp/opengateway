# proto test fixtures

No request in this directory was sent to a real API.

- `requests/`: what Claude Code 2.1.358 and Codex 0.180.0 sent to a fake vendor, cut down to a few tools, with long strings shortened, ids zeroed and pictures replaced by one pixel.
- `upstream/anthropic-*.sse`: copied from the Anthropic streaming docs. The thinking signature is truncated with `...` there. https://platform.claude.com/docs/en/build-with-claude/streaming
- `upstream/openai-responses-*.sse`: the docs give one example per event, so the examples are chained; ids and `sequence_number` do not line up. https://developers.openai.com/api/reference/resources/responses/streaming-events
