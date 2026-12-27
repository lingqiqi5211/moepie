# This fork

`lingqiqi5211/moepie` builds on [yetone/magpie](https://github.com/yetone/magpie)
and removes what this fork does not use. Upstream moves fast, so the two
branches have different jobs:

| Branch | Who writes it | What it holds |
| --- | --- | --- |
| `main` | this fork | the shipped source: selected upstream patches grouped by topic, minus what the fork drops |
| `up` | `.github/workflows/sync-upstream.yml` only | upstream `main`, mirrored every six hours; never authored, never committed to |

Never commit to `up` and never mirror it by hand: the workflow force-moves it,
and a local commit there is lost without a trace.

Set the Actions secret `UPSTREAM_SYNC_TOKEN` before the first sync. Prefer a
fine-grained PAT limited to this repository with Contents and Workflows write
(or a classic PAT with `repo` and `workflow`). The built-in `GITHUB_TOKEN`
cannot mirror upstream workflow files even with `contents: write`. The secret
is used only by the main-branch sync job for ref API calls; it never checks
out or executes upstream code. Rotate the secret when its token expires.

## Picking upstream work into main

`main` takes selected upstream patches, never a merge. Related fixes are
applied without committing and collected into one commit per topic; unrelated
topics stay separate. A merge would carry every upstream commit at once,
including the ones this fork removed or rewrote.

```shell
git fetch origin up
git log --cherry-pick --right-only --no-merges main...origin/up --oneline
                                  # candidates, not a count of missing changes
git cherry-pick --no-commit <sha>   # apply each reviewed patch in dependency order
                                  # validate the topic, then commit with source SHAs
```

Record every selected upstream commit's full SHA in the topic's commit body.
This preserves provenance even when several upstream commits become one fork
commit. Keep the upstream `area: behavior` subject style.

The Sync upstream workflow lists up to 40 upstream candidates in its run
summary. GitHub compares commit ancestry, while `--cherry-pick` only filters
patch equivalents. Neither recognizes all grouped or adapted changes: check
recorded source SHAs and the actual code before picking a candidate again.

Rules for picking:

- Pick by what the fork needs, not by what upstream shipped. Skipping a commit
  is the normal case.
- A conflict is usually the subtraction talking. Keep the removal, take the
  rest of the commit, and say so in the commit message (`upstream a1b2c3d,
  minus the partner list`).
- When an upstream commit only touches code the fork dropped, do not pick it.
- When upstream fixes a bug inside dropped code the fork still uses, port the
  fix by hand and cite the upstream sha.
- Do not rewrite upstream history on `main` (no rebase or amend of picked
  commits): `git log --grep` and the release notes both key off those shas.

A pick that needs several local commits behind it belongs in one commit with
the conflict resolution described, so the next pick stays a one-line decision.

## Application name and compatibility

The application and its build outputs are **moepie**: `make build`, `make cli`
and `make install` produce `moepie`, the Mac bundle is `moepie.app`, and release
assets use `moepie-` (desktop) or `moepie-cli-` (terminal). The updater selects
those same names and unpacks `moepie.app`. The Mac bundle identifier is
`io.github.lingqiqi5211.moepie`; the `magpie://` import scheme stays compatible.

This is not a data or protocol migration. The Go module/imports, data folders,
`MAGPIE_` variables, ports, internal identifiers and CLI compatibility commands
keep their upstream names. Linux's GTK program name also stays `magpie`, since
WebKit uses it for its data folder. Windows still writes `magpie.com` as the
console companion: existing `magpie` commands wait for it, and it records the
actual `moepie-windows-*.exe` target rather than assuming an executable name.
Process and built-in MCP detection accept both `moepie` and older binary names;
carried MCP libraries keep their compatible `magpie` command marker. Existing
shortcuts are not forcibly migrated or recreated after user deletion.
Copyright and third-party notices remain in the builds.

## Versions

The fork keeps upstream's numbering: `0.1.N`, no `v` in `VERSION`, `v` on the
tag. N is per fork, not per upstream: an inherited upstream `v0.1.1743` says
nothing about the fork's own releases, so those tags only reserve numbers that
future fork releases must not reuse.

Releases are cut from `main` only, and only after Test passed on that exact
commit.

## Building and releasing

`.github/workflows/test.yml` runs on main pushes and pull requests (Go checks
on three systems, the site worker tests and CLI builds). Linux runs the full
business suite and race detector on separate runners; gateway tests are split
into isolated processes, one per core. Windows keeps its native checks.

macOS has a bounded native smoke check that needs no Mac: iDroid stands in for
the system on an ARM Linux runner. It covers whole-repository vet, the tests
declared in Darwin test files, process-tree and file/update/session/cache
checks, building and signing the app for both architectures and starting the
Apple Silicon one with `--version`. Skipped there are `internal/gui`, which
needs a window server, and three tests that look at or end other processes.
iDroid, Xcode and the action are third-party downloads fixed to one version.
If one disappears, the job fails until its pin in `test.yml` is moved. They are
not used for release builds.

`.github/workflows/mac.yml` runs the smoke checks, those included, on an Intel
Mac. GitHub often has none to give, so neither Test nor a release waits for it.
Look at its last result before a release that changes windows, the tray or
process handling. Neither job proves full macOS business-suite or race
coverage. For that, run Test manually with `full_macos` enabled; the full suite
and race detector share one Mac runner in a separate workflow queue.

Browser tests run separately with Playwright. A release still requires the
whole main-push Test workflow to pass for its exact commit, including the
macOS check on ARM Linux. Both Intel and Apple Silicon release builds remain native
and must complete before publication.

`.github/workflows/release.yml` runs only through **Actions → Release → Run workflow**.
A push to `main` runs Test and Docker, but does not start a release build or
publish a version. Select `main` as the workflow branch, set `ref` to the main
commit to build (default `main`), and optionally set `version` to `0.1.N`:

1. **prepare** checks the commit is on `main`, that Test passed for it as a
   push, and allocates the next `0.1.N`. A manual run can supply a version. It also reuses the version of
   a draft release left by a failed attempt instead of skipping the number.
   A commit that already has a published release is skipped, not rebuilt.
2. **mac**, **cli**, **linux**, **windows-check** build the 15 application files
   and prove the Windows and Linux apps start and answer on the gateway;
   **arch** repacks the Linux app and the terminal build into `moepie-bin` and
   `moepie-cli-bin`, then writes the pacman databases `moepie.db` (x86_64) and
   `moepie-aarch64.db` (aarch64) with `repo-add` and reads them back with
   pacman.
3. **publish** verifies the file set, creates `dist/SHA256SUMS`, generates bilingual
   notes, uploads them and the two pacman databases, and publishes a draft release
   atomically: the updater never sees a half-uploaded release. It explicitly
   reserves the Git tag and resolves lightweight or annotated tags to the build
   commit, including a creation conflict; it checks again immediately before
   making the draft public. `--target` is retry metadata, not proof of the tag's
   commit.

Runs are artifacts-only unless `publish` is ticked. To make a public release,
tick it explicitly; the exact commit must already have a successful main-push
Test run. A published release contains the 20 files the updater looks for plus
the two pacman databases; anything else fails the run instead of shipping. The
checksums cover the 19 builds only: a database is generated from them in the
same run and carries no signature, so a checksum beside it adds nothing.

Signing is optional. Without `MAC_CERTIFICATE_P12` the mac build is ad-hoc
signed and not notarised; without `DEEPSEEK_API_KEY` the notes stay English
and use the commit list. Set the repository variable `RELEASE_NOTES_MODEL` to
change the default `deepseek-chat` model. See the workflow for signing secrets.

### The Arch packages

A release also carries `moepie-bin-<version>-1-<arch>.pkg.tar.zst` (the desktop
app) and `moepie-cli-bin-<version>-1-<arch>.pkg.tar.zst` (the terminal build),
for `x86_64` and `aarch64`. Both are `-bin` packages: the **arch** job in the
release workflow runs `makepkg` in Arch's own `archlinux:base-devel` image and
repacks the binary the **linux** or **cli** job already built (the app also
started), so nothing is compiled twice and the installed binary is the one CI
ran. Both install `/usr/bin/moepie`, which is why the two conflict: they are the
same command, with and without the window. `moepie-bin` depends on `gtk3` and
`webkit2gtk-4.1`; `moepie-cli-bin` needs neither.

The menu entry is `internal/gui/moepie.desktop`, one file for both ways it is
installed: the app embeds it and writes it into the user's applications folder
with `@EXE@` replaced by its own path, and the package installs it with
`/usr/bin/moepie` instead. Its name is `moepie` and its icon `moepie.png`, beside
it in the user's `~/.local/share` or in `/usr/share` for the package. Earlier
versions wrote those two files as `magpie.desktop` and `magpie.png`; what is
already in the user's folder stays there, so an upgrade may leave both until
the user removes the old one.

An aarch64 package is built on the x86_64 runner with `CARCH` overridden in a
copy of `makepkg.conf`, which is sound only because the package compiles
nothing: Arch Linux ARM publishes no official container image, and the binary
comes from the ARM runner.

A packaged install is updated by pacman, which magpie says: `internal/update`
reads pacman's own database to find the package that owns its binary. A
`moepie-bin` or `moepie-cli-bin` install is told to run `sudo pacman -Syu`,
because the repository below serves it; a package from the AUR (upstream's
`magpie-bin`) is still told to run its AUR helper's `yay -S`.

`site/public/install.sh` is upstream's installer for upstream's releases, so it
keeps writing upstream's `magpie.desktop`; it is not a path this fork's packages
go through.

### The pacman repository

The same job writes a pacman repository beside the packages: `repo-add` builds
`moepie.db` from the x86_64 packages and `moepie-aarch64.db` from the aarch64
ones, and both are published in the release's assets. One database per
architecture, because a release's assets are one flat namespace and a database
holds one record per package name. Users add it to `/etc/pacman.conf`:

```ini
[moepie]
Server = https://github.com/lingqiqi5211/moepie/releases/latest/download
SigLevel = Optional TrustAll
```

`releases/latest/download` is a stable URL that follows GitHub's Latest, and
**publish** gives `--latest` only to the highest patch version, so a release
that lands after a newer one cannot move the repository back. The databases are
not signed, hence `TrustAll`: signing would mean `repo-add --sign`, each user's
`pacman-key --lsign-key`, and `Required DatabaseOptional` in place of that line.
A database names only the versions its own release carries, and older versions
are kept nowhere else: one is installed from its own release with
`pacman -U <asset URL>`. Deleting a release takes its databases with it, and
`releases/latest/download/moepie.db` answers 404 until the next release. A
machine that installed a package by hand with `pacman -U` keeps it after the
repository is added: `pacman -Syu` takes it over as the repository's package,
and does not downgrade a version newer than the repository's.

## Deliberately omitted automation

This fork does not generate or publish automatic UI previews for pull requests.
Do not restore that workflow, its recording scripts or media branch when
selecting upstream changes. Browser regression tests remain independent, and
release notes still use the release workflow described above.

## Update feed

The fork's own updates come from the fork: `internal/update/github.go` reads
this repository's releases, `internal/update/notes.go` reads the notes
attached to them. Release metadata and `SHA256SUMS` are fetched only from the
original URL, never through a source mirror. History scans up to 15 pages of
100 releases before sorting by version or choosing Stable; explicit 50/100
release history is not clipped to the default 40-note display limit.
`MAGPIE_UPDATE_FEED` overrides update metadata;
`MAGPIE_NOTES_FEED` separately overrides release notes for tests and local runs.

## Checks before a pick lands

```shell
gofmt -l . && go vet -tags nogui ./... && go test -tags nogui ./...
node --test internal/gui/tests/*.test.cjs
node --check internal/gui/assets/app.js
actionlint
```

`go vet` is skipped for GUI packages on a machine without GTK/WebKitGTK; CI
still runs the full set.
