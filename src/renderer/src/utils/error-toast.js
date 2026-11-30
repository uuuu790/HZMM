import { reportToastOptions } from './report-bridge';

// Errors a player can act on, from their raw text to a plain sentence:
// - Node's "EBUSY: resource busy or locked" is a Windows sharing violation:
//   the game (it keeps every pak it mounted open while it runs) or another
//   program has the file open.
// - ARCHIVE_ONLY_UE4SS: the archive holds UE4SS itself and no mod of its own.
// - "UE4SS Mods folder not found": the mod needs UE4SS, which isn't installed.
// - INSTALL_INCOMPLETE: the archive's layout was misread; the old version is back.
const PLAIN_ERRORS = [
  {
    test: /\bEBUSY\b|resource busy or locked/i,
    key: 'errorFileInUse',
    fallback: 'The game or another program is using this mod file. Close the game, then try again.',
  },
  {
    test: /\bARCHIVE_ONLY_UE4SS\b/,
    key: 'errorArchiveOnlyUe4ss',
    fallback: 'This file holds UE4SS itself, not a mod. Install or update UE4SS from the UE4SS Engine card on the Home page.',
  },
  {
    test: /UE4SS Mods folder not found/i,
    key: 'errorUe4ssRequired',
    fallback: 'This mod needs UE4SS. Install it from the UE4SS Engine card on the Home page first.',
  },
  {
    // UE4SS repaired, the player's registry entries kept beside it for the next try.
    test: /\bUE4SS_REGISTRY_KEPT_ASIDE\b/,
    key: 'errorUe4ssRegistryKept',
    fallback: 'UE4SS is in place, but your mods.txt / mods.json entries could not be written back. They are saved beside it as .hzmm-before; click Repair again to bring them back.',
  },
  {
    // A replacement that didn't land where the game loads it: the install was rolled back.
    test: /\bINSTALL_INCOMPLETE\b/,
    key: 'errorInstallIncomplete',
    fallback: 'HZMM couldn\'t tell where this archive\'s files go, so your previous version was put back. Install it by hand as its mod page describes.',
  },
];

/** The error the way a player should read it. */
export function friendlyErrorText(t, err) {
  const text = typeof err === 'string' ? err : (err?.message || String(err ?? ''));
  const plain = PLAIN_ERRORS.find(p => p.test.test(text));
  return plain ? (t[plain.key] || plain.fallback) : text;
}

/** A failed install / update toast with "Report this problem": the toast shows
 *  the readable error, the report keeps the raw one. */
export function showErrorToast(addToast, t, prefix, err) {
  const raw = typeof err === 'string' ? err : (err?.message || String(err ?? ''));
  addToast(`${prefix}: ${friendlyErrorText(t, raw)}`, 'error', reportToastOptions(t, `${prefix}: ${raw}`));
}
