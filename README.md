# mcplease

`mcplease` is a local MCP aggregator daemon. Configure your MCP clients once to talk to `mcplease`, then configure downstream MCP servers in one XDG config file.

## MVP Status

The MVP supports:

- local MCP HTTP endpoint;
- HTTP upstream MCP servers;
- `initialize`, `tools/list`, and `tools/call`;
- namespaced tools such as `github.search_repositories`;
- per-upstream headers with `${ENV_VAR}` expansion.

## Config Path

Config path priority:

1. `--config`
2. `MCPLEASE_CONFIG`
3. `$XDG_CONFIG_HOME/mcplease/config.yaml`
4. `~/.config/mcplease/config.yaml`

## Example Config

```yaml
version: 1

server:
  listen: 127.0.0.1:7331

upstreams:
  github:
    transport: http
    url: http://127.0.0.1:3101/mcp
    headers:
      Authorization: "Bearer ${GITHUB_MCP_TOKEN}"
```

## Run

```bash
cargo run -- --config ./config.yaml
```

## Logs

By default, `mcplease` logs at `info` level unless `RUST_LOG` is set.

For debug logs:

```bash
cargo run -- --config ./config.yaml --log-level debug
```

`--log-level` accepts `trace`, `debug`, `info`, `warn`, or `error` and overrides `RUST_LOG` for `mcplease` logs.

For structured JSON logs:

```bash
cargo run -- --config ./config.yaml --log-level debug --json-logs
```
