# Security

This repository is public so that anyone can read exactly what the SpendBranch CLI does on
their machine. If you find a way it could do more than that, or a way to abuse it, please
tell us before telling the world.

## Reporting a vulnerability

Use GitHub's private reporting: open the **Security** tab of this repository and choose
**Report a vulnerability**. Please do not open a public issue for a security problem.

Include what you found, how to reproduce it, and what you think the impact is. We will
acknowledge your report and keep you informed while we fix it.

## What the CLI is designed to guarantee

These are the properties worth trying to break:

- **Only metadata leaves the machine.** IDs, model, token counts, the time, speed tier and inference
  region of an answer, whether the account that pays is a subscription, a normalized repository
  (`host/owner/name`), a branch and, when it is known, the identifier of the provider account that
  pays (a value that looks like an e-mail address is refused). For GitHub Copilot that identifier is
  the GitHub username of the account signed in, which may point to a person. Never prompts,
  responses, code, local paths, e-mail addresses or, other than that username, people's names. The
  set of fields is fixed in the code and in `schema/ingest-v1.json`, and [What leaves your
  machine](https://spendbranch.com/docs/what-leaves) explains each one.
- **What you leave out stays out.** A folder left out (`spendbranch projects`) and a paused agent
  (`spendbranch disable`) are applied on the device, before anything is buffered or reported as
  coverage. The choice and the folder names stay in the local database, and the server is not told.
- **The repository of a folder is remembered without its name.** A git worktree may be removed
  before its sessions are read, so the local database keeps a hash of each folder with its
  repository for 45 days. That record keeps nothing of a folder left out or of an agent that is off.
  Turning an agent off, changing the list of folders and logging out forget all of them.
- **A Claude Code session is charged to the account it ran under.** The hook keeps the account each
  session runs under, next to a hash of the session's id, for 45 days. Once a computer has used
  more than one account, a session whose account was not seen is sent without one.
  The accounts are forgotten at the same moments as the repositories.
- **Where a transcript was left is kept on the device.** To go on from the last line it read of a
  Codex session, the local database keeps the folder, the repository (with the user name of an SSH
  remote) and the branch the session began in, even of a folder left out: that is how the next lines are left out too. None of it is
  sent for a folder left out.
- **Nothing is trusted from the transcripts.** They are read as untrusted text: every field
  is validated against the contract before it is kept, and everything else is skipped without
  being stored.
- **Private by default.** The data folder is created `0700` and its files `0600` (on Windows the
  folder's ACL protects them). A folder anybody can write to is refused, and so is, on Windows,
  one you choose (`SPENDBRANCH_HOME`) outside your user profile: only `logout` and `uninstall`
  open it, to clean up. The device key goes to the system keychain when there is one; when it
  must go to a file on Windows, the file is only written or read inside the user's profile (a
  data folder elsewhere, or on a network share, is refused), because only the profile's ACL
  keeps other users out. A key file already sitting outside the profile is never used: every
  command that needs the key stops and says to move the data folder inside the profile and log
  in again. The file is not deleted for you; `logout` and `uninstall` remove it without using
  it, so they cannot revoke the device on the server and say to revoke it on the web.
- **No shell, ever.** Reading your sessions starts no program except `git`, with fixed
  arguments, a 2-second timeout and no shell, to learn a project's remote, and, when that remote
  uses SSH on a host other than the well-known providers, `ssh -G -l <user> <host>`, with half a second and
  no shell, to learn which server a name in your SSH configuration stands for. `ssh -G` prints the
  configuration and connects to nothing; as with any use of `ssh`, a `Match exec` line of your own
  configuration runs, on a sync and on an agent's hook. Only a plain host name and a plain user name (letters, digits, `.`, `_`
  and `-`, not starting with `-`) are ever passed to it, never a password. Folder names that come from a transcript are never interpreted, and
  network paths are never contacted.
  On macOS, `spendbranch relay` runs `/usr/sbin/lsof` (full path, fixed arguments, no shell,
  a 2-second limit) to check that a client connecting to it belongs to the same user; Linux
  reads the same answer from `/proc/net/tcp`. A client whose owner cannot be confirmed is
  refused. The `lsof` check runs on the connection's own thread and holds one of the relay's
  32 connection slots while it waits, so a slow answer never stops other clients from being
  accepted.
- **The code does not need to be secret.** Security must not depend on anyone not having read
  this source. The only secret is a device's own private key, which never leaves its machine.

## Supported versions

Only the latest release is supported.
