# Contributing to VelaOS

Thank you for your interest in VelaOS. The project is an early-stage,
from-scratch operating system written primarily in Rust. Contributions are
welcome, but the codebase is close to low-level hardware and boot paths, so
changes must be careful, reproducible and easy to review.

By participating in this project you agree to follow the rules below.

## Ground rules

- Be respectful and constructive. Review the code and technical claims, not
  the person making them.
- Keep changes focused. Avoid unrelated formatting or refactoring in the same
  pull request.
- Never commit secrets, private keys, access tokens, personal data, private
  binaries, disk images or local machine paths.
- Report security issues privately to the maintainer rather than opening a
  public issue with exploit details.
- Discuss large architectural changes in an issue before writing a large pull
  request.

## Public-release clean-tree policy (mandatory)

This GitHub repository is a **clean public release tree**. Never push the
contents of a developer workspace as-is.

Only these belong in Git:

- first-party source code required to build, run or test VelaOS;
- Rust unit/integration tests and small source fixtures;
- required build scripts, public documentation, licenses and notices.

The following must never be committed or pushed:

- generated `target/`, `dist/`, `build/`, `artifacts/`, disk images, EFI/ISO
  binaries, screenshots, logs and temporary files;
- internal QA suites, acceptance harnesses, evidence bundles and private
  reports (including `*-qa/`, `docs/os-spec/`, `.wave-mvp/`, `work/`);
- legacy experimental kernels, abandoned prototypes and local UI labs;
- secrets, tokens, private keys, personal data, local absolute paths and
  machine-specific identifiers;
- third-party installers or binaries unless their license and purpose are
  explicitly documented.

Before every push:

1. Confirm the working tree is clean with `git status --short`.
2. Run `./tools/check-public-release.sh`.
3. Enable the repository pre-push hook once per clone:

   ```sh
   git config core.hooksPath .githooks
   ```

The hook invokes `tools/check-public-release.sh`, which rejects a dirty
working tree, forbidden directories, generated binaries, QA harnesses and
detected secrets. A rejected push means the tree is not ready for GitHub.

## Licensing and provenance (Inbound = Outbound)

VelaOS is licensed under **GNU GPL version 3 only (`GPL-3.0-only`)**. See
[`LICENSE`](LICENSE) for the full license text.

The project was founded and is maintained by **Danya Gabrielyan**
(`@dengabrielyan`). This status as founder and lead maintainer of the main
project does not change when contributions are accepted.

By submitting a pull request, patch, issue attachment or other contribution
to this repository, you confirm that:

1. You wrote the contribution yourself, or you have the legal right to submit
   it and it does not knowingly infringe third-party rights.
2. You agree to license your contribution under the same license as the
   project: **GPL-3.0-only** (inbound = outbound terms).
3. You retain copyright in your own contribution unless a separate written
   agreement says otherwise, and you grant the project the right to use,
   modify, distribute and relicense the contribution as part of the project
   under GPL-3.0-only.
4. You have included proper attribution and license notices for any
   third-party code, assets, fonts, icons or documentation you add. Do not
   add code you cannot license under GPL-3.0-only.

Except where required by applicable law or agreed to in writing, all
contributions are provided **"AS IS"**, without warranties or conditions of
any kind.

### Developer Certificate of Origin

Each commit in a pull request must include a `Signed-off-by` line using your
real name and an email address you control:

```text
Signed-off-by: Your Name <you@example.com>
```

Use `git commit -s` to add it. The sign-off certifies the Developer
Certificate of Origin 1.1 (DCO):

> By making a contribution to this project, I certify that:
>
> (a) The contribution was created in whole or in part by me and I have the
> right to submit it under the open source license indicated in the file; or
>
> (b) The contribution is based upon previous work that, to the best of my
> knowledge, is covered under an appropriate open source license and I have
> the right under that license to submit that work with modifications,
> whether created in whole or in part by me, under the same open source
> license (unless I am permitted to submit under a different license); or
>
> (c) The contribution was provided directly to me by some other person who
> certified (a), (b) or (c) and I have not modified it; and
>
> (d) I understand and agree that this project and the contribution are
> public and that a record of the contribution (including all personal
> information I submit with it, including my sign-off) is maintained
> indefinitely and may be redistributed consistent with this project or the
> open source license(s) involved.

Pull requests without a valid sign-off, or with contributions whose
provenance is unclear, may be returned for clarification or declined.

## How to contribute

### 1. Fork and create a branch

1. Fork `https://github.com/dengabrielyan/VelaOS` on GitHub.
2. Clone your fork and create a topic branch from `main`:

   ```sh
   git clone https://github.com/<your-login>/VelaOS.git
   cd VelaOS
   git remote add upstream https://github.com/dengabrielyan/VelaOS.git
   git fetch upstream
   git switch -c fix/short-description upstream/main
   ```

3. Keep `main` clean. Rebase your topic branch when needed.

### 2. Make a focused change

- Follow the style of the surrounding Rust code; run `rustfmt` on files you
  change when practical.
- Keep `no_std` constraints, explicit error handling and memory safety in
  mind. Do not introduce panics on untrusted input.
- Prefer bounded, allocation-aware code in kernel and driver paths.
- Preserve existing public behavior unless the pull request explicitly
  changes it and documents the change.
- Add or update tests for logic changes. If a change affects boot, firmware,
  QEMU or hardware behavior, include the exact commands and serial-log
  evidence in the pull request.
- Do not include generated build artifacts, disk images, firmware blobs or
  large screenshots in ordinary pull requests. Link to logs or use a small
  reproducible sample where possible.
- Keep the public tree clean under the policy above. Internal tooling and
  experiments must remain outside Git and outside the pull request.

### 3. Create a pull request

A pull request should include:

- a clear title and a short explanation of **why** the change is needed;
- a list of touched subsystems and user-visible behavior changes;
- the checks you ran and their results (or an explicit note that a check could
  not be run);
- known limitations and follow-up work;
- a `Signed-off-by` line in every commit.

Keep pull requests small enough for another contributor to review. A pull
request that changes the scheduler, virtual memory, boot chain or the public
syscall boundary should describe the invariants and failure behavior.

### 4. Issues

When opening an issue, include:

- a short summary of the problem or feature request;
- expected and actual behavior;
- steps to reproduce (or the command and QEMU configuration);
- relevant logs or screenshots, with secrets and personal data removed;
- the exact commit or build identifier when known.

Use one issue per distinct problem. For support questions, state what you
already tried. Feature requests are not guarantees that the feature will be
implemented; the project scope and current priorities are described in the
README.

### 5. Review and merge

- Maintainers may request changes for correctness, safety or scope.
- A review approval does not waive the license and sign-off requirements.
- The maintainer may squash, rebase or adjust commit messages when merging.
- Contributions that do not comply with the licensing rules or introduce
  insecure, unlicensed or unverifiable code may be rejected.

## Security reports

Please do not open a public issue for a vulnerability that could affect
users. Contact the maintainer privately through GitHub's security advisory
feature or the contact method listed on the maintainer's GitHub profile.
Include affected commit/build, reproduction steps and potential impact.

## Scope of the project

VelaOS follows the project's own clean-operating-system direction: a
self-contained Rust kernel, userland services and its own desktop. PE32+
support is a limited demonstration/compatibility layer unless the README
explicitly states otherwise. For large new subsystems, open an issue first
so the architecture and maintenance burden can be discussed.

Thank you for helping build VelaOS.
