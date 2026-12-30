#!/bin/sh
# End-to-end test of install/install.sh: installer-test.sh <binary> <target>
# Packages <binary> the way the release does, then installs it from that folder into throwaway
# HOMEs. Never touches the real HOME. Run by the CI on Linux and macOS.
set -eu

bin=$1 target=$2
root=$(cd "$(dirname "$0")/../.." && pwd)
script="$root/install/install.sh"
version="0.0.0-test"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

dist="$work/dist"
sh "$root/.github/scripts/package.sh" "$bin" "$version" "$target" "$dist"
(cd "$dist" && if command -v sha256sum > /dev/null; then sha256sum -- * ; else shasum -a 256 -- * ; fi > "$work/SHA256SUMS") && mv "$work/SHA256SUMS" "$dist/"

failures=0
check() {
  if eval "$2"; then
    echo "ok   - $1"
  else
    echo "FAIL - $1"
    failures=$((failures + 1))
  fi
}

# run_installer <home> [VAR=value ...]: runs the script piped into sh, as `curl | sh` does.
run_installer() {
  home=$1
  shift
  mkdir -p "$home"
  env -i HOME="$home" SHELL=/bin/bash PATH=/usr/bin:/bin:/usr/sbin:/sbin \
    SPENDBRANCH_DOWNLOAD_URL="$dist" SPENDBRANCH_VERSION="$version" "$@" \
    sh < "$script" > "$home/out.txt" 2>&1
}

# shellcheck disable=SC2016 # the line the installer writes, unexpanded
line='export PATH="$HOME/.local/bin:$PATH"'

# A first install, then the same again: one program, one PATH line per file.
h="$work/a"
mkdir -p "$h" && : > "$h/.bashrc"
check "installs and the program runs" "run_installer '$h' && '$h/.local/bin/spendbranch' --version > /dev/null"
check "verifies the checksum" "grep -q 'checksum verified' '$h/out.txt'"
check "without a terminal, setup is only suggested" "grep -q 'in a terminal to connect this device' '$h/out.txt'"
check "a second install works" "run_installer '$h' && '$h/.local/bin/spendbranch' --version > /dev/null"
check "the profile file has the PATH line once" "[ \"\$(grep -cxF '$line' '$h/.profile')\" = 1 ]"
check "the bashrc file has the PATH line once" "[ \"\$(grep -cxF '$line' '$h/.bashrc')\" = 1 ]"
check "no zsh file for a bash user without one" "[ ! -e '$h/.zshrc' ]"
check "the new PATH finds the program" "env -i HOME='$h' PATH=/usr/bin:/bin sh -c '. \"\$HOME/.profile\"; command -v spendbranch' | grep -qx '$h/.local/bin/spendbranch'"
check "no temporary file is left beside it" "[ -z \"\$(ls -A '$h/.local/bin' | grep -v '^spendbranch\$')\" ]"

# zsh and fish users get their own files.
h="$work/b"
mkdir -p "$h/.config/fish"
check "a zsh user gets ~/.zshrc" "run_installer '$h' SHELL=/bin/zsh && grep -qxF '$line' '$h/.zshrc'"
check "a fish user gets conf.d/spendbranch.fish" "grep -qxF \"fish_add_path '$h/.local/bin'\" '$h/.config/fish/conf.d/spendbranch.fish'"

# Opting out of PATH changes and setup.
h="$work/c"
check "SPENDBRANCH_NO_MODIFY_PATH leaves the shell files alone" "run_installer '$h' SPENDBRANCH_NO_MODIFY_PATH=1 SPENDBRANCH_NO_SETUP=1 && [ ! -e '$h/.profile' ] && [ -x '$h/.local/bin/spendbranch' ]"
check "SPENDBRANCH_NO_SETUP only says the next step" "grep -q 'setup. to connect this device' '$h/out.txt'"

