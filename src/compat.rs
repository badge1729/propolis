//! Translate legacy client spellings and stored labels at their boundaries.
use crate::{
    Kind,
    protocol::{Op, operation},
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

// v0.5.0 read decimals through serde_json's f64 decoder. Reading a saved
// witness could change its last digit before an edit, restore or execution.
// Reproduce that single read only for canonical old f64 spellings. Never
// approximate an integer, compare with a tolerance or rewrite saved data.
pub(crate) fn reloaded_witness(original: &Value) -> Option<Value> {
    fn reload(value: &mut Value) -> Option<()> {
        match value {
            Value::Array(a) => a.iter_mut().try_for_each(reload)?,
            Value::Object(o) => o.values_mut().try_for_each(reload)?,
            Value::Number(n) if n.is_f64() => {
                if serde_json::Number::from_f64(n.as_f64()?)? != *n {
                    return None;
                }
                *n = serde_json::Number::from_f64(serde_json::from_str(n.as_str()).ok()?)?;
            }
            _ => {}
        }
        Some(())
    }
    let mut copy = original.clone();
    reload(&mut copy)?;
    (copy != *original).then_some(copy)
}

#[test]
fn legacy_decimal_reload_is_exact_and_only_applies_to_old_spellings() {
    let reload = |s| reloaded_witness(&serde_json::from_str(s).unwrap());
    let changed = reload(r#"{"x":[4.437294669123948e-35]}"#).unwrap();
    assert_eq!(changed.to_string(), r#"{"x":[4.4372946691239477e-35]}"#);
    assert!(reload("4.43729466912394799999e-35").is_none());
    assert!(reload("1329227995784915872903807060280344577").is_none());
}

pub(crate) fn opens_record(q: &Value) -> bool {
    q["op"] == "start" || q["op"] == "write" && q.get("objective").is_some()
}

pub(crate) fn canonical(q: &mut Value) -> Result<Op> {
    let object = q.as_object_mut().context("Expected one JSON object")?;
    let requested = object.remove("op").unwrap_or_else(|| json!("context"));
    let op = match requested.as_str() {
        Some("start") => {
            let title = object.remove("title").context("Provide title")?;
            ensure!(
                object.insert("objective".into(), title).is_none(),
                "Provide one objective"
            );
            Op::Open
        }
        Some("write") if object.contains_key("objective") => Op::Open,
        Some("edit") => {
            ensure!(
                object.contains_key("id"),
                "Supply id and revision to change a record"
            );
            Op::Write
        }
        Some("create") => {
            ensure!(
                !object.contains_key("id"),
                "Use write with id and revision to change a record"
            );
            Op::Write
        }
        _ => operation(&requested)?,
    };
    if requested == "certify" {
        ensure!(
            object.contains_key("id") && !object.contains_key("certify"),
            "Use check with a proof id, revision and certify:true"
        );
        object.insert("certify".into(), true.into());
    }
    if (op == Op::Check || object.get("check") == Some(&Value::Bool(true)))
        && let Some(mode) = object.remove("mode")
    {
        ensure!(
            object.get("certify") != Some(&Value::Bool(true))
                && matches!(mode.as_str(), Some("development" | "interactive" | "check")),
            "Use check or certify:true"
        );
    }
    if op == Op::Write
        && let Some(role) = object.remove("role")
    {
        let role = Kind::parse(role.as_str().context("Invalid role")?)?;
        let stored = json!(role);
        ensure!(
            matches!(role, Kind::Document | Kind::Argument)
                && object
                    .get("kind")
                    .is_none_or(|k| k == "document" || k == &stored),
            "Expected a document"
        );
        object.insert("kind".into(), stored);
    }
    for key in ["links", "addLinks", "removeLinks"] {
        for link in object
            .get_mut(key)
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            if link["rel"].as_str().is_some_and(legacy_relation) {
                link["rel"] = json!("related");
            }
        }
    }
    object.insert("op".into(), json!(op));
    Ok(op)
}

fn legacy_relation(s: &str) -> bool {
    matches!(
        s,
        "inspired_by"
            | "supports"
            | "contradicts"
            | "addresses"
            | "reviews"
            | "evidence"
            | "cites"
            | "blocks"
            | "extends"
    )
}
