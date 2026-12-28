---
section: Added
---
- FU-d/31-serve-http `imperium mcp-serve --http <port>` serves MCP over HTTP on 127.0.0.1 only, with a bearer token kept in a file only you can read, so HTTP-only clients and several clients at once can use Imperium on this computer. Off unless you pass `--http`; an agent that runs it is asked about every time.