# The next step keeps the server this run was given, so the line can be copied as it is.
h="$work/server"
check "the next step names the server" "run_installer '$h' SPENDBRANCH_SERVER=https://spend.example SPENDBRANCH_NO_SETUP=1 && grep -qF 'run \`spendbranch setup --server https://spend.example\` to connect' '$h/out.txt'"
check "without a terminal too" "run_installer '$h' SPENDBRANCH_SERVER=https://spend.example && grep -qF 'setup --server https://spend.example\` in a terminal' '$h/out.txt'"
check "a server that is not a plain address is not repeated" "run_installer '$h' 'SPENDBRANCH_SERVER=https://a;id' SPENDBRANCH_NO_SETUP=1 && grep -qF 'run \`spendbranch setup\` to connect' '$h/out.txt'"

# On a terminal the installer runs setup: a program that only ends with a code stands in for the
# CLI. Needs util-linux's script(1) for the terminal (not on macOS, nor on Alpine).
if script --version 2> /dev/null | grep -q util-linux; then
  stub="$work/stub"
  mkdir -p "$stub"
  # shellcheck disable=SC2016 # the stub's own variables
  printf '#!/bin/sh\n[ "$1" = setup ] || exit 0\necho "setup ran"\nexit "$STUB_CODE"\n' > "$stub/program"
  sh "$root/.github/scripts/package.sh" "$stub/program" "$version" "$target" "$stub/dist"
  (cd "$stub/dist" && sha256sum -- * > ../SHA256SUMS && mv ../SHA256SUMS .)
  # on_terminal <home> <code setup ends with> [VAR=value ...]
  on_terminal() {
    home=$1 code=$2
    shift 2
    mkdir -p "$home"
    env -i HOME="$home" SHELL=/bin/sh PATH=/usr/bin:/bin TERM=dumb STUB_CODE="$code" \
      SPENDBRANCH_DOWNLOAD_URL="$stub/dist" SPENDBRANCH_VERSION="$version" "$@" \
      script -qec "sh < '$script'" /dev/null > "$home/out.txt" 2>&1 < /dev/null
  }
  h="$work/tty"
  check "on a terminal, setup runs" "on_terminal '$h' 0 && grep -q 'setup ran' '$h/out.txt'"
  check "a setup without any server is an install that worked" "on_terminal '$h' 2 && ! grep -q 'did not finish' '$h/out.txt'"
  check "a setup that failed is this run's result" "! on_terminal '$h' 1 SPENDBRANCH_SERVER=https://spend.example"
  check "and the way back names the server" "grep -qF 'then run \`spendbranch setup --server https://spend.example\`' '$h/out.txt'"
  check "a server that setup refuses is a failure" "! on_terminal '$h' 2 SPENDBRANCH_SERVER=nonsense"
else
  echo "skip - setup on a terminal: no util-linux script(1) here"
fi

# A folder of its own, with a space and a quote in its name.
h="$work/d"
odd="$work/d/my bin's"
check "installs into SPENDBRANCH_INSTALL_DIR" "run_installer '$h' \"SPENDBRANCH_INSTALL_DIR=$odd\" && [ -x \"$odd/spendbranch\" ]"
check "that folder is on the new PATH, quoted" "env -i HOME='$h' PATH=/usr/bin:/bin sh -c '. \"\$HOME/.profile\"; command -v spendbranch' | grep -qxF \"$odd/spendbranch\""

# A temporary folder that cannot run programs. Needs a mount of its own, so Linux with user
# namespaces.
if unshare -rm true 2> /dev/null; then
  h="$work/noexec"
  mkdir -p "$h/tmp"
  check "a temporary folder mounted noexec still installs" "unshare -rm sh -c 'mount -t tmpfs -o noexec tmpfs \"\$1/tmp\" && env -i HOME=\"\$1\" TMPDIR=\"\$1/tmp\" SHELL=/bin/sh PATH=/usr/bin:/bin SPENDBRANCH_DOWNLOAD_URL=\"\$2\" SPENDBRANCH_VERSION=\"\$3\" SPENDBRANCH_NO_SETUP=1 sh < \"\$4\"' sh '$h' '$dist' '$version' '$script' > '$h/out.txt' 2>&1 && [ -x '$h/.local/bin/spendbranch' ]"
