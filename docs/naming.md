# Naming

**Ocell** (pronounced *oh-SELL*) is the name of the project, the CLI and the
crate. The display form is `Ocell`; packages and paths are lower-case `ocell`.

An *ocellus* is a simple eye. An animal with ocelli does not get a high-resolution
picture of the world; it gets fast, local signals from many small sensors. That
is the architecture of this product: a local engine for every harness, not one
central brain. Agents do the thinking. Ocell sees what matters.

The previous working title was **Fovea**. It is a beautiful word, but the
namespace is crowded: `fovea` is an existing crate and npm package, GitHub has
`Fovea` and `parafovea/fovea` (a video-annotation project), and there are code
context tools using the fovea name. Shipping a second product under the same
name would make every install, search and bug report ambiguous.

Availability checked on 2026-12-21 (not legal advice; re-check before launch):

| Candidate | Meaning | Problem |
|---|---|---|
| Fovea | high-acuity pit in the retina | crate, npm, GitHub org and code-context products already use it |
| Foveal | relating to the fovea | still in the fovea family; an existing MCP product uses the name |
| Reticle | aiming sight | crate (FPGA synthesis), npm and GitHub org are taken |
| Saccade | rapid eye movement | existing visual-regression crate and npm package |
| Ocelli | plural simple eyes | Ocelli AI and a Python package use the name |
| Parafovea | field around the fovea | tied to the existing fovea GitHub org; long and hard to spell |
| Visus | Latin for sight | npm package exists; easily confused with virus/visa |
| **Ocell** | a simple eye | **crates.io and npm names were free; no direct developer-tool collision found** |

The GitHub organisation `ocell` is held by an unrelated forestry-tech company,
so this repository should live under the author's namespace (for example
`CamTosh/ocell`) until a project organisation is created. `ocell.dev`,
`ocell.sh` and `ocell.rs` returned no live site on that date; `ocell.io` belongs
to that forestry company.

This is a working name for v0.1 and can be changed before a public launch. The
repository keeps the name in one place: `ocell` in package names, command names
and the protocol string `ocell.context/1`.
