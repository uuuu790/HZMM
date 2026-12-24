//! Reading data from outside (the Nexus API, files another version wrote) the
//! way the TypeScript build did: JavaScript's loose coercions, so one odd
//! field — a `null`, a number sent as a string — never fails a whole response.
//! Used as serde `deserialize_with` readers and as plain helpers on `Value`.

use serde::{Deserialize, Deserializer};
use serde_json::Value;

/// JS `Number(v)` for what JSON can hold (NaN where JS gives NaN).
pub fn js_number(v: &Value) -> f64 {
    match v {
        Value::Null => 0.0,
        Value::Bool(b) => f64::from(u8::from(*b)),
        Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
        Value::String(s) => crate::js::number_from_str(s),
        Value::Array(a) => match a.as_slice() {
            [] => 0.0,
            [one] => js_number(one),
            _ => f64::NAN,
        },
        Value::Object(_) => f64::NAN,
    }
}

/// JS truthiness.
pub fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|x| x != 0.0 && !x.is_nan()),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// JS `String(v)` for the scalar cases (objects as JSON).
pub fn js_string(v: &Value) -> String {
    match v {
        Value::Null => "null".into(),
        Value::String(s) => s.clone(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => crate::js::number_to_string(n.as_f64().unwrap_or(f64::NAN)),
        other => other.to_string(),
    }
}

fn to_i64(x: f64) -> Option<i64> {
    (x.is_finite()).then(|| x.trunc() as i64)
}

/// A number JS `Number.isInteger` says yes to (`143.0` too), as i64; None
/// for anything else, text included, and for one beyond i64.
pub fn whole_number(v: &Value) -> Option<i64> {
    let Value::Number(n) = v else {
        return None;
    };
    n.as_i64().or_else(|| {
        let x = n.as_f64()?;
        (x.fract() == 0.0 && x >= i64::MIN as f64 && x < i64::MAX as f64).then_some(x as i64)
    })
}

/// A whole number: numbers, numeric strings; anything else 0.
pub fn i64_or_zero<'de, D: Deserializer<'de>>(d: D) -> Result<i64, D::Error> {
    let v = Value::deserialize(d)?;
    Ok(to_i64(js_number(&v)).unwrap_or(0))
}

/// `null` / absent → None; a number or numeric string → Some.
pub fn opt_i64<'de, D: Deserializer<'de>>(d: D) -> Result<Option<i64>, D::Error> {
    let v = Value::deserialize(d)?;
    Ok(match v {
        Value::Null => None,
        other => to_i64(js_number(&other)),
    })
}

/// A string; numbers and booleans as text; null and the rest "".
pub fn string_or_empty<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let v = Value::deserialize(d)?;
    Ok(match v {
        Value::String(s) => s,
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        _ => String::new(),
    })
}

/// A string, or None for null and non-text values (numbers as text).
pub fn opt_string<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    let v = Value::deserialize(d)?;
    Ok(match v {
        Value::String(s) => Some(s),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    })
}

/// JS `!!v`.
pub fn bool_truthy<'de, D: Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    let v = Value::deserialize(d)?;
    Ok(truthy(&v))
}

/// Anything; a value of the wrong shape reads as the type's default.
pub fn or_default<'de, D: Deserializer<'de>, T: Default + serde::de::DeserializeOwned>(d: D) -> Result<T, D::Error> {
    let v = Value::deserialize(d)?;
    Ok(serde_json::from_value(v).unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn coercions_follow_js() {
        assert_eq!(js_number(&json!("  12 ")), 12.0);
        assert_eq!(js_number(&json!("")), 0.0);
        assert!(js_number(&json!("12x")).is_nan());
        assert_eq!(js_number(&json!(null)), 0.0);
        assert!(truthy(&json!([])));
        assert!(!truthy(&json!(0)));
        assert!(!truthy(&json!("")));
        assert_eq!(js_string(&json!(5)), "5");
        assert_eq!((whole_number(&json!(143)), whole_number(&json!(143.0)), whole_number(&json!(-2))), (Some(143), Some(143), Some(-2)));
        assert_eq!((whole_number(&json!(1.5)), whole_number(&json!("143")), whole_number(&json!(1e19))), (None, None, None));
    }
}
