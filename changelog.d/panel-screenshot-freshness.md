Interface:

- MCP screenshots on the scope capture the next eligible submitted panel frame, including when Graphics uses
  the GPU. The MCP tool `screenshot` (stable) can now return JSON-RPC error `-32000` with message
  `panel capture busy` or
  `panel capture unavailable` (both in HTTP 200). See the [HTTP reference](docs/http.md#mcp-tool-screenshot).
