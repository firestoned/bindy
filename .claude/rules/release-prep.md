# Release Prep: Updates First, Version Line, VEX and `deny.toml` Review

> **When Erick says "prep a release" (or "cut a release"), work in this
> order:**
>
> 1. survey what needs updating, change nothing, and let Erick pick;
> 2. land what he picked;
> 3. bump the version line, but only for a minor or major release;
> 4. re-review every VEX statement and every `deny.toml` exception against
>    the final lockfile and images.
>
> The same process runs in banlieue and mediatore (their
> `.claude/rules/release-prep.md`) and was applied to bindcar v0.10.0.
> Adopted 2026-12-30.

A suppression is a claim about one moment. The base image moves, Debian
ships fixes, a crate drops out of `Cargo.lock`. A statement that outlives its
reason hides nothing today, but it will hide the next finding that happens to
share its id.

## 1. First: what needs updating (read-only)

Run every check, edit nothing, and hand Erick **one table**: what, current,
available, compatible or breaking, recommendation. Do this even when Erick
has already run `cargo update`, because it shows what is left.

| Surface | Check |
|---|---|
| Crates, within current requirements | `cargo update --dry-run --verbose`. Do **not** pass `--workspace`: that only refreshes the workspace's own entries and hides every dependency update. `Updating` lines are what a plain `cargo update` takes; `Unchanged x (available: y)` lines are semver-breaking or held by another crate |
| Crates, breaking requirements | `cargo upgrade --dry-run --incompatible --verbose` (cargo-edit). A bump Dependabot was told to ignore (json-patch 6, held by kube) is listed, not taken |
| bindcar | the crate (`bindcar` in `Cargo.toml`, `cargo search bindcar`) and `DEFAULT_BINDCAR_IMAGE` in `crates/bindy-api/src/constants.rs` against `gh release list -R firestoned/bindcar --limit 1 \| tee`; a new bindcar goes through the `upgrade-bindcar` skill |
| Base images | each `@sha256:` pin in `docker/Dockerfile` and `docker/Dockerfile.chainguard` against `crane digest <image>:<tag>` (multi-arch index digests only, see the `get-multiarch-digest` skill) |
| Packages installed at build time | `apk add bind bind-tools` in `Dockerfile.chainguard` is unpinned, so it takes whatever Wolfi ships on the release build; note the version a fresh build would get |
| Actions | `gh pr list --author app/dependabot \| tee` for open bumps; the `firestoned/github-actions` SHA in `.github/workflows/` against `gh release list -R firestoned/github-actions --limit 1 \| tee` |
| Docs tooling | `poetry show --outdated` in `docs/` |
| Toolchain | `rust-toolchain.toml` and `rust-version` move only when a dependency or a feature needs it; report, do not bump |

What goes where once Erick has picked:

- **Within-requirement crate updates, base image digests and open Dependabot
  PRs** land before the release-prep commit: in it, or in a dependencies PR
  merged first. Then the full quality gate runs again (`cargo-quality` skill).
- **A semver-breaking bump** (a new major, or a new `0.x` minor) gets its
  own PR with its own tests, never folded into the release-prep commit. If
  it waits for a later release, the CHANGELOG entry says so.

The VEX and `deny.toml` reviews come after this, because the scan and
`cargo deny` must see the lockfile and images that will ship.

## 2. Version line: minor and major only

