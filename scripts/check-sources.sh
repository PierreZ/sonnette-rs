#!/usr/bin/env bash
# Every public item of `sonnette-core` and `sonnette` says where it comes from.
#
# Its doc comment has a paragraph that starts with "Source:" and names a source
# (Doorman, a paper, a file of docs/design) or an entry (`D7`, `OQ-S12`). This
# prints each item that has none, and each name of a design file, of a section or
# of an entry that does not exist. It prints nothing when all is well.
#
# An item is a module, a type, a trait, a function or a method. The fields and
# variants of a type, and the associated constants and types of a trait, are
# covered by what they belong to. The line numbers of Doorman are not checked.
#
# Needs cargo and jq. rustdoc has the list of the public items as JSON. That
# output is unstable, hence RUSTC_BOOTSTRAP, which changes nothing else: the
# toolchain is pinned, so the format moves only with rust-toolchain.toml.
set -euo pipefail
cd "$(dirname "$0")/.."

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# One line for each item: where it is, a tab, and its paragraphs "Source:".
for crate in sonnette-core sonnette; do
  RUSTC_BOOTSTRAP=1 cargo rustdoc --quiet -p "$crate" --all-features --target-dir target/sources \
    -- -Z unstable-options --output-format json
  jq -r '
    (.root | tostring) as $root
    | .index as $index
    | ([$index[].inner.trait?.items // [] | .[] | tostring]) as $of_traits
    | $index | to_entries[]
    | .key as $id | .value
    | select(.crate_id == 0 and $id != $root)
    | (.inner | keys[0]) as $kind
    | select($kind | IN("module", "struct", "enum", "trait", "type_alias", "function", "constant", "static", "macro"))
    | select(.visibility == "public" or ($id | IN($of_traits[])))
    | [ "\(.span.filename):\(.span.begin[0]): \(.name)",
        (.docs // "" | split("\n\n") | map(select(startswith("Source:")) | gsub("\\s+"; " ")) | join(" ; ")) ]
    | @tsv
  ' "target/sources/doc/${crate//-/_}.json" >> "$work/items"
done

# A new format of the JSON must not look like a success.
if [ "$(wc -l < "$work/items")" -lt 200 ]; then
  echo "found only $(wc -l < "$work/items") public items: did the JSON of rustdoc change?"
  exit 1
fi

names='Doorman|ATC.22|SOSP.07|EECS-2011-18|docs/design/[a-z-]+\.md'
awk -F '\t' -v names="$names" '$2 !~ names { print $1 " names no source" }' "$work/items" > "$work/wrong"

# The entries, and the sections of the design files, as "file<tab>title".
{
  sed -nE 's/^## (D[0-9]+)\..*/\1/p' docs/design/deviations.md
  sed -nE 's/^(### |\| )(OQ-[PS][0-9]+).*/\2/p' docs/design/open-questions.md
} > "$work/entries"
for file in docs/design/*.md; do
  # "Release (client to allocator)" is cited as "Release", and "Two levels: tenants,
  # then clients" as "Two levels".
  sed -nE "s|^#+ (.*)|$file\t\1|p" "$file" | sed -E 'p; s/ \([^)]*\)$//p; s/: .*//' | tr -d '`'
done > "$work/sections"

while IFS=$'\t' read -r item source; do
  grep -oE '\b(D[0-9]+|OQ-[PS][0-9]+)\b' <<< "$source" | sort -u | while read -r entry; do
    grep -qxF "$entry" "$work/entries" || echo "$item names $entry, which does not exist"
  done || true
  # `docs/design/ring.md`, "The list" and "The client"; ...
  tr ';' '\n' <<< "$source" | tr -d '`' | while read -r part; do
    file=$(grep -oE 'docs/design/[a-z-]+\.md' <<< "$part" | head -n 1) || continue
    [ -e "$file" ] || echo "$item names $file, which does not exist"
    grep -oE '"[^"]+"' <<< "$part" | tr -d '"' | while read -r title; do
      grep -qxF "$file"$'\t'"$title" "$work/sections" || echo "$item names \"$title\", which is not a section of $file"
    done || true
  done
done < "$work/items" >> "$work/wrong"

sort -u "$work/wrong"
[ ! -s "$work/wrong" ]
