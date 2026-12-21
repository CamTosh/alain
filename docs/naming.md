# Naming

**Prost** is the project and command name. It is short, friendly, easy to type
and pronounce in several languages. The display form is `Prost`; the command,
protocol and package paths are lower-case `prost`.

## Namespace reality check

The bare name `prost` is already used by an established Rust protobuf library on
crates.io and by an npm package. This project is not affiliated with either.
To keep package resolution unambiguous, the repository uses:

- command / binary: **`prost`**
- protocol identifier: **`prost.context/1`**
- packages: **`prost-core`**, **`prost-engine`**, **`prost-cli`**

The `prost-core`, `prost-engine` and `prost-cli` crates and npm names were free
when checked on 2026-12-21. Do not publish anything under the bare `prost`
package name without resolving the existing owners first. `prost` itself is
not a trademark claim by this project and was chosen by the project owner.

## Naming history

The working titles before this were **Fovea** and **Ocell**.

- **Fovea** was retired because the name is already used by a crate, an npm
  package, GitHub projects (including `parafovea/fovea`) and existing code
  context tools. Install and search results would be ambiguous.
- **Ocell** (a simple eye) avoided those collisions and was the v0.1 working
  name. It was replaced by the owner's choice of **Prost**.

The repository keeps the name in package names, command names, on-disk paths
(`.prost.toml`, `.prost/`) and the protocol string (`prost.context/1`). Renaming
again is a mechanical change before a public release.