The tag is the version. The release job stamps the tag's version into
`Cargo.toml` before it compiles (`build.yaml`, "Update Cargo.toml version
(release)"), and `make release-manifests VERSION=...` renders the install
manifests for the tag. A patch release needs no version commit.

Decide which kind of release it is against the latest tag
(`git tag --sort=-v:refname | head -1`):

- **Patch** (same major and minor): no edit to the `[workspace.package]`
  version, `Cargo.lock` or `deploy/`. Do the CHANGELOG, the migration-guide
  section and the reviews below.
- **Minor or major**: set `[workspace.package] version` to `X.Y.0` in the
  release-prep commit, run `cargo update --workspace` to refresh the
  workspace crates in `Cargo.lock`, and add the release's section to
  `docs/src/operations/migration-guide.md`. Never write a patch number or
  `-rc.N` there.

Erick picks the version. Recommend one: minor when the release has a
breaking change or an upgrade-ordering constraint (a migration-guide entry
that says "upgrade X first"), patch otherwise.

## 3. Why the VEX and `deny.toml` review

`vex/bindy.openvex.json` is validated on every build and published as a
release asset (`build.yaml`, `vex-validate` and the release job), so whatever
it says is bindy's public position. Nothing else in the pipeline re-checks
whether a statement is still true. Release prep is the one recurring moment
that looks at the whole supply-chain surface, so the review lives here.

Scope:

- `vex/*.openvex.json`: statements for `pkg:github/firestoned/bindy`.
- `.cargo/deny.toml`: `[advisories] ignore` and `[bans] skip` /
  `skip-tree`. Policy entries (license allow-list, sources) are reviewed for
  entries that no crate uses any more (cargo-deny prints `unmatched`).

### The review, per VEX statement

Answer each question in order. The first one that says "remove" settles it.

1. **Is the finding still reported?** Scan the most recent published images
   (the release candidate, or the previous release if there is none),
   **without** VEX, after `grype db update`:

   ```sh
   for t in vX.Y.Z vX.Y.Z-distroless; do
     grype ghcr.io/firestoned/bindy:$t -o json > grype-$t.json
     jq -r '.matches[].vulnerability.id' grype-$t.json | sort -u
   done
   ```

   Check the statement's aliases too. A statement whose id appears in
   neither scan suppresses nothing: **remove it.** Never build or push an
   image for this; scan one that already exists.
2. **Has its own exit condition come true?** If the `impact_statement` names
   a fixed version, a base-image change, or "drop once ...", check it against
   the scanned package list and the upstream tracker. If it has, **remove
   it.**
3. **Is the justification still true of the tree and the images?** A
   statement that argues from absence ("does not link OpenSSL", "the base
   image has no libssl") is re-checked now: `cargo tree -i <crate>
   --target all`, the scan's package list, `nm` on a release binary. If it
   has become false, the statement is **wrong**, not stale: remove it and
   treat the finding as real (fix it, or stop the release and ask Erick).
   **Never re-word a justification to keep a suppression alive.**
4. **Otherwise keep it**, unchanged. Do not bump its `timestamp` just
   because it was reviewed: that field dates the claim, not the review. The
   document's own `timestamp` and `version` move only when a statement is
   added, changed or removed.

If the review removes every statement, keep the document with an empty
`statements` array (`vexctl merge` accepts it, so `make vex-validate` and the
release asset keep working) and say so in the CHANGELOG.

### The review, per `deny.toml` exception

1. **Does cargo-deny still need it?** Run `make cargo-deny` and read the
   warnings first: `advisory-not-detected` names an `ignore` entry that
   matches nothing in `Cargo.lock`; `unmatched-skip` names a `skip` entry no
   duplicate needs; `license-not-encountered` names an allowed licence no
   crate uses. Each of those is **removed**.
2. **Is the advisory fixed upstream?** For an `ignore` entry that still
   matches, check the RUSTSEC / GHSA page. If a fixed version exists, take
   it and remove the entry. If the bump cannot happen in this release, keep
   the entry and say why in its comment.
3. **Is the duplicate still accepted?** Remove each `skip` entry and rerun
   `make cargo-deny`. If the duplicate warning does not come back, leave it
   out; if it does, keep it with a comment naming today's chain.
4. **Keep each comment true** to the current tree.

## 4. After the review

- `make vex-validate` and `make cargo-deny` pass.
- The release-prep entry in `.claude/CHANGELOG.md` has a **VEX review** line
  (each statement removed and why, or "all N statements still apply",
  naming the scanned image tags) and a **deny.toml review** line in the same
  form. "No change" is a valid outcome, but it is recorded, not skipped.
- Findings the scan reports that no statement covers are listed for Erick
  (package, fixed version, whether the release build already picks it up),
  not silently accepted.
- If a removal changes a claim in `docs/src/security/threat-model.md` or
  `SECURITY.md`, update that text in the same commit.

## Checklist

- [ ] Update survey (crates, breaking bumps, bindcar, base images, build-time
      packages, actions, docs tooling, toolchain) handed to Erick before any edit
- [ ] Picked updates landed and the quality gate rerun; breaking bumps in their own PR
- [ ] Patch or minor/major decided against the latest tag; version line set
      to `X.Y.0` only for minor/major; migration-guide section written
- [ ] `grype db update`, both published images scanned without VEX
- [ ] Every VEX statement reviewed (questions 1 to 4)
- [ ] Every `deny.toml` exception reviewed; `make cargo-deny` shows no
      unmatched or not-encountered entries
- [ ] `make vex-validate` passes
- [ ] CHANGELOG has the **VEX review** and **deny.toml review** lines
