//! utils/zoom.ts — whole-window zoom bounds (a multiplier, 1 = 100%).

use crate::js;
use crate::lenient::js_number;
use serde_json::Value;

pub const ZOOM_MIN: f64 = 0.5;
pub const ZOOM_MAX: f64 = 2.0;
pub const ZOOM_STEP: f64 = 0.1;

/// Anything that isn't a finite number is 100%.
pub fn clamp_zoom(z: f64) -> f64 {
    if z.is_finite() {
        z.clamp(ZOOM_MIN, ZOOM_MAX)
    } else {
        1.0
    }
}

/// clampZoom for the stored setting, which may hold a string or junk; None
/// is a missing value (JS undefined, 100%), JSON null counts as 0 as in JS.
pub fn clamp_zoom_value(z: Option<&Value>) -> f64 {
    clamp_zoom(z.map_or(f64::NAN, js_number))
}

/// Add `delta`, round to one decimal (no 0.1 + 0.2 drift), then clamp.
pub fn step_zoom(z: f64, delta: f64) -> f64 {
    clamp_zoom(js::math_round((clamp_zoom(z) + delta) * 10.0) / 10.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn clamps() {
        assert_eq!(clamp_zoom(0.3), ZOOM_MIN);
        assert_eq!(clamp_zoom(5.0), ZOOM_MAX);
        assert_eq!(clamp_zoom(1.3), 1.3);
        assert_eq!(clamp_zoom(f64::NAN), 1.0);
        assert_eq!(clamp_zoom_value(Some(&json!("x"))), 1.0);
        assert_eq!(clamp_zoom_value(None), 1.0);
        assert_eq!(clamp_zoom_value(Some(&json!("1.5"))), 1.5);
        assert_eq!(clamp_zoom_value(Some(&json!(null))), ZOOM_MIN);
    }

    #[test]
    fn steps() {
        assert_eq!(step_zoom(1.0, 0.1), 1.1);
        assert_eq!(step_zoom(1.0, -0.1), 0.9);
        assert_eq!(step_zoom(ZOOM_MAX, 0.1), ZOOM_MAX);
        assert_eq!(step_zoom(ZOOM_MIN, -0.1), ZOOM_MIN);
        // No floating-point drift.
        assert_eq!(step_zoom(1.1, 0.1), 1.2);
    }
}
