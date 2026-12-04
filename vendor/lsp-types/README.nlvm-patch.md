# lsp-types (vendored, one-field patch)

Upstream: <https://crates.io/crates/lsp-types> 0.94.1 (MIT).

The only change is `ServerCapabilities::type_hierarchy_provider`, which is
missing from 0.94 even though the `textDocument/prepareTypeHierarchy`,
`typeHierarchy/supertypes` and `typeHierarchy/subtypes` requests and types are
present.

The workspace `Cargo.toml` patches crates.io to this directory. Remove the
patch (and this directory) once the upstream crate exposes the capability.
