# Dependency and workflow checks

`security.yml` runs on pushes, pull requests, manual dispatch, and daily at
06:17 UTC. `node scripts/security-dependencies.cjs` queries current OSV data
for every crate version in Cargo.lock, including local vendored crates and
all target platforms. The scanner has no third-party npm dependencies.
Network errors, incomplete results, new advisories, and expired exceptions
fail the job. This checks published advisories; it is not a source-code audit.

The three entries in `security-maintenance-exceptions.json` acknowledge
unmaintained dependencies: zvariant, zbus_names and zvariant_derive, which were
merged into zbus 6. Only the Linux build uses them, through zbus 5 in the tray
icon (ksni) and in tauri-plugin-single-instance. They were reviewed on 2026-12-25
and can go when both use zbus 6. Each entry binds one advisory, crate, and exact
version and expires on 2027-06-01. These entries cannot suppress a vulnerability or
unsoundness advisory. Update or migrate the dependency and remove its entry, or
review and document an extension before expiry. The reason for each pending
migration is recorded with the entry.

The entries for ttf-parser and chrono were removed on 2026-12-25 together with the
crates: `src/document/pdf/truetype.rs` reads the character widths of the replacement
fonts, and the vendored speech client formats its timestamps with `time`, which the
cookie handling needs anyway.

`node scripts/security-supply-chain.cjs` rejects floating Action references,
floating Node/Rust versions, and unpinned or unlocked `cargo install` commands
in workflows. All current Actions use full commits resolved from their official
repositories. Node is 22.23.4, Rust is 1.99.1, and the Tauri packager is 2.13.1.
Dependabot checks Cargo and GitHub Actions weekly, including commit pins.
These exact tool versions still need deliberate review and updates; this guard
does not pin hosted runner images or the Ubuntu package repositories.

Run policy regressions with:

```sh
node --test scripts/security-dependencies.test.cjs scripts/security-supply-chain.test.cjs
```

On GitHub, Dependabot alerts, Dependabot security updates, Secret Scanning, and
Secret Scanning push protection were enabled and read back on 2026-11-02.
Repository settings remain separate from the checked-in workflow files.

`release.yml` publishes a release after a successful push build on `main`
whose `Cargo.toml` version has no release yet, so raising the version on
`main` releases it; it can also be started manually for a given tag and run.
It only publishes the binaries of that "Build and test" run, requires the
dependency security check for the same commit to have passed, refuses an
existing tag that points elsewhere, writes `SHA256SUMS.txt` and takes the
release notes from `CHANGELOG.md`. It uses only the preinstalled GitHub CLI
and no third-party Actions.
