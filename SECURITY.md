# Security

Ocell is a local developer tool. It reads repository files, runs `git` as a
subprocess and writes a cache under `.ocell/`. It does not open a network
listener, authenticate, fetch, execute repository code or call an LLM.

## Reporting

Report suspected vulnerabilities privately to the repository maintainer. Include
the Ocell version, repository setup, command/MCP call and a minimal reproducer.
Do not open a public issue until a fix or mitigation is available.

## Local boundary

- **Network:** none from the engine. `--pr` resolves pre-existing local refs and
  never fetches.
- **Processes:** `git` is invoked with the repository path as a subprocess.
  Ocell itself does not run project code.
- **Files:** symlinks are not followed; oversized and binary files are skipped
  and reported. The cache is under `.ocell/` and is ignored via
  `.git/info/exclude` (and `.gitignore` after `ocell init`).
- **MCP:** the current server uses stdio only. There is no HTTP endpoint to
  protect with authentication in v0.1.
- **Secrets:** never put credentials in `.ocell.toml`; Ocell does not need any.

## Threat model

A malicious repository can contain adversarial parser input. The parser is
tree-sitter plus cdiff's extractors; parse failures degrade coverage and do not
execute code. Denial-of-service via very large repositories is bounded by
`index.max_file_bytes`, generated-file skips and the token budget, but a local
user can still ask for a large index. A malicious MCP client is equivalent to a
local user; the server does not add remote trust boundaries.
