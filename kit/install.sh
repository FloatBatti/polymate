#!/usr/bin/env bash
# float-ai bootstrap installer for macOS and Linux.
#
#   curl -fsSL https://raw.githubusercontent.com/FloatBatti/float-ai/main/install.sh | bash
#
# It checks git, PowerShell 7.5+ (pwsh) and Claude Code, clones float-ai (or updates an
# existing clone), puts the float-ai command on PATH and opens the float-ai menu.
# It never installs packages itself: when git or pwsh is missing it prints the command to run.
#
# Options (environment variables):
#   FLOAT_AI_HOME        Folder to clone into. Default: $HOME/float-ai
#   FLOAT_AI_REPO        Repository to clone. Default: https://github.com/FloatBatti/float-ai.git
#   FLOAT_AI_SKIP_RUN=1  Only clone or update; do not run float.ps1.
#
# Everything runs inside main, called on the last line, so a partial download runs nothing.

set -u

main() {
  local min_major=7 min_minor=5
  local dir="${FLOAT_AI_HOME:-$HOME/float-ai}"
  local repo="${FLOAT_AI_REPO:-https://github.com/FloatBatti/float-ai.git}"
  local os
  os="$(uname -s 2>/dev/null || echo unknown)"

  local c_reset='' c_title='' c_ok='' c_warn='' c_fail='' c_dim=''
  if [ -t 1 ]; then
    c_reset=$'\033[0m' c_title=$'\033[36m' c_ok=$'\033[32m' c_warn=$'\033[33m' c_fail=$'\033[31m' c_dim=$'\033[90m'
  fi

  step() {
    local color="$c_dim"
    case "$1" in
      ok) color="$c_ok" ;;
      missing|warning) color="$c_warn" ;;
      failed) color="$c_fail" ;;
      *) color="$c_title" ;;
    esac
    printf '  %s%-11s%s%s\n' "$color" "$1" "$c_reset" "$2"
  }
  hint() { printf '             %s%s%s\n' "$c_dim" "$1" "$c_reset"; }

  # Runs a command with its stdin on the terminal, even when this script is piped into bash.
  with_tty() {
    if [ -t 0 ]; then
      "$@"
    elif (exec </dev/tty) 2>/dev/null; then
      "$@" </dev/tty
    else
      "$@"
    fi
  }

  printf '\n%sfloat-ai installer%s\n\n' "$c_title" "$c_reset"

  # 1. git
  if command -v git >/dev/null 2>&1; then
    step ok "$(git --version | sed 's/^git version /git /')"
  else
    step missing git
    case "$os" in
      Darwin) hint 'Install it with: brew install git   (or: xcode-select --install)' ;;
      *) hint 'Install it with your package manager, for example: sudo apt install git   (or: sudo dnf install git)' ;;
    esac
    hint 'Then run this installer again.'
    return 1
  fi

  # 2. PowerShell 7.5+
  local pwsh_version='' major=0 minor=0
  if command -v pwsh >/dev/null 2>&1; then
    pwsh_version="$(pwsh -NoProfile -NonInteractive -Command '$PSVersionTable.PSVersion.ToString()' 2>/dev/null </dev/null | tr -d '\r')"
    major="$(printf '%s' "$pwsh_version" | sed -n 's/^\([0-9][0-9]*\)\.\([0-9][0-9]*\).*/\1/p')"
    minor="$(printf '%s' "$pwsh_version" | sed -n 's/^\([0-9][0-9]*\)\.\([0-9][0-9]*\).*/\2/p')"
    major="${major:-0}" minor="${minor:-0}"
  fi
  if [ "$major" -gt "$min_major" ] || { [ "$major" -eq "$min_major" ] && [ "$minor" -ge "$min_minor" ]; }; then
    step ok "PowerShell $major.$minor (pwsh)"
  else
    if [ -n "$pwsh_version" ]; then
      step missing "PowerShell $min_major.$min_minor or later (found $pwsh_version)"
    else
      step missing "PowerShell $min_major.$min_minor or later (pwsh)"
    fi
    case "$os" in
      Darwin) hint 'Install it with: brew install --cask powershell' ;;
      *) hint 'Install it: https://learn.microsoft.com/powershell/scripting/install/installing-powershell-on-linux' ;;
    esac
    hint 'Then open a new terminal and run this installer again.'
    return 1
  fi

  # 3. Claude Code (optional for the install itself)
  if command -v claude >/dev/null 2>&1; then
    step ok 'Claude Code (claude)'
  else
    step warning 'Claude Code (claude) was not found; float-ai sets it up, so install it too:'
    hint 'https://code.claude.com/docs/en/setup'
  fi

  # 4. Clone or update
  if [ -d "$dir/.git" ] && [ -f "$dir/float.ps1" ]; then
    step updating "$dir (git pull --ff-only)"
    if git -C "$dir" pull --ff-only --quiet </dev/null; then
      step ok "float-ai is up to date in $dir"
    else
      step warning 'Could not update (local changes or no network?); keeping the current copy.'
    fi
  else
    if [ -d "$dir" ] && [ -n "$(ls -A "$dir" 2>/dev/null)" ]; then
      step failed "$dir exists and is not a float-ai clone."
      hint 'Move it away, or choose another folder with FLOAT_AI_HOME, and run this installer again.'
      return 1
    elif [ -e "$dir" ] && [ ! -d "$dir" ]; then
      step failed "$dir exists and is not a folder."
      hint 'Choose another folder with FLOAT_AI_HOME and run this installer again.'
      return 1
    fi
    step cloning "$repo -> $dir"
    if ! git clone --quiet "$repo" "$dir" </dev/null; then
      step failed 'git clone failed'
      return 1
    fi
    step ok "float-ai cloned into $dir"
  fi

  # 5. float-ai command and menu
  local script="$dir/float.ps1"
  if [ "${FLOAT_AI_SKIP_RUN:-}" = 1 ]; then
    step skipped 'float.ps1 (FLOAT_AI_SKIP_RUN=1)'
    printf '\n%sDone. Open the menu with: pwsh %s   (or float-ai, once linked)%s\n' "$c_title" "$script" "$c_reset"
    return 0
  fi

  local link_code=0 on_path=0
  with_tty pwsh -NoProfile -File "$script" link || link_code=$?
  if [ "$link_code" -eq 0 ]; then
    step ok 'float-ai command added to PATH'
    on_path=1
  elif [ "$link_code" -eq 3 ]; then
    step warning 'float-ai command written, but its folder is not on your PATH (see the line above).'
  else
    step warning "Could not add the float-ai command (float.ps1 link exited with code $link_code)."
  fi

  step opening 'float-ai menu'
  local menu_code=0
  with_tty pwsh -NoProfile -File "$script" || menu_code=$?

  if [ "$on_path" -eq 1 ]; then
    printf '\n%sDone. Open the menu later with: float-ai   (in a new terminal)%s\n' "$c_title" "$c_reset"
  else
    printf '\n%sDone. Open the menu later with: pwsh %s   (or add the float-ai folder to your PATH)%s\n' "$c_title" "$script" "$c_reset"
  fi
  return "$menu_code"
}

main "$@"
