# Releases

> **Audience:** whoever cuts or repairs an eval-magic release. Installing a release is covered in
> the README.

Work merges into `dev`, the default branch. It reaches users when a release merges `dev` into
`main`.

## How it works

- **The version lives in `Cargo.toml`**, in the `[package]` table, and `Cargo.lock` repeats it.
  Every release raises it. The **Release guard** check fails a pull request into `main` whose
  version isn't greater than the latest `vX.Y.Z` tag.
- **A merge into `main` starts the release.** It runs in two stages, so that a release becomes
  public only with its binaries attached:
  1. `.github/workflows/tag-release.yml` creates a draft GitHub release that holds the notes, then
     pushes the tag `vX.Y.Z`.
  2. The tag starts two workflows that don't depend on each other:
     - `.github/workflows/release.yml` builds the binaries for macOS and Linux, the shell
       installer, the Homebrew formula, and the checksums. It uploads them into the draft and
       publishes it, then pushes the formula to the `slowdini/homebrew-tap` repository.
     - `.github/workflows/publish-crates.yml` publishes the crate to crates.io.

While the draft is unpublished, `releases/latest` stays on the previous release, so the install
command in the README keeps working during the build and after a failed one.

## Cut a release

1. Run the **Release PR** workflow with the new version, from the Actions tab or from a shell:

   ```bash
   gh workflow run release-pr.yml -f version=X.Y.Z
   ```

   It raises the version on `dev`, pushes that commit, and opens a `dev` → `main` pull request
   titled "Release vX.Y.Z". It refuses a version that isn't greater than both the version on `dev`
   and the latest release tag, and it refuses while another release pull request is open.

2. Write the release notes in that pull request's body, under the headings it starts with. Then
   delete the body's first two lines: the marker `<!-- release-notes:todo -->` and the comment that
   explains it. The body becomes the notes of the GitHub release. While the marker is present, the
   release uses GitHub's generated notes instead.
3. Once **Test suite**, **Checks**, and **Release guard** pass, a repository admin merges the
   pull request. `main` takes merge commits only. A squash or rebase merge would give `main` commits
   that `dev` doesn't have, and the next release pull request would conflict.
4. Confirm that the release went through:
   - The **Tag and draft release** run on `main` succeeded.
   - The **Release** and **Publish to crates.io** runs on the tag succeeded.
   - `vX.Y.Z` is the latest GitHub release, with the installer and the binaries attached.
   - `slowdini/homebrew-tap` has the commit `eval-magic X.Y.Z`, which updates
     `Formula/eval-magic.rb`.

`dev` doesn't need `main` merged back into it afterwards. `main` only gains merge commits, whose
content `dev` already has.

## Ship a hotfix

To ship a fix without releasing everything on `dev`:

