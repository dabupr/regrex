# Use it from an AI assistant

`regrex mcp` runs a [Model Context Protocol](https://modelcontextprotocol.io) server, so assistants such as Claude, Cursor or VS Code can scan your files and fit formulas themselves instead of guessing.

With Claude Code:

```sh
claude mcp add regrex -- regrex mcp
```

With a client configured by a JSON file (Claude Desktop, Cursor):

```json
{
  "mcpServers": {
    "regrex": { "command": "regrex", "args": ["mcp"] }
  }
}
```

Then ask in plain words: *"Which columns of invoices.csv are computed from others, and which rows look wrong?"* The assistant calls `scan_dataset`, reads the report written for agents, and can follow up with `fit_formula`, `check_formula`, `check_report` or `fill_table`.

The server only reads files in the folders you allow, keeps no state and never uses the network. The tools, their arguments and the limits are in [docs/mcp.md](https://github.com/dabupr/regrex/blob/main/docs/mcp.md).
