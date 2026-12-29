//! Translate legacy client spellings and stored labels at their boundaries.
use crate::{
    Kind,
    protocol::{Op, operation},
};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};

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

pub(crate) fn relation<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let name = String::deserialize(d)?;
    Ok(if legacy_relation(&name) {
        "related".into()
    } else {
        name
    })
}

/// Pre-0.4 documents may both cite and review the same revision. Collapse
/// identical navigation pins after translating their labels. Retain distinct
/// revisions and all material links in their original order.
pub(crate) fn links<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<crate::Link>, D::Error> {
    let mut links = Vec::<crate::Link>::deserialize(d)?;
    if links.len() > 1 {
        let mut seen = std::collections::HashSet::new();
        links.retain(|l| l.rel != "related" || seen.insert((l.id.clone(), l.revision, l.version)));
    }
    Ok(links)
}
