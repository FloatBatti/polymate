#!/bin/sh
# Regenerates CREDITS.md, which Configuration › About embeds, from the whole
# git history: every commit author once, bots left out, sorted by name, in
# two groups: Polymate's maintainers, and everyone else, the people who wrote
# gentle-shell-gpui (Gentle Shell's desktop app), which Polymate is built on.
# `.mailmap` merges one person's names and addresses and maps them to their
# GitHub noreply address, which is where the @login comes from.
#
# Run from a full clone (a shallow one would drop people): scripts/credits.sh
set -eu

# Polymate's maintainers, by GitHub login (else name), lowercase, one per
# word.
maintainers="floatbatti"

cd "$(git rev-parse --show-toplevel)"
if [ "$(git rev-parse --is-shallow-repository)" = true ]; then
    echo "credits: shallow clone; run 'git fetch --unshallow' first" >&2
    exit 1
fi

# Each author once, as `M - Name (@login)` for a maintainer and
# `U - Name (@login)` for everyone else.
authors=$(
    git log --use-mailmap --format='%aN%x09%aE' HEAD |
        awk -F '\t' -v maintainers=" $maintainers " '
            $1 ~ /\[bot\]$/ || $2 ~ /\[bot\]@/ { next }
            {
                login = ""
                if ($2 ~ /@users\.noreply\.github\.com$/) {
                    login = substr($2, 1, index($2, "@") - 1)
                    sub(/^[0-9]+\+/, "", login)
                }
                key = login != "" ? tolower(login) : tolower($1)
                if (key in seen) next
                seen[key] = 1
                group = index(maintainers, " " key " ") ? "M" : "U"
                print group " " (login != "" ? "- " $1 " (@" login ")" : "- " $1)
            }' |
        LC_ALL=C sort -f
)
polymate=$(printf '%s\n' "$authors" | sed -n 's/^M //p')
upstream=$(printf '%s\n' "$authors" | sed -n 's/^U //p')
if [ -z "$polymate" ] || [ -z "$upstream" ]; then
    echo "credits: no authors found for one of the groups" >&2
    exit 1
fi

cat >CREDITS.md <<EOF
# Credits

Polymate is built on [gentle-shell-gpui](https://github.com/Gentleman-Programming/gentle-shell-gpui), the desktop app of [Gentle Shell](https://github.com/Gentleman-Programming/gentle-shell). The people under **Gentle Shell desktop app** wrote that app, the code Polymate starts from; **Polymate** lists who maintains Polymate. Configuration › About shows both lists in the app, built in.

Generated from the git history by \`scripts/credits.sh\` (bots left out; \`.mailmap\` merges a person's names and addresses and links them to their GitHub account). Don't edit it by hand: add a \`.mailmap\` line if needed, run the script from a full clone and commit the result.

## Polymate

$polymate

## Gentle Shell desktop app (gentle-shell-gpui)

$upstream
EOF
