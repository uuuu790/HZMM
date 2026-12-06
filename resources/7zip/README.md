# 7-Zip for .7z mods

HZMM opens `.7z` mods with 7-Zip's console tool, `7za.exe`, kept here
instead of coming from the `7zip-bin` package: that package's last release
(5.2.0, 2022) still carries 7-Zip 21.07. 7-Zip has fixed security bugs
since: CVE-2025-11001 and CVE-2025-11002 (links in ZIP archives, 25.00),
CVE-2026-14266 (XZ, 26.02), and ones it has not named (26.02 to 26.06).
HZMM hands 7za only files that start with the 7z signature, so not every
one of them is reachable through it, but for the unnamed ones nobody can
say which are.

| | |
|---|---|
| Version | 7-Zip 26.06 (2026-11-06), x64 |
| From | `7z2606-extra.7z`, linked from https://www.7-zip.org/download.html (the 7-Zip author's release at https://github.com/ip7z/7zip/releases/tag/26.06) |
| `7z2606-extra.7z` SHA-256 | `396c180f12d2247c24b0b1fcd482c6fc2a2700f61211ffede1061dd971f5e104` (the same as the digest GitHub lists for that file) |
| `7za.exe` SHA-256 | `dd3757f31c97e33776f2590317d4fb12f2da075db3dbb1e3f94d0f2a01d84ffa` (`x64\7za.exe` in that archive) |
| License | `License.txt`, from the same archive: GNU LGPL, with parts under the BSD 3-clause and 2-clause licenses. It ships beside `7za.exe`, as it requires. |

`electron-builder.yml` copies this folder next to `app.asar` in the
packaged app (`extraResources`), where Windows can run it;
`src/main/services/seven-zip.ts` finds it there, or here when HZMM runs
from the source. `tests/services/seven-zip.test.js` checks that the file
here is this version, by its SHA-256.

## Updating

1. On https://www.7-zip.org/download.html, take the link to
   `7zXXXX-extra.7z` of the new version and download it into an empty
   folder.
2. Check its SHA-256 against the digest on that version's page at
   https://github.com/ip7z/7zip/releases.
3. Extract `x64\7za.exe` and `License.txt` over the two files here;
   `7za.exe` run without arguments prints the version.
4. Put the new version and hashes in this file, and the new `7za.exe`
   hash and version in `tests/services/seven-zip.test.js`; run
   `npm run check`.
