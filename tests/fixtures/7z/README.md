# .7z files with symbolic links

Used by `tests/services/archive.test.js` ("links in a .7z never reach the
destination"). In each test the archive is extracted to `<case>/dest`, and
`<case>/victim` is the folder the escaping links point at.

| File | Entries | Made on |
|---|---|---|
| `symlink-escape-pak.7z` | `Good_P.pak`, `link -> ../../victim`, `link/evil.txt` | Linux |
| `symlink-escape-mod.7z` | `EvilMod/Scripts/main.lua`, `EvilMod/link -> ../../../victim`, `EvilMod/link/evil.txt` | Linux |
| `symlink-inside-linux.7z` | `LinkMod/Scripts/main.lua`, `LinkMod/Scripts/alias.lua -> main.lua` | Linux |
| `symlink-inside-windows.7z` | the same as a Windows symbolic link | Windows |

The Linux ones: `make-linux-fixtures.sh <7zz> <out dir>`, with `7zz` from
7-Zip 26.06 for Linux (`7z2606-linux-x64.tar.xz`), run in WSL. The Windows
one: with Developer Mode on (or elevated), in an empty folder,

```
mkdir LinkMod\Scripts
echo print("hi")> LinkMod\Scripts\main.lua
mklink LinkMod\Scripts\alias.lua main.lua
resources\7zip\7za.exe a -snl symlink-inside-windows.7z LinkMod
```

(the last line with the path to HZMM's `7za.exe`; `-snl` stores the link
as a link).
