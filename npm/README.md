# SpendBranch CLI

```sh
npx spendbranch
```

Installs the SpendBranch CLI on this computer and connects it to your organization. To connect to a given server, copy the
command from "My devices" in SpendBranch:

```sh
npx spendbranch --server https://<your SpendBranch address>
```

It works on macOS, Linux and Windows, and needs no sudo or admin. The program goes to a fixed folder (`~/.local/bin`, or
`%LOCALAPPDATA%\Programs\spendbranch` on Windows), so it keeps working after npx clears its cache. From then on, use
`spendbranch` directly: `spendbranch status`, `spendbranch update`, `spendbranch uninstall`.

## What it does

This package has no dependencies and no install scripts: nothing runs until you run it. It then starts the same
[install script](https://github.com/SpendBranch/SpendBranch_CLI/tree/main/install) as a direct install, which downloads the program from
the [GitHub release](https://github.com/SpendBranch/SpendBranch_CLI/releases) of this same version and checks it against the SHA-256
that comes inside this package.

The CLI collects only company-authorized metadata. Prompts, responses, code and local paths never leave the device.
Options and manual install: [docs/INSTALL.md](https://github.com/SpendBranch/SpendBranch_CLI/blob/main/docs/INSTALL.md).

Use of this package and of the program is under [TERMS.md](TERMS.md).