else
  echo "skip - a noexec temporary folder: no user namespaces here"
fi

# A shell file that cannot be written: said, and never taken for one that already has the line.
h="$work/shut"
mkdir -p "$h/.profile"
check "a shell file that cannot be written is named" "run_installer '$h' && grep -q 'could not write ~/.profile' '$h/out.txt' && ! grep -q 'already in your shell files' '$h/out.txt'"

# A wget that cannot be held to https (BusyBox) is refused before it downloads anything.
h="$work/busybox"
mkdir -p "$h/bin"
for tool in sh cat uname id mktemp rm grep sed tr tail basename dirname awk wc cut mkdir sleep env; do
  ln -s "$(command -v "$tool")" "$h/bin/$tool"
done
# shellcheck disable=SC2016 # the stub's own variables
printf '#!/bin/sh\n[ "$1" = --help ] && { echo "Usage: wget [-cqS] URL"; exit; }\n: > "$HOME/downloaded"\n' > "$h/bin/wget"
chmod 755 "$h/bin/wget"
check "a wget without --https-only is refused" "! run_installer '$h' PATH='$h/bin' SPENDBRANCH_DOWNLOAD_URL=https://example.invalid && grep -q 'install curl' '$h/out.txt' && [ ! -e '$h/downloaded' ]"

# A program that does not run here, and an installer stopped while it tries it: nothing is left.
release_of() { # folder, what the program does
  mkdir -p "$1"
  printf '#!/bin/sh\n%s\n' "$2" > "$1/program"
  sh "$root/.github/scripts/package.sh" "$1/program" "$version" "$target" "$1/dist"
  (cd "$1/dist" && if command -v sha256sum > /dev/null; then sha256sum -- * ; else shasum -a 256 -- * ; fi > ../SHA256SUMS && mv ../SHA256SUMS .)
}
release_of "$work/broken" 'exit 1'
h="$work/f"
check "a program that does not run is refused and leaves nothing" "! run_installer '$h' SPENDBRANCH_DOWNLOAD_URL='$work/broken/dist' && grep -q 'does not run' '$h/out.txt' && [ -z \"\$(ls -A '$h/.local/bin')\" ]"
# shellcheck disable=SC2016 # the program's own variable
release_of "$work/stopped" 'kill -TERM "$PPID"'
h="$work/g"
check "an installer stopped halfway leaves nothing" "! run_installer '$h' SPENDBRANCH_DOWNLOAD_URL='$work/stopped/dist' && [ -d '$h/.local/bin' ] && [ -z \"\$(ls -A '$h/.local/bin')\" ]"

# Refusals: nothing is installed.
h="$work/e"
cp -R "$dist" "$work/bad"
awk '{ print "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855", $2 }' "$dist/SHA256SUMS" > "$work/bad/SHA256SUMS"
check "a wrong checksum is refused" "! run_installer '$h' SPENDBRANCH_DOWNLOAD_URL='$work/bad'"
check "and says so" "grep -q 'checksum mismatch' '$h/out.txt'"
check "and installs nothing" "[ ! -e '$h/.local/bin/spendbranch' ] && [ ! -e '$h/.profile' ]"
check "a missing SHA256SUMS line is refused" "printf '' > '$work/bad/SHA256SUMS' && ! run_installer '$h' SPENDBRANCH_DOWNLOAD_URL='$work/bad' && [ ! -e '$h/.local/bin/spendbranch' ]"
check "a version that is not one is refused" "! run_installer '$h' 'SPENDBRANCH_VERSION=1.0;id' && grep -q 'not a version' '$h/out.txt'"
check "an http:// address is refused" "! run_installer '$h' SPENDBRANCH_DOWNLOAD_URL=http://example.com && grep -q 'only https://' '$h/out.txt'"
check "without a version the repository copy stops" "! run_installer '$h' SPENDBRANCH_VERSION= && grep -q 'no version' '$h/out.txt'"

echo
if [ "$failures" -ne 0 ]; then
  echo "$failures check(s) failed"
  exit 1
fi
echo "all installer checks passed"
