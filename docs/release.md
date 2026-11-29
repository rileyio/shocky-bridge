# Releases

| Marker | Meaning |
| --- | --- |
| `0.1.0-beta` | previous marker |
| `0.2.0-beta` | current working marker |

The `-beta` suffix is part of the version, not decoration. An agent may
propose a version bump when a round of work is complete, but only a human may
confirm the new number or remove `-beta` for a stable release.

Nothing else in the source should carry a second version string:
`CARGO_PKG_VERSION` is the one the binary prints.

An artifact is cut from a `v<version>` tag, or by running the release workflow
by hand; both produce the `.exe` and the `.AppImage` with the tag's version in
their names. A tag run, or a hand run with the publish input checked, also
publishes a prerelease GitHub Release carrying all four files; a plain hand run
leaves them attached to the workflow run. [`packaging.md`](packaging.md) has
the build detail.
