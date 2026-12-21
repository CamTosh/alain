# Vendored cdiff crates

These crates are reused from [cdiff](https://github.com/CamTosh/cdiff) at
commit `e369578` (v0.3.2 plus later performance commits), MIT licensed.

The language fixtures under `../fixtures/languages` are copied as well so
the vendored adapter tests remain runnable. Only the packages needed for
semantic parsing and diffing are vendored:

- `cdiff-core` — semantic model and diff schema
- `cdiff-lang` — tree-sitter language adapters
- `cdiff-git` — git-native diff plumbing
- `cdiff-engine` — semantic diff orchestration

Package names and imports were changed from `sd-*` to `cdiff-*`; behaviour is
unchanged. The original license is preserved in `LICENSE.cdiff`.
