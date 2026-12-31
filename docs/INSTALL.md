# Install and uninstall the SpendBranch CLI

The CLI is one program. Install it once per computer, outside any project. It reads only what your
company authorized from Claude Code, Codex, Cursor and GitHub Copilot sessions, and sends metadata:
IDs, times, model, token counts, speed tier, inference region, repository, branch, the identifier of the
provider account that pays and whether it is a subscription.
Prompts, responses, code and local paths never leave your computer. Of GitHub Copilot, only the
Chat in VS Code is read: the Copilot CLI, Copilot in other editors and inline ghost-text completions
are not collected.
[What leaves your machine](https://spendbranch.com/docs/what-leaves) explains every field.

## Install: one command

**With Node.js** (macOS, Linux and Windows):

```sh
npx spendbranch --server https://<your SpendBranch address>
```

The [npm package](../npm) has no dependencies and no install scripts of its own. It carries the two scripts below and
the SHA-256 sums of its version, runs the one for your system, and the program stays installed after npx clears its cache.
Without Node.js, run the script directly:

**macOS and Linux** (Terminal):

```sh
curl -fsSL https://github.com/SpendBranch/SpendBranch_CLI/releases/latest/download/install.sh | sh
```

**Windows** (PowerShell):

```powershell
irm https://github.com/SpendBranch/SpendBranch_CLI/releases/latest/download/install.ps1 | iex
```

That is all. Either way, the script:

1. picks the build for your system and processor;
2. downloads it and `SHA256SUMS` from the same GitHub release and checks the SHA-256: if it does
   not match, nothing is installed;
3. installs the program for your user only, without sudo or admin: `~/.local/bin/spendbranch`, or
   `%LOCALAPPDATA%\Programs\spendbranch\spendbranch.exe` on Windows;
4. adds that folder to your `PATH` (your shell's startup files on macOS and Linux, your user
   `Path` on Windows);
5. runs `spendbranch setup`, which connects this computer to your organization: you approve a code
   in the browser.

The address is the one of your SpendBranch: "My devices" there shows this command with it already in
place. Without it, the CLI is installed and `setup` says how to connect. To give it to the scripts:

```sh
curl -fsSL https://github.com/SpendBranch/SpendBranch_CLI/releases/latest/download/install.sh | SPENDBRANCH_SERVER=https://... sh
```

```powershell
$env:SPENDBRANCH_SERVER = 'https://...'; irm https://github.com/SpendBranch/SpendBranch_CLI/releases/latest/download/install.ps1 | iex
```

**To update**, run `spendbranch update` (`status` says when there is a new version), or the same
command again. Both check the SHA-256 and replace the program in place, so the hooks and the
scheduled sync keep working. If Claude Code sends its logs through `spendbranch relay`, also run
`spendbranch otel claude-code` again and reload the file it writes: the settings it hands Claude
Code can change between versions. On Windows, close a `spendbranch relay` left open since an earlier
update first: the program it runs cannot be replaced.

### Options

Set these before the command (`VAR=value sh` on macOS/Linux, `$env:VAR = 'value'` on Windows):

| Variable | Effect |
| --- | --- |
| `SPENDBRANCH_VERSION=1.2.3` | install that version instead of the latest |
| `SPENDBRANCH_INSTALL_DIR=<folder>` | install into another folder |
| `SPENDBRANCH_NO_MODIFY_PATH=1` | do not change startup files or the user `Path` |
| `SPENDBRANCH_NO_SETUP=1` | install only; run `spendbranch setup` yourself later |

### Read the script before running it

The scripts are short and public: [install.sh](../install/install.sh) and
[install.ps1](../install/install.ps1). To read the exact copy you will run:

```sh
curl -fsSLO https://github.com/SpendBranch/SpendBranch_CLI/releases/latest/download/install.sh
less install.sh
sh install.sh
```

```powershell
irm https://github.com/SpendBranch/SpendBranch_CLI/releases/latest/download/install.ps1 -OutFile install.ps1
notepad install.ps1
powershell -ExecutionPolicy Bypass -File .\install.ps1
```

## Check what you downloaded

Every release publishes `SHA256SUMS` and a **build provenance attestation** for each file. The
script checks the SHA-256 for you. The checksum proves the file arrived intact, but it comes from
the same release, so it cannot prove the release itself is genuine. The attestation can: it is
signed by GitHub and says which workflow, repository and commit built the file. To check it
yourself, with the [GitHub CLI](https://cli.github.com):

```sh
gh attestation verify spendbranch-<version>-<system>.tar.gz -R SpendBranch/SpendBranch_CLI
gh attestation verify install.sh -R SpendBranch/SpendBranch_CLI
```

## Install by hand

Get the archive for your system from the [latest release](https://github.com/SpendBranch/SpendBranch_CLI/releases/latest),
together with `SHA256SUMS`:

| System | Archive |
| --- | --- |
| Linux (Intel/AMD), any distribution | `spendbranch-<version>-linux-x64.tar.gz` |
| Linux (ARM), any distribution | `spendbranch-<version>-linux-arm64.tar.gz` |
| macOS (Apple silicon) | `spendbranch-<version>-macos-arm64.tar.gz` |
| macOS (Intel) | `spendbranch-<version>-macos-x64.tar.gz` |
| Windows (Intel/AMD) | `spendbranch-<version>-windows-x64.zip` |
| Windows (ARM) | `spendbranch-<version>-windows-arm64.zip` |

Check it: the sum printed must match the line for your archive in `SHA256SUMS`.

```sh
sha256sum -c SHA256SUMS --ignore-missing          # Linux
shasum -a 256 -c SHA256SUMS --ignore-missing      # macOS
```

```powershell
Get-FileHash .\spendbranch-<version>-windows-x64.zip -Algorithm SHA256   # Windows
```

**Linux and macOS**: into `~/.local/bin`.

```sh
tar -xzf spendbranch-<version>-<system>.tar.gz
mkdir -p ~/.local/bin
mv spendbranch-<version>-<system>/spendbranch ~/.local/bin/
spendbranch --version
```

If `spendbranch` is not found, add `~/.local/bin` to your `PATH` (for example, add
`export PATH="$HOME/.local/bin:$PATH"` to `~/.bashrc` or `~/.zshrc`) and open a new terminal.

**Windows** (PowerShell): into `%LOCALAPPDATA%\Programs\spendbranch`. The zip holds
`spendbranch.exe` at its root, and `spendbranchw.exe`, which runs it on a schedule without opening
a window: keep the two together.

```powershell
$dir = "$env:LOCALAPPDATA\Programs\spendbranch"
Expand-Archive .\spendbranch-<version>-windows-x64.zip -DestinationPath $dir -Force
$key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment', $true)
$path = $key.GetValue('Path', '', 'DoNotExpandEnvironmentNames') # keeps %VARIABLES% as they are
$key.SetValue('Path', "$path;$dir", 'ExpandString')
$key.Close()
[Environment]::SetEnvironmentVariable('SPENDBRANCH_INSTALLER', $null, 'User') # tells open programs to read it again
```

Open a new terminal, run `spendbranch --version`, then `spendbranch setup`.

The builds are **not signed** yet, so a program downloaded with the browser may be stopped the
first time it runs: on macOS, run `xattr -d com.apple.quarantine ~/.local/bin/spendbranch` once; on
Windows, choose "More info" then "Run anyway" in SmartScreen. The install script is not affected.

## After installing

`setup` connects this device to your organization, finds Claude Code, Codex, Cursor and GitHub
Copilot, asks which folders to collect, turns on reading, installs session-end hooks for Claude Code
and Codex, schedules a sync every 30 minutes and at login (which also collects Cursor and Copilot),
and sends what is already there. An agent your company did not authorize is left out. It is safe to
run again.

```sh
spendbranch status    # what is connected, what is waiting, and what to fix
```

Codex runs a new hook only after you trust it: open Codex and review it under `/hooks`.

### Choose what is collected

On a computer that also holds personal work, collect only your work folders, or everything but the
personal ones:

```sh
spendbranch projects only ~/work          # only these folders
spendbranch projects exclude ~/personal   # or leave one out
spendbranch projects                      # show the choice
spendbranch sync --dry-run                # what would be uploaded now; sends nothing
```

A transcript kept outside the agent's folder (a copy, a backup) can be read too, under the same
choice of folders: `spendbranch sync --path <file>`. A `rollout-*.jsonl` (or `.jsonl.zst`) is
taken for Codex, any other `.jsonl` for Claude Code. What was already sent is not sent again.

- The folder is the one the agent was working in, and a folder covers everything inside it. Usage
  of no known folder is left out by `only` and collected otherwise. That is the case of a folder
  opened in VS Code over SSH, WSL or a container, and of a Copilot chat in a window with several
  folders open: the chat does not say which one it is about. Such a chat is left out whenever any of
  those folders is.
- While a folder is left out (or `only` some are collected), usage whose folder is written down but
  cannot be read waits on your computer: a Cursor conversation record or a VS Code workspace file
  that is too large, damaged or not allowed to be read. It counts as a gap, `status` shows it, and
  it is sent, or left out, once the folder can be read.
- The choice is applied on your computer, before anything is kept for upload, and your organization
  is not told that there is one. `setup` asks once, on a terminal; without one, every folder is
  collected.
- Leaving a folder out discards what of it was waiting to upload. Taking it back does not send what
  you did there meanwhile. What was already uploaded stays on the server.
- When this computer's clock was wrong as you changed the choice, the change counts from the next
  sync. What was not read before that sync and may be from a folder left out is not sent.
- Orca keeps its git worktrees in `~/orca/workspaces`. With `only`, that folder has to be on the
  list too: `spendbranch projects include ~/orca/workspaces`. `projects` and `status` say so when
  it is missing.
- A worktree removed before the next sync keeps its repository in Claude Code sessions, as long as
  the hook or a sync saw the folder while it existed.
- OpenTelemetry does not say the folder, so `spendbranch relay` discards everything while a folder
  is left out.
- `spendbranch disable <agent>` pauses an agent: what was waiting is discarded, and what you do
  while it is off is never read. `setup` leaves it off; `spendbranch enable <agent>`
  or `spendbranch setup --source <agent>` turns it on.
- `logout` does not pause: back in the same organization, what the agents still on did meanwhile is
  sent too, and the login says so before asking you to confirm. To leave it out, run
  `spendbranch disable <agent>` before you log in again.
- `spendbranch otel` and `spendbranch relay` need Claude Code to be on
  (`spendbranch enable claude-code`).

### How uploads behave

- `sync` reads what is new into a local buffer, then sends the buffer in batches. Nothing leaves
  the buffer until the server has answered for it.
- An event dated more than a day ahead of your computer's clock waits in the buffer until the date
  and time are right, for up to 45 days. `status` says how many are waiting.
- The buffer holds 100,000 events or 50 MB. When it is full, reading waits for room. A single read
  bigger than that, like the first one of a long history, still goes in whole.
- The end of a session starts a sync at most every 2 minutes; any other hook event at most every
  10 minutes.
- A sync started by the schedule or by a hook also puts back the schedule and the hooks that `setup`
  installed, when they are gone or were written by an older version. What you took out with
  `spendbranch hooks uninstall <agent>` or `spendbranch logout`, or turned off with
  `spendbranch disable <agent>`, stays out. A schedule from before it was told where git is learns
  it the same way, from a hook that finds git. A schedule you turned off with the system's own tools
  (Task Scheduler, `systemctl --user disable`, a commented crontab line, `launchctl disable`) stays off.
- When the buffer had no room for everything, the same run reads once more after sending.
- After a failed upload the next try waits longer each time, and `status` says why. On a terminal,
  `spendbranch sync` tries at once, unless the server asked for a pause.
- The schedule has an environment of its own. `setup` tells it the agents' folders that are set in
  your terminal (`CLAUDE_CONFIG_DIR`, `CODEX_HOME` and the like), except on Windows, where a task
  reads only your user variables. A proxy (`HTTPS_PROXY`) is never written down, because it may
  carry a password: if this computer only reaches the internet through it, set it for your whole
  session, not only in the terminal.
- Without git on the computer, sessions are sent without their repository. `setup` and `status`
  say so.
- During a sync, what the company authorized is asked at most every 10 minutes, or on every sync
  while it keeps an agent from being read; `spendbranch status` always asks the server.
- A batch the server refuses as out of contract, or as too large, is split until the item at
  fault is alone; only that item is dropped, and `status` counts it. When one after another is
  refused and nothing goes through, the sync stops and the rest stays in the buffer.
- A batch that keeps getting server errors is split the same way. An item that keeps failing on its
  own is never dropped: it stays in the buffer, is tried again on later uploads, and `status` says so.
- An agent turned off, a folder left out or a logout while a sync waits to try again takes effect
  at once: what it left out is not sent.

## Uninstall

One command removes everything SpendBranch put on this computer:

```sh
spendbranch uninstall
```

It asks first, then:

1. disconnects the device (revokes it on the server and deletes its key);
2. removes the Claude Code and Codex hooks (other hooks stay untouched), the
   `.spendbranch.bak` copies kept beside those files, and the scheduled sync;
3. takes out the `PATH` lines the install script added (on Windows, the folder in your user
   `Path`);
4. deletes the data folder and the program itself.

`spendbranch uninstall --yes` does the same without the question, for scripts.

A step that fails does not stop the others, and each one says what is left. If a hook could not be
removed, the program, its `PATH` lines and the data folder stay, because the agent would still start
it: fix the file it names and run `spendbranch uninstall` again.

If the computer stopped while a shell startup file was being changed, the file as it was is beside
it, ending in `.spendbranch.bak`. The next `uninstall` never writes over that copy: it says where it
is and leaves both. Keep the right one, delete the copy and run it again.

If you set `SPENDBRANCH_HOME` to a folder that is not named `spendbranch`, that folder is left as
it is: delete what you want from it yourself.

### By hand

If the program is already gone, remove what is left:

| What | macOS, Linux | Windows |
| --- | --- | --- |
| Program | `~/.local/bin/spendbranch` | `%LOCALAPPDATA%\Programs\spendbranch` |
| PATH | the line marked `# added by the SpendBranch CLI installer` in `~/.profile`, `~/.bashrc`, `~/.bash_profile`, `~/.zshrc`, and `~/.config/fish/conf.d/spendbranch.fish` | that folder in your user `Path` |
| Data | `~/.config/spendbranch` (or `$XDG_CONFIG_HOME/spendbranch`) | `%APPDATA%\spendbranch` |
| Hooks | the `spendbranch hook` entries in `~/.claude/settings.json` and `~/.codex/hooks.json`, and the `.spendbranch.bak` file beside each | the same, under your user folder |
| Schedule | `systemctl --user disable --now spendbranch-sync.timer` (or the `# spendbranch-sync` crontab lines); macOS: `launchctl unload ~/Library/LaunchAgents/com.spendbranch.sync.plist`, then delete that file | `schtasks /Delete /TN SpendBranchSync /F` |

The device stays registered until it expires; revoke it in "My devices" on the web.
