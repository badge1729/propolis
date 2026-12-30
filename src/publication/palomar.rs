//! Palomar's repository profile. Keep policy separate from certification.
use super::*;
use std::collections::HashSet;

pub(crate) fn metadata_schema() -> Value {
    let list = json!({"type":"array","items":{"type":"string"}});
    let text = json!({"type":"string"});
    json!({"type":"object","additionalProperties":false,"properties":{
        "authors":list,"maintainers":list,"description":text,
        "arxiv":list,"automation":text,"review":text,"license":{"enum":["MIT"]},
        "sources":{"type":"array","items":{"type":"object","required":["title","relationship"],"additionalProperties":false,"properties":{
            "title":text,"url":text,"note":text,
            "relationship":{"enum":["formalizes","adapts","independently-proves","background","other"]},
            "type":{"enum":["paper","book","web discussion","folklore","original-proof","other"]}
        }}}
    },"description":"For Palomar supply human authors and maintainers, description, arxiv codes, automation disclosure, sources, and explicit license MIT. review defaults to unchecked."})
}

pub(super) fn toolchain(pin: &str) -> Result<()> {
    let version = pin
        .strip_prefix("leanprover/lean4:v")
        .context("Palomar requires an explicit leanprover/lean4:vX.Y.Z toolchain")?;
    let (base, rc) = version
        .split_once("-rc")
        .map_or((version, None), |(v, n)| (v, Some(n)));
    let parts = base
        .split('.')
        .map(str::parse::<u32>)
        .collect::<Result<Vec<_>, _>>()?;
    let rc = rc.map(str::parse::<u32>).transpose()?.unwrap_or(u32::MAX);
    ensure!(
        parts.len() == 3
            && parts[0] == 4
            && (parts[1], parts[2], rc) >= (35, 0, 2)
            && version != "4.38.0-rc1",
        "Palomar requires Lean >= v4.35.0-rc2 excluding v4.38.0-rc1. Select a compatible release in lean-toolchain and recheck, or use format paper."
    );
    Ok(())
}

pub(super) fn validate(m: &Value) -> Result<()> {
    for k in ["authors", "maintainers", "arxiv"] {
        ensure!(
            m[k].as_array().is_some_and(|a| !a.is_empty()
                && a.iter()
                    .all(|v| v.as_str().is_some_and(|s| !s.trim().is_empty()))),
            "Palomar needs metadata.{k}. Supply real human authors and maintainers and an arXiv subject list."
        );
    }
    for k in ["description", "automation"] {
        ensure!(
            m[k].as_str()
                .is_some_and(|s| !s.trim().is_empty() && s.chars().count() <= 10000),
            "Supply metadata.{k} (1 to 10,000 characters)"
        );
    }
    ensure!(
        m["review"].as_str().is_none_or(|s| !s.trim().is_empty()),
        "Describe the review or omit review"
    );
    ensure!(
        m["license"] == "MIT",
        "Confirm authorization before setting metadata.license to MIT"
    );
    let categories: Vec<_> = m["arxiv"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let valid = include_str!("arxiv.txt")
        .split_whitespace()
        .collect::<HashSet<_>>();
    ensure!(
        categories.len() <= 8
            && categories.iter().collect::<HashSet<_>>().len() == categories.len()
            && categories.iter().all(|k| valid.contains(k)),
        "Choose 1 to 8 distinct valid arXiv categories"
    );
    let sources = m["sources"]
        .as_array()
        .context("Provide metadata.sources with titles and relationships")?;
    let mut original = false;
    let mut based = false;
    for source in sources {
        ensure!(
            source["title"]
                .as_str()
                .is_some_and(|s| !s.trim().is_empty()),
            "Each source needs a title"
        );
        if source["type"] == "original-proof" {
            ensure!(
                source["relationship"] == "other",
                "Original proofs must use relationship other"
            );
            original = true;
        }
        based |= matches!(
            source["relationship"].as_str(),
            Some("formalizes" | "adapts" | "independently-proves")
        );
    }
    ensure!(
        original != based,
        "Declare an original-proof with relationship other, or a substantive source with relationship formalizes, adapts or independently-proves"
    );
    Ok(())
}

pub(super) fn files(
    p: &Manuscript,
    challenge: &str,
    source: &str,
    theorem: &str,
    files: &mut Files,
) -> Result<()> {
    ensure!(
        challenge.starts_with("module\n") && source.starts_with("module\n"),
        "Expected Lean modules"
    );
    ensure!(
        challenge.len() <= 102400 && challenge.lines().count() <= 1000,
        "Challenge exceeds Palomar's 100 KiB or 1,000 line limit"
    );
    ensure!(
        source.lines().count() <= 10000,
        "Solution exceeds Palomar's 10,000 line limit"
    );
    ensure!(
        p.title.chars().count() <= 300,
        "Palomar title exceeds 300 characters"
    );
    let m = &p.meta;
    let formalization = json!({
        "version":"v0.4",
        "project":{"name":p.title,"description":m["description"],"authors":m["authors"],"responsible_maintainers":m["maintainers"],"license":m["license"]},
        "classification":{"arxiv":m["arxiv"]},
        "automation":{"methods":[{"method":"agent","tool_setup":m["automation"]}]},
        "review":{"status":m["review"].as_str().unwrap_or("unchecked")},
        "sources":m["sources"]
    });
    // JSON is the unambiguous flow syntax of YAML 1.2.
    let yaml = pretty(&formalization)?;
    ensure!(yaml.len() <= 256 * 1024, "Palomar metadata too large");
    files.insert("formalization.yaml".into(), yaml);
    files.insert(
        "comparator.json".into(),
        pretty(&json!({
            "challenge_module":"Challenge","solution_module":"Solution","theorem_names":[theorem],
            "permitted_axioms":["propext","Quot.sound","Classical.choice"]
        }))?,
    );
    files.insert("Challenge.lean".into(), challenge.as_bytes().to_vec());
    let terms = include_str!("../../LICENSE")
        .split_once("Permission is hereby granted")
        .unwrap()
        .1;
    let authors = p.authors();
    ensure!(
        !authors.contains(['\n', '\r']),
        "Use single-line author names"
    );
    files.insert(
        "LICENSE".into(),
        format!(
            "MIT License\n\nCopyright (c) {} {authors}\n\nPermission is hereby granted{terms}",
            &crate::now()[..4]
        )
        .into_bytes(),
    );
    Ok(())
}
