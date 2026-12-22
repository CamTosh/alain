# Security

Alain is a local developer tool. It reads repository files, runs `git` as a
subprocess and writes a cache under `.alain/`. It does not open a network
listener, authenticate, fetch, execute repository code or call an LLM.

## Reporting

Report suspected vulnerabilities privately to the repository maintainer. Include
the Alain version, repository setup, command/MCP call and a minimal reproducer.
Do not open a public issue until a fix or mitigation is available.

## Local boundary

- **Network:** none from the engine by default. `--pr` resolves pre-existing
  local refs and never fetches. The explicit `alain history index --fetch-prs`
  command is the only network opt-in: it uses GitHub CLI (`gh`) for PR metadata,
  descriptions and review comments, and fetches only PR head objects that are
  not already local.
- **Processes:** `git` is invoked with the repository path as a subprocess.
  Alain itself does not run project code.
- **Files:** symlinks are not followed; oversized and binary files are skipped
  and reported. The cache is under `.alain/` and is ignored via
  `.git/info/exclude` (and `.gitignore` after `alain init`).
- **MCP:** the current server uses stdio only. There is no HTTP endpoint to
  protect with authentication in v0.1.
- **Secrets:** never put credentials in `.alain.toml`; Alain does not need any.

## Threat model

A malicious repository can contain adversarial parser input. The parser is
tree-sitter plus cdiff's extractors; parse failures degrade coverage and do not
execute code. Denial-of-service via very large repositories is bounded by
`index.max_file_bytes`, generated-file skips and the token budget, but a local
user can still ask for a large index. A malicious MCP client is equivalent to a
local user; the server does not add remote trust boundaries.
