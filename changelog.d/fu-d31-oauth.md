---
section: Added
---
- FU-d/31 MCP servers whose sign-in offers no automatic registration can be signed in to with a client you registered yourself (`mcp.servers.<name>.oauth`: client id, client secret kept in the keychain, callback port). A server that refuses a call for too little access shows "Needs more access", and Sign in again asks for the missing scopes.
- A project's `.mcp.json` or a plugin that names a sign-in client (`oauth`) is now told the field is ignored.