1. Branch `hotfix/<name>` from `main`.
2. Make the fix, and raise the version in `Cargo.toml` and `Cargo.lock` in the same branch.
3. Open a pull request into `main`. A repository admin reviews it and merges it. This may be the
   hotfix's only review before release because GitHub requires no approval and the pull request
   can change the workflows that run its own checks. Its body becomes the release notes, and the
   release runs as described in [How it works](#how-it-works).
4. Bring the fix and the new version back into `dev`: branch from `main`, open a pull request from
   that branch into `dev`, and merge it with a merge commit, so the next release pull request
   doesn't conflict. The ruleset on `dev` wants an approval from someone other than whoever pushed
   the branch. Where an agent works as a GitHub App bot, have the bot push the branch and open the
   pull request, and approve it yourself. Where nobody else can approve it, merge it past the rules
   yourself: `gh pr merge <number> --merge --admin`.

## Repair a release that stopped halfway

The **Release** and **Publish to crates.io** runs are independent, so one can fail after the other
succeeded. A draft release with no binaries attached is the sign of a **Release** run that didn't
finish.

- **The failure doesn't need a change to the repository**, such as a runner that timed out: rerun
  the failed jobs of that tag's **Release** run. The run uploads into the existing draft and
  publishes it.
- **The failure needs a change to the repository:** fix it on `dev` and release the next patch
  version. A rerun uses the workflows as they are at the tag, and both the tag and the crates.io
  version are taken: crates.io doesn't accept a version twice. Delete the leftover draft once the
  next release is out.
- **Only the `publish-homebrew-formula` job failed:** the GitHub release and the crate are already
  out, but `brew` still installs the previous version. Rerun the failed jobs of that tag's
  **Release** run. If the job failed to check out or push to `slowdini/homebrew-tap`, check the
  `HOMEBREW_TAP_TOKEN` secret of the `homebrew-tap` environment first: an expired token fails this
  way. A rerun reads the secret's current value, so renewing it doesn't need a new release.

## One-time setup

These are in place. They're listed so they can be checked or rebuilt.

- **Default branch:** `dev`.
- **Ruleset on `dev`:**
  - Requires a pull request with one approval, a new approval after each push, and the
    **Test suite** status check.
  - Blocks force pushes and deletion.
  - Repository admins can bypass it, which lets the Release PR workflow push its version commit.
- **Ruleset on `main`:**
  - Requires a pull request merged with a merge commit, and the **Test suite**, **Checks**, and
    **Release guard** status checks. It requires no approval: the release pull request is opened
    with the owner's token, and nobody can approve their own pull request.
  - Blocks force pushes and deletion.
  - Nobody can bypass it.
- **Ruleset on who updates `main`**
  - Only repository admins can merge into `main`. Without this restriction, anyone with write
    access, including a GitHub App bot, could release by merging their own pull request.
  - Admins are exempt only from this restriction. Their merges still have to pass all checks.
- No branch ruleset requires a branch to be up to date before merging.
- **Ruleset on `v*` tags:** only repository admins can create, move, or delete a tag that matches
  `v*`. A `vX.Y.Z` tag starts the release workflows, and `v*` tags are the only refs the
  `homebrew-tap` environment accepts. Without this ruleset, anyone who can push could tag any
  commit and run that commit's `release.yml` with `HOMEBREW_TAP_TOKEN`. `tag-release.yml` pushes
  the tag with `RELEASE_PR_TOKEN`, which belongs to a repository admin, so the ruleset lets it
  through.
- **`RELEASE_PR_TOKEN` secret:** a fine-grained personal access token limited to this repository,
  with read and write access to Contents and Pull requests. Two workflows use it, because pushes
  made with the default `GITHUB_TOKEN` don't start other workflows:
  - The Release PR workflow pushes the version commit and opens the pull request with it, so that
    CI runs on both.
  - `tag-release.yml` pushes the tag with it, so that the tag starts `release.yml` and
    `publish-crates.yml`.

  The token is a secret of two environments, not of the repository. Any workflow pushed to any
  branch can read a repository secret, including one the bot pushes. GitHub gives an
  environment's secret only to a job that names the environment and runs from a branch the
  environment allows:
  - **`release-pr`**, which only `dev` may deploy to, holds it for the Release PR workflow.
  - **`release-tag`**, which only `main` may deploy to, holds it for `tag-release.yml`.

  Both hold the same token, so a renewed token is set in each. Run these in your own terminal;
  each prompts for the value:

  ```bash
  gh secret set RELEASE_PR_TOKEN --env release-pr --repo slowdini/eval-magic
  gh secret set RELEASE_PR_TOKEN --env release-tag --repo slowdini/eval-magic
  ```

- **`RELEASE_PR_TOKEN_EXPIRES` variable:** the date the token runs out, as `YYYY-MM-DD`. GitHub
  doesn't show a secret's expiry, so this is what warns before the release workflows stop working.
  Set it again whenever the token is renewed.
- **crates.io trusted publisher:** crates.io trusts this repository's `publish-crates.yml` by its
  file name and the **`crates-io`** environment, so no registry token is stored as a secret.
  Renaming the file or the environment stops publishing until the trusted publisher on crates.io
  names the new one.

  crates.io accepts the file from any branch or tag. The environment is what limits publishing to
  releases: crates.io issues a token only to a job that names it, and the environment accepts only
  tags that match `v*`, which the ruleset on `v*` tags leaves to the release flow. The environment
  holds no secrets. Keep this the crate's only trusted publisher: one without an environment would
  accept the file from any branch.
- **`slowdini/homebrew-tap` repository:** public, and holds `Formula/eval-magic.rb`. Homebrew
  finds a tap by its `homebrew-` prefix, so users install with
  `brew install slowdini/tap/eval-magic`. The **Release** workflow pushes the formula straight to
  the tap's default branch, so no ruleset there may require a pull request.
- **`HOMEBREW_TAP_TOKEN` secret:** a fine-grained personal access token limited to
  `slowdini/homebrew-tap`, with read and write access to Contents. It's kept apart from
  `RELEASE_PR_TOKEN`, which belongs to a repository admin and can push past the `dev` ruleset; the
  Homebrew job doesn't need that access. Give it the same expiry date as `RELEASE_PR_TOKEN`, so
  `RELEASE_PR_TOKEN_EXPIRES` warns for both, and renew the two together.

  The token is a secret of the **`homebrew-tap`** environment, not of the repository. As a
  repository secret, any workflow pushed to any branch could read it and change the formula that
  `brew install slowdini/tap/eval-magic` installs from. The environment accepts only tags that
  match `v*`, which the tag ruleset leaves to the release flow, and only the
  `publish-homebrew-formula` job in `release.yml` names it. Set a renewed token in your own
  terminal; the command prompts for the value:

  ```bash
  gh secret set HOMEBREW_TAP_TOKEN --env homebrew-tap --repo slowdini/eval-magic
  ```

- **cargo-dist:** `release.yml` comes from cargo-dist and the settings in `dist-workspace.toml`.
  That file sets `create-release = false`, because `tag-release.yml` creates the draft that
  cargo-dist uploads into. It also sets `allow-dirty = ["ci"]`, so cargo-dist neither regenerates
  `release.yml` nor checks it against the settings. A settings change that affects CI, such as a
  publish job, is copied into `release.yml` by hand: in a scratch clone, delete the `allow-dirty`
  line, run `dist generate --mode ci`, and copy over only the jobs that changed. Regenerating the
  whole file would add native-Windows setup and undo the action-version updates. A copied
  `publish-homebrew-formula` job keeps the departures from dist's output that its comment lists.
