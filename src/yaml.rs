//! Thin wrapper around the YAML library.
//!
//! Every other module talks to YAML exclusively through this file, which keeps the
//! (currently `serde_yaml`) dependency swappable - `serde_yaml` is archived upstream
//! and drop-in forks such as `serde_yaml_ng` expose the same API.

use crate::error::{DdfError, Result};

pub use serde_yaml::{Mapping, Value};

/// Parse YAML text and resolve `<<` merge keys (like PyYAML's `safe_load`).
pub fn parse(text: &str) -> Result<Value> {
    let mut value: Value = serde_yaml::from_str(text).map_err(|e| {
        let mut msg = e.to_string();
        if text.contains('\t') {
            msg.push_str(" (hint: YAML forbids tabs for indentation, use spaces)");
        }
        DdfError::Yaml(msg)
    })?;
    value.apply_merge().map_err(|e| DdfError::Yaml(format!("cannot resolve merge keys: {e}")))?;
    Ok(value)
}

/// Serialize a value to YAML text.
pub fn dump(value: &Value) -> Result<String> {
    serde_yaml::to_string(value).map_err(|e| DdfError::Yaml(e.to_string()))
}

/// Convenience constructor for a string key/value.
pub fn s(text: &str) -> Value {
    Value::String(text.to_string())
}

/// Scalar -> string (`String`, numbers and booleans); `None` for collections and null.
pub fn scalar(value: &Value) -> Option<String> {
    match value {
        Value::String(x) => Some(x.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

/// Look up `key` in a mapping value.
pub fn get<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.as_mapping()?.get(key)
}

/// Remove `key` from `map` while preserving the order of the remaining entries.
pub fn without_key(map: &Mapping, key: &str) -> Mapping {
    let mut out = Mapping::new();
    for (k, v) in map {
        if k.as_str() != Some(key) {
            out.insert(k.clone(), v.clone());
        }
    }
    out
}

/// Rename `old` to `new`, keeping the entry at its original position.
pub fn rename_key(map: &Mapping, old: &str, new: &str) -> Mapping {
    let mut out = Mapping::new();
    for (k, v) in map {
        if k.as_str() == Some(old) {
            out.insert(s(new), v.clone());
        } else {
            out.insert(k.clone(), v.clone());
        }
    }
    out
}

/// Insert `key: value` right after `after` (or at the end if `after` is missing).
pub fn insert_after(map: &Mapping, after: &str, key: &str, value: Value) -> Mapping {
    let mut out = Mapping::new();
    let mut inserted = false;
    for (k, v) in map {
        out.insert(k.clone(), v.clone());
        if !inserted && k.as_str() == Some(after) {
            out.insert(s(key), value.clone());
            inserted = true;
        }
    }
    if !inserted {
        out.insert(s(key), value);
    }
    out
}

fn key_to_string(key: &Value) -> String {
    match key {
        Value::String(x) => x.clone(),
        other => scalar(other).unwrap_or_else(|| dump(other).unwrap_or_default().trim().to_string()),
    }
}

/// Convert a YAML value to JSON (non-string keys are stringified).
pub fn to_json(value: &Value) -> serde_json::Value {
    use serde_json::Value as J;
    match value {
        Value::Null => J::Null,
        Value::Bool(b) => J::Bool(*b),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                J::from(i)
            } else if let Some(u) = n.as_u64() {
                J::from(u)
            } else {
                n.as_f64().and_then(serde_json::Number::from_f64).map_or(J::Null, J::Number)
            }
        }
        Value::String(x) => J::String(x.clone()),
        Value::Sequence(seq) => J::Array(seq.iter().map(to_json).collect()),
        Value::Mapping(map) => {
            let mut out = serde_json::Map::new();
            for (k, v) in map {
                out.insert(key_to_string(k), to_json(v));
            }
            J::Object(out)
        }
        Value::Tagged(t) => to_json(&t.value),
    }
}

/// Convert JSON back to YAML (inverse of [`to_json`] for string-keyed documents).
pub fn from_json(value: &serde_json::Value) -> Value {
    use serde_json::Value as J;
    match value {
        J::Null => Value::Null,
        J::Bool(b) => Value::Bool(*b),
        J::Number(n) => {
            if let Some(i) = n.as_i64() {
                Value::Number(serde_yaml::Number::from(i))
            } else if let Some(u) = n.as_u64() {
                Value::Number(serde_yaml::Number::from(u))
            } else {
                Value::Number(serde_yaml::Number::from(n.as_f64().unwrap_or(0.0)))
            }
        }
        J::String(x) => Value::String(x.clone()),
        J::Array(a) => Value::Sequence(a.iter().map(from_json).collect()),
        J::Object(o) => {
            let mut m = Mapping::new();
            for (k, v) in o {
                m.insert(Value::String(k.clone()), from_json(v));
            }
            Value::Mapping(m)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_roundtrip_json() {
        let v =
            parse("services:\n  web:\n    image: nginx\n    ports:\n      - \"8080:80\"\n    replicas: 3\n")
                .unwrap();
        let j = to_json(&v);
        let back = from_json(&j);
        assert_eq!(v, back);
    }

    #[test]
    fn order_is_preserved() {
        let v = parse("services:\n  zeta: {}\n  alpha: {}\n  mid: {}\n").unwrap();
        let names: Vec<_> = get(&v, "services")
            .and_then(Value::as_mapping)
            .unwrap()
            .keys()
            .filter_map(|k| k.as_str().map(str::to_string))
            .collect();
        assert_eq!(names, ["zeta", "alpha", "mid"]);
        let j = to_json(&v);
        let again = from_json(&j);
        let names2: Vec<_> = get(&again, "services")
            .and_then(Value::as_mapping)
            .unwrap()
            .keys()
            .filter_map(|k| k.as_str().map(str::to_string))
            .collect();
        assert_eq!(names2, ["zeta", "alpha", "mid"]);
    }

    #[test]
    fn rename_and_insert_keep_position() {
        let v = parse("a: 1\nb: 2\nc: 3\n").unwrap();
        let m = v.as_mapping().unwrap();
        let r = rename_key(m, "b", "x");
        let keys: Vec<_> = r.keys().filter_map(|k| k.as_str()).collect();
        assert_eq!(keys, ["a", "x", "c"]);
        let i = insert_after(m, "a", "z", Value::Null);
        let keys: Vec<_> = i.keys().filter_map(|k| k.as_str()).collect();
        assert_eq!(keys, ["a", "z", "b", "c"]);
        let w = without_key(m, "a");
        assert_eq!(w.len(), 2);
    }

    #[test]
    fn tabs_get_a_hint() {
        let e = parse("a:\n\tb: 1\n").unwrap_err().to_string();
        assert!(e.contains("tabs"), "{e}");
    }

    #[test]
    fn merge_keys_are_resolved() {
        let v = parse("base: &b\n  image: x\nsvc:\n  <<: *b\n  name: y\n").unwrap();
        assert_eq!(get(get(&v, "svc").unwrap(), "image").and_then(Value::as_str), Some("x"));
    }

    #[test]
    fn scalars() {
        assert_eq!(scalar(&Value::Bool(true)).as_deref(), Some("true"));
        assert_eq!(scalar(&parse("42").unwrap()).as_deref(), Some("42"));
        assert_eq!(scalar(&Value::Null), None);
    }
}
