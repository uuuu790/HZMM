//! constants/themes.js + the colour half of hooks/useTheme.js: the six accent
//! presets and the CSS variables a preset sets on the page root.

pub struct Theme {
    pub id: &'static str,
    /// 50, 100, 200 … 900.
    pub accent: [&'static str; 10],
    /// `r,g,b` of the 500 shade.
    pub accent_rgb: &'static str,
    pub gradient_from: &'static str,
    pub gradient_to: &'static str,
    pub icon_hue_rotate: &'static str,
    pub orbs_light: [&'static str; 4],
    pub orbs_dark: [&'static str; 4],
}

const SHADES: [&str; 10] = ["50", "100", "200", "300", "400", "500", "600", "700", "800", "900"];

pub static THEME_PRESETS: [Theme; 6] = [
    Theme {
        id: "ember",
        accent: ["#fff7ed", "#ffedd5", "#fed7aa", "#fdba74", "#fb923c", "#f97316", "#ea580c", "#c2410c", "#9a3412", "#7c2d12"],
        accent_rgb: "249,115,22",
        gradient_from: "#f97316",
        gradient_to: "#dc2626",
        icon_hue_rotate: "0deg",
        orbs_light: ["rgba(251,146,60,0.35)", "rgba(232,121,249,0.30)", "rgba(252,211,77,0.35)", "rgba(251,113,133,0.30)"],
        orbs_dark: ["rgba(185,28,28,0.25)", "rgba(67,56,202,0.25)", "rgba(154,52,18,0.30)", "rgba(185,28,28,0.20)"],
    },
    Theme {
        id: "crimson",
        accent: ["#fef2f2", "#fee2e2", "#fecaca", "#fca5a5", "#f87171", "#dc2626", "#b91c1c", "#991b1b", "#7f1d1d", "#651a1a"],
        accent_rgb: "220,38,38",
        gradient_from: "#dc2626",
        gradient_to: "#7f1d1d",
        icon_hue_rotate: "345deg",
        orbs_light: ["rgba(248,113,113,0.35)", "rgba(220,38,38,0.25)", "rgba(252,165,165,0.30)", "rgba(185,28,28,0.20)"],
        orbs_dark: ["rgba(127,29,29,0.30)", "rgba(153,27,27,0.25)", "rgba(185,28,28,0.25)", "rgba(127,29,29,0.20)"],
    },
    Theme {
        id: "toxic",
        accent: ["#f0fdf4", "#dcfce7", "#bbf7d0", "#86efac", "#4ade80", "#22c55e", "#16a34a", "#15803d", "#166534", "#14532d"],
        accent_rgb: "34,197,94",
        gradient_from: "#22c55e",
        gradient_to: "#15803d",
        icon_hue_rotate: "110deg",
        orbs_light: ["rgba(74,222,128,0.35)", "rgba(163,230,53,0.30)", "rgba(34,197,94,0.25)", "rgba(132,204,22,0.30)"],
        orbs_dark: ["rgba(21,128,61,0.30)", "rgba(63,98,18,0.25)", "rgba(20,83,45,0.25)", "rgba(21,128,61,0.20)"],
    },
    Theme {
        id: "frost",
        accent: ["#eff6ff", "#dbeafe", "#bfdbfe", "#93c5fd", "#60a5fa", "#3b82f6", "#2563eb", "#1d4ed8", "#1e40af", "#1e3a8a"],
        accent_rgb: "59,130,246",
        gradient_from: "#3b82f6",
        gradient_to: "#1d4ed8",
        icon_hue_rotate: "190deg",
        orbs_light: ["rgba(96,165,250,0.35)", "rgba(56,189,248,0.30)", "rgba(147,197,253,0.30)", "rgba(99,102,241,0.25)"],
        orbs_dark: ["rgba(30,64,175,0.30)", "rgba(29,78,216,0.25)", "rgba(30,58,138,0.25)", "rgba(55,48,163,0.20)"],
    },
    Theme {
        id: "violet",
        accent: ["#faf5ff", "#f3e8ff", "#e9d5ff", "#d8b4fe", "#c084fc", "#a855f7", "#9333ea", "#7e22ce", "#6b21a8", "#581c87"],
        accent_rgb: "168,85,247",
        gradient_from: "#a855f7",
        gradient_to: "#7e22ce",
        icon_hue_rotate: "250deg",
        orbs_light: ["rgba(192,132,252,0.35)", "rgba(217,70,239,0.25)", "rgba(168,85,247,0.30)", "rgba(139,92,246,0.25)"],
        orbs_dark: ["rgba(107,33,168,0.30)", "rgba(126,34,206,0.25)", "rgba(88,28,135,0.25)", "rgba(91,33,182,0.20)"],
    },
    Theme {
        id: "gold",
        accent: ["#fffbeb", "#fef3c7", "#fde68a", "#fcd34d", "#fbbf24", "#f59e0b", "#d97706", "#b45309", "#92400e", "#78350f"],
        accent_rgb: "245,158,11",
        gradient_from: "#f59e0b",
        gradient_to: "#b45309",
        icon_hue_rotate: "15deg",
        orbs_light: ["rgba(251,191,36,0.35)", "rgba(252,211,77,0.30)", "rgba(245,158,11,0.30)", "rgba(253,224,71,0.25)"],
        orbs_dark: ["rgba(146,64,14,0.30)", "rgba(180,83,9,0.25)", "rgba(120,53,15,0.25)", "rgba(146,64,14,0.20)"],
    },
];

/// The preset with this id; ember for an unknown one.
pub fn get_theme(id: &str) -> &'static Theme {
    THEME_PRESETS.iter().find(|t| t.id == id).unwrap_or(&THEME_PRESETS[0])
}

impl Theme {
    /// The custom properties the page reads (`--accent-500`, `--accent-rgb`,
    /// `--gradient-from`, `--orb-dark-2` …), in useTheme's order.
    pub fn css_vars(&self) -> Vec<(String, &'static str)> {
        let mut vars: Vec<(String, &'static str)> =
            SHADES.iter().zip(self.accent).map(|(shade, v)| (format!("--accent-{shade}"), v)).collect();
        vars.push(("--accent-rgb".into(), self.accent_rgb));
        vars.push(("--gradient-from".into(), self.gradient_from));
        vars.push(("--gradient-to".into(), self.gradient_to));
        vars.push(("--icon-hue-rotate".into(), self.icon_hue_rotate));
        vars.extend(self.orbs_light.iter().enumerate().map(|(i, c)| (format!("--orb-light-{}", i + 1), *c)));
        vars.extend(self.orbs_dark.iter().enumerate().map(|(i, c)| (format!("--orb-dark-{}", i + 1), *c)));
        vars
    }

    /// The custom properties as a JSON object, for the page script.
    pub fn css_vars_json(&self) -> String {
        let map: serde_json::Map<String, serde_json::Value> =
            self.css_vars().into_iter().map(|(k, v)| (k, serde_json::Value::String(v.to_string()))).collect();
        serde_json::Value::Object(map).to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets() {
        assert_eq!(get_theme("frost").id, "frost");
        assert_eq!(get_theme("nope").id, "ember");
        let vars = get_theme("ember").css_vars();
        assert_eq!(vars[5], ("--accent-500".to_string(), "#f97316"));
        assert!(vars.contains(&("--accent-rgb".to_string(), "249,115,22")));
        assert!(vars.contains(&("--orb-dark-4".to_string(), "rgba(185,28,28,0.20)")));
        assert_eq!(vars.len(), 10 + 4 + 8);
    }
}
