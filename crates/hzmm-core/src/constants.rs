//! ipc/constants.ts

/// The default mods every UE4SS release carries (hidden in the Library).
pub const BUILTIN_MODS: &[&str] = &[
    "BPML_GenericFunctions",
    "BPModLoaderMod",
    "CheatManagerEnablerMod",
    "ConsoleCommandsMod",
    "ConsoleEnablerMod",
    "Keybinds",
    "LineTraceMod",
    "SplitScreenMod",
    "shared",
    "ActorDumperMod",
    "jsbLuaProfilerMod",
];

pub fn is_builtin_mod(name: &str) -> bool {
    BUILTIN_MODS.contains(&name)
}

pub const CONFIG_EXTENSIONS: &[&str] =
    &[".ini", ".cfg", ".conf", ".json", ".toml", ".yaml", ".yml", ".lua", ".xml", ".txt"];
