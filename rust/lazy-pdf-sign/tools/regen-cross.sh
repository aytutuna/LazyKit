#!/bin/bash
# Makes testdata/pdf/signatures/cross again: this engine's files, the C# engine's, changed copies of both, and the verdicts the
# C# engine gives for all of them. Needs dotnet 10 and LAZYPDF_CORE (the path of LazyPDF.Core.csproj).
set -e
here="$(cd "$(dirname "$0")" && pwd)"
data="$here/../../../testdata/pdf/signatures"
cross="$data/cross"
rm -rf "$cross"
mkdir -p "$cross"
cd "$here/.."
LAZY_SIGN_WRITE_CROSS="$cross" cargo test -p lazy-pdf-sign --test cross write_the_vectors
dotnet run -c Release --project "$here/sigcross" -- gen "$cross" "$cross" "$data/swift-export.pfx"
LAZY_SIGN_WRITE_CROSS="$cross" cargo test -p lazy-pdf-sign --test cross write_the_changed
dotnet run -c Release --project "$here/sigcross" -- verify "$cross" > "$cross/expected.txt"
(cd "$data/.." && sed -i '/^[0-9a-f]* \*signatures\/cross\//d' SHA256SUMS && for f in signatures/cross/*; do sha256sum -b "$f"; done >> SHA256SUMS)
