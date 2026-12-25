@AGENTS.md

## Versioning

Always follow Semantic Versioning 2.0.0 (https://semver.org/spec/v2.0.0.html) and choose every version by it: MAJOR for
a breaking change (a public API or a data format a consumer must adapt to), MINOR for a backward-compatible feature,
PATCH for a backward-compatible fix. While the version is below 1.0.0, a breaking change raises MINOR. Pre-releases are
`X.Y.Z-rc.N`. The version is `workspace.package.version` in the root `Cargo.toml`; `Cargo.lock` and the `vX.Y.Z` tag
match it.
