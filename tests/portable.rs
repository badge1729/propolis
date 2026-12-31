use anyhow::Result;
use propolis::{
    Workspace,
    portable::{inspect, pack, restore, verify},
};
use serde_json::json;
use std::{fs, io::Write};

#[test]
fn snapshot_is_consistent_private_and_resumable() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let dir = temp.path();
    let w = Workspace::open(dir, false)?;
    let root =
        w.handle(json!({"op":"open","objective":"Question","formal":"True"}))?["root"].clone();
    let proof =
        w.handle(json!({"op":"write","root":root,"proves":root,"name":"answer","lean":"trivial"}))?;
    w.handle(
        json!({"op":"write","root":root,"id":proof["id"],"revision":1,"lean":"exact True.intro"}),
    )?;
    w.handle(json!({"op":"open","objective":"Second"}))?;
    fs::write(dir.join(".env"), "private")?;
    fs::write(dir.join("lakefile.lean"), "invalid on purpose")?;
    let archive = dir.join("questions.prop");
    let dest = dir.join("copy");
    let report = pack(dir, &archive)?;
    assert_eq!(report["revisions"], 4);
    assert_eq!(report["roots"].as_array().unwrap().len(), 2);
    assert!(pack(dir, &archive).is_err());
    assert_eq!(inspect(&archive)?["verification"], "historical");
    let offline = verify(&archive, false)?;
    assert_eq!(offline["replay"], "not run");
    assert_eq!(offline["objectives"].as_array().unwrap().len(), 2);
    restore(&archive, &dest)?;
    assert!(restore(&archive, &dest).is_err());
    assert!(!dest.join(".env").exists());
    assert!(dest.join("lakefile.lean").exists());
    assert!(dest.join("lean-toolchain").is_file());
    let copy = Workspace::open(&dest, false)?;
    let edit = json!({"op":"write","root":root,"id":proof["id"],"revision":2,"lean":"by_cases h : True <;> trivial"});
    assert_eq!(copy.handle(edit.clone())?["revision"], 3);
    assert_eq!(w.handle(edit)?["revision"], 3);
    Ok(())
}

#[test]
fn review_distinguishes_a_changed_question_and_conditional_proof() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let w = Workspace::open(temp.path(), false)?;
    let root =
        w.handle(json!({"op":"open","objective":"Identity","formal":"∀ n : Nat, n = n"}))?["root"]
            .clone();
    w.handle(json!({"op":"write","root":root,"id":root,"revision":1,"formal":"∀ n : Int, n = n"}))?;
    w.handle(json!({"op":"write","root":root,"formal":"True"}))?;
    w.handle(json!({"op":"write","root":root,"name":"conditional","proves":{"root":root,"id":root,"revision":2},"requires":["@1"],"lean":"intro h n; rfl"}))?;
    let report = verify(temp.path(), false)?;
    let objective = &report["objectives"][0];
    assert_eq!(objective["matchesOpening"], false);
    assert!(objective["acceptedRevision"].is_null());
    assert_eq!(objective["changes"][0]["previous"], "∀ n : Nat, n = n");
    assert_eq!(
        objective["claims"][0]["statement"],
        "(\nTrue\n) →\n∀ n : Int, n = n"
    );
    assert_eq!(objective["resolution"], "unverified");
    Ok(())
}

#[test]
fn a_modified_database_schema_is_rejected() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let dir = temp.path();
    drop(Workspace::open(dir, false)?);
    let db = rusqlite::Connection::open(dir.join(".propolis/workspace.sqlite3"))?;
    db.execute_batch("CREATE TRIGGER unexpected AFTER INSERT ON records BEGIN SELECT 1; END;")?;
    let error = pack(dir, &dir.join("trigger.prop")).unwrap_err();
    assert!(error.to_string().contains("schema"), "{error:#}");
    Ok(())
}

#[test]
fn rejected_archives_leave_no_destination() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path();
    for name in [
        "../escape.lean",
        "C:/abs.lean",
        "x/CON.lean",
        ".propolis/service.lean",
        "A.lean",
    ] {
        let path = dir.join("bad.prop");
        let mut zip = zip::ZipWriter::new(fs::File::create(&path)?);
        zip.start_file(name, zip::write::SimpleFileOptions::default())?;
        zip.write_all(b"invalid")?;
        zip.finish()?;
        let out = dir.join("out");
        assert!(restore(&path, &out).is_err());
        assert!(!out.exists() && !dir.join("escape.lean").exists());
    }
    Ok(())
}

#[test]
fn damaged_history_and_truncated_archives_fail_closed() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path();
    Workspace::open(dir, false)?.handle(json!({"op":"open","objective":"Question"}))?;
    let path = dir.join("test.prop");
    pack(dir, &path)?;
    fs::OpenOptions::new()
        .write(true)
        .open(&path)?
        .set_len(200)?;
    assert!(inspect(&path).is_err());
    let db = rusqlite::Connection::open(dir.join(".propolis/workspace.sqlite3"))?;
    db.execute("UPDATE records SET data='{}'", [])?;
    let corrupt = dir.join("bad.prop");
    assert!(pack(dir, &corrupt).is_err());
    assert!(!corrupt.exists());
    Ok(())
}

#[test]
fn history_checks_content_indexes_and_event_coverage() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path();
    let w = Workspace::open(dir, false)?;
    let root = w.handle(json!({"op":"open","objective":"Question"}))?["root"].clone();
    w.handle(json!({"op":"write","root":root,"content":"first"}))?;
    w.handle(json!({"op":"write","root":root,"id":"@1","revision":1,"content":"second"}))?;
    drop(w);
    let db = rusqlite::Connection::open(dir.join(".propolis/workspace.sqlite3"))?;
    verify(dir, false)?;
    for (change, undo) in [
        (
            "UPDATE records SET version=1,data=json_set(data,'$.version',1) WHERE revision=2",
            "UPDATE records SET version=2,data=json_set(data,'$.version',2) WHERE revision=2",
        ),
        (
            "UPDATE heads SET area='other' WHERE id='@1'",
            "UPDATE heads SET area='' WHERE id='@1'",
        ),
        (
            "UPDATE heads SET objective='other' WHERE objective IS NOT NULL",
            "UPDATE heads SET objective='Question' WHERE objective IS NOT NULL",
        ),
        (
            "UPDATE heads SET preview='broken' WHERE id='@1'",
            "UPDATE heads SET preview=NULL WHERE id='@1'",
        ),
        ("DELETE FROM events WHERE id='@1'", ""),
    ] {
        verify(dir, false)?;
        assert!(db.execute(change, [])? > 0);
        assert!(verify(dir, false).is_err(), "{change}");
        if !undo.is_empty() {
            db.execute(undo, [])?;
        }
    }
    Ok(())
}

#[test]
fn recognized_publications_cannot_disappear() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path();
    Workspace::open(dir, false)?.handle(json!({"op":"open","objective":"Question"}))?;
    let package = dir.join("dist/propolis/unfinished");
    fs::create_dir_all(&package)?;
    fs::write(package.join("notes.txt"), "unrelated")?;
    verify(dir, false)?;
    fs::write(package.join("Proof.lean"), "incomplete")?;
    assert!(verify(dir, false).is_err());
    let out = dir.join("bad.prop");
    assert!(pack(dir, &out).is_err());
    assert!(!out.exists());
    Ok(())
}

#[test]
fn assets_are_opt_in_and_survive_repacking() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path().join("project");
    let assets = dir.join("propolis-assets/data");
    fs::create_dir_all(&assets)?;
    drop(Workspace::open(&dir, false)?);
    fs::write(assets.join("samples.bin"), [0, 255, 1])?;
    fs::write(assets.join(".env"), "private")?;
    fs::write(dir.join("private.csv"), "unrelated")?;
    let mut source = dir;
    for i in 0..2 {
        let archive = tmp.path().join(format!("{i}.prop"));
        pack(&source, &archive)?;
        source = tmp.path().join(format!("copy{i}"));
        restore(&archive, &source)?;
        assert_eq!(
            fs::read(source.join("propolis-assets/data/samples.bin"))?,
            [0, 255, 1]
        );
        assert!(!source.join("private.csv").exists());
        assert!(!source.join("propolis-assets/data/.env").exists());
    }
    Ok(())
}

#[test]
fn continuations_survive_appends_and_detect_reordering() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let w = Workspace::open(tmp.path(), true)?;
    let root = w.handle(json!({"op":"open","objective":"First"}))?["root"].clone();
    let write = |revision| {
        w.handle(json!({"op":"write","root":root,"id":"@1","revision":revision,"append":" next"}))
    };
    w.handle(json!({"op":"write","root":root,"content":"first"}))?;
    write(1)?;
    let history = w.handle(json!({"op":"history","root":root,"id":"@1","limit":1}))?;
    write(2)?;
    assert_eq!(
        w.handle(history["pageRequest"].clone())?["history"][0]["revision"],
        1
    );
    let run = || w.handle(json!({"op":"run","root":root,"python":"print(1)","scratch":true}));
    run()?;
    run()?;
    let jobs = w.handle(json!({"op":"jobs","root":root,"limit":1}))?;
    let before = w.handle(jobs["pageRequest"].clone())?;
    run()?;
    assert_eq!(
        w.handle(jobs["pageRequest"].clone())?["jobs"][0]["id"],
        before["jobs"][0]["id"]
    );
    w.handle(json!({"op":"open","objective":"Second"}))?;
    let list = w.handle(json!({"op":"list","limit":1}))?;
    w.handle(json!({"op":"open","objective":"Third"}))?;
    assert_eq!(w.handle(list["pageRequest"].clone())?["status"], "changed");
    Ok(())
}

fn stream(path: &std::path::Path) -> Result<String> {
    use std::io::Read;
    let mut archive = zip::ZipArchive::new(fs::File::open(path)?)?;
    assert!(!archive.file_names().any(|s| s.starts_with(".propolis/")));
    let mut data = String::new();
    archive
        .by_name("research.jsonl")?
        .read_to_string(&mut data)?;
    Ok(data)
}

#[test]
fn version_two_is_readable_without_sqlite_and_rebuilds_large_values() -> Result<()> {
    let frozen = std::path::Path::new("tests/fixtures/research-v2.prop");
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path().join("work");
    let info = restore(frozen, &dir)?;
    let root = &info["roots"][0];
    assert_eq!(info["version"], 2);
    assert!(!dir.join("research.jsonl").exists());
    let new = tmp.path().join("again.prop");
    pack(&dir, &new)?;
    assert_eq!(stream(&new)?, stream(frozen)?);
    let w = Workspace::open(&dir, false)?;
    let content = "large multiline text\n".repeat(2048);
    w.handle(json!({"op":"write","root":root,"content":content}))?;
    let path = tmp.path().join("large.prop");
    pack(&dir, &path)?;
    let entries = stream(&path)?
        .lines()
        .map(serde_json::from_str::<serde_json::Value>)
        .collect::<Result<Vec<_>, _>>()?;
    assert!(
        entries
            .iter()
            .any(|entry| entry["revision"]["content"] == content)
    );
    let dest = tmp.path().join("restored");
    restore(&path, &dest)?;
    let copy = Workspace::open(&dest, false)?;
    assert_eq!(
        copy.handle(json!({"op":"read","root":root,"id":"@3","detail":true}))?["content"],
        content
    );
    Ok(())
}

#[test]
fn duplicate_zip_entries_are_rejected_before_restore() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("ambiguous.prop");
    let mut bytes = fs::read("tests/fixtures/research-v2.prop")?;
    // Duplicate one central directory record without changing any payload.
    let end = bytes.len() - 22;
    let start = u32::from_le_bytes(bytes[end + 16..end + 20].try_into()?) as usize;
    let len = bytes[start + 4..]
        .windows(4)
        .position(|w| w == b"PK\x01\x02")
        .unwrap()
        + 4;
    let entry = bytes[start..start + len].to_vec();
    bytes[end + 8..end + 12].copy_from_slice(&[4, 0, 4, 0]);
    bytes[end + 12..end + 16].copy_from_slice(&((end - start + len) as u32).to_le_bytes());
    bytes.splice(end..end, entry);
    fs::write(&path, bytes)?;
    assert!(
        inspect(&path)
            .unwrap_err()
            .to_string()
            .contains("Duplicate")
    );
    let dest = dir.path().join("copy");
    assert!(restore(&path, &dest).is_err());
    assert!(!dest.exists());
    Ok(())
}

#[test]
fn valid_checksums_cannot_authorize_unknown_versions_or_invalid_history() -> Result<()> {
    use sha2::{Digest, Sha256};
    let tmp = tempfile::tempdir()?;
    let source = stream(std::path::Path::new("tests/fixtures/research-v2.prop"))?;
    let path = tmp.path().join("invalid.prop");
    let dest = tmp.path().join("out");
    let evidence = stream(std::path::Path::new("tests/fixtures/evidence-v2.prop"))?;
    let invalid_revision = |case: &str| -> Result<String> {
        let mut rows = source
            .lines()
            .map(serde_json::from_str::<serde_json::Value>)
            .collect::<Result<Vec<_>, _>>()?;
        let r = &mut rows[3]["revision"];
        match case {
            "action" => rows[7]["event"]["data"]["status"] = json!("unknown"),
            "invalid-open" => rows[7]["event"]["data"]["status"] = json!("open"),
            "invalid-time" => {
                r["updated"] = json!("not-a-time");
                rows[7]["event"]["data"]["updated"] = json!("not-a-time");
            }
            "revision-order" => rows.swap(2, 3),
            "event-order" => rows.swap(5, 6),
            "title" => {
                r["title"] = json!("");
                rows[7]["event"]["data"]["title"] = json!("");
            }
            "cycle" => r["links"][0] = json!({"id":"@2","revision":1,"version":1,"rel":"input"}),
            "uses" => r["links"][0]["rel"] = json!("uses"),
            "unknown" => r["links"][0]["rel"] = json!("unknown"),
            "duplicate" => r["links"] = json!([r["links"][0], r["links"][0]]),
            "future" => {
                rows[6]["event"]["sequence"] = json!(4);
                rows[7]["event"]["sequence"] = json!(3);
            }
            "author" => rows[7]["event"]["data"]["agent"] = json!("different"),
            "proof" | "experiment" => {
                r["links"] = json!([]);
                r["kind"] = json!(case);
                if case == "experiment" {
                    r["language"] = json!("unknown");
                }
                rows[7]["event"]["data"]["kind"] = json!(case);
            }
            _ => unreachable!(),
        }
        Ok(rows
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n"))
    };
    let changed = |case: &str| -> Result<String> {
        let mut lines = String::new();
        let mut input: Vec<_> = evidence.lines().collect();
        if case == "attempt-order" {
            let attempts: Vec<_> = input
                .iter()
                .enumerate()
                .filter(|(_, l)| l.starts_with("{\"attempt\":"))
                .map(|(i, _)| i)
                .collect();
            input.swap(attempts[0], attempts[1]);
        }
        for line in input {
            let mut entry: serde_json::Value = serde_json::from_str(line)?;
            if matches!(case, "outcome" | "objectiveVersion") {
                if entry.get("seal").is_some() {
                    continue;
                }
                if let Some(job) = entry.get_mut("attempt") {
                    job.as_object_mut().unwrap().remove(case);
                }
            }
            if let Some(job) = entry.get_mut("attempt") {
                match case {
                    "epoch" => job["epoch"] = json!("live"),
                    "inputHash" => job["inputHash"] = json!("fake"),
                    "resultHash" => job["resultHash"] = json!("fake"),
                    "source" => job["result"]["source"] = json!("changed"),
                    "direction" => job["target"]["rel"] = json!("refutes"),
                    "target" => job["target"]["revision"] = json!(999),
                    "draft" => job["request"]["draft"] = json!("trivial"),
                    "kernel" => job["result"]["verification"]["kernelReplay"] = json!(false),
                    "mode" => job["request"]["mode"] = json!("check"),
                    "premise" => job["requires"] = json!([job["target"]]),
                    "environment" => job["environment"] = json!("other"),
                    _ => {}
                }
            }
            if let Some(event) = entry.get_mut("event") {
                if case == "chronology" && event["sequence"] == 5 {
                    event["sequence"] = json!(15);
                }
                if case == "edit-order" && event["sequence"] == 1 {
                    event["sequence"] = json!(15);
                }
                let data = &mut event["data"];
                match case {
                    "job-time" if data["kind"] == "job" => {
                        data["updated"] = json!("2020-01-01T00:00:00.000Z")
                    }
                    "phase" if data["status"] == "running" => data["status"] = json!("invalid"),
                    "only-final" if data["kind"] == "job" && data["status"] != "finished" => {
                        continue;
                    }
                    "kind" if data["kind"] == "note" => data["kind"] = json!("proof"),
                    _ => {}
                }
            }
            lines.push_str(&entry.to_string());
            lines.push('\n');
        }
        Ok(lines)
    };
    for (version, stream) in [
        (2, invalid_revision("invalid-time")?),
        (2, invalid_revision("action")?),
        (2, invalid_revision("invalid-open")?),
        (2, invalid_revision("revision-order")?),
        (2, invalid_revision("event-order")?),
        (2, changed("attempt-order")?),
        (2, changed("job-time")?),
        (2, invalid_revision("title")?),
        (2, invalid_revision("cycle")?),
        (2, invalid_revision("uses")?),
        (2, invalid_revision("unknown")?),
        (2, invalid_revision("duplicate")?),
        (2, invalid_revision("future")?),
        (2, invalid_revision("author")?),
        (2, invalid_revision("proof")?),
        (2, invalid_revision("experiment")?),
        (2, changed("outcome")?),
        (2, changed("objectiveVersion")?),
        (2, changed("phase")?),
        (2, changed("only-final")?),
        (2, changed("kind")?),
        (2, changed("epoch")?),
        (2, changed("inputHash")?),
        (2, changed("resultHash")?),
        (2, changed("source")?),
        (2, changed("direction")?),
        (2, changed("target")?),
        (2, changed("draft")?),
        (2, changed("kernel")?),
        (2, changed("mode")?),
        (2, changed("premise")?),
        (2, changed("environment")?),
        (2, changed("chronology")?),
        (2, changed("edit-order")?),
        (1, source.clone()),
        (99, source.clone()),
        (
            2,
            source.replace(r#""content":"original""#, r#""unknownContent":"original""#),
        ),
        (
            2,
            source.replace(
                r#""rel":"input","revision":2"#,
                r#""rel":"input","revision":99"#,
            ),
        ),
        (2, format!("{source}{{\"unknown\":{{}}}}\n")),
        (
            2,
            format!("{source}{{\"attempt\":{{\"epoch\":\"live\"}}}}\n"),
        ),
        (2, source.lines().take(4).collect::<Vec<_>>().join("\n")),
    ] {
        let mut zip = zip::ZipWriter::new(fs::File::create(&path)?);
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        let mut manifest =
            json!({"format":"propolis","version":version,"propolis":"fixture","files":{}});
        for (name, data) in [
            ("research.jsonl", stream.as_str()),
            ("lean-toolchain", "leanprover/lean4:v4.34.1"),
        ] {
            zip.start_file(name, opts)?;
            zip.write_all(data.as_bytes())?;
            manifest["files"][name] = json!(hex::encode(Sha256::digest(data)));
        }
        zip.start_file("manifest.json", opts)?;
        serde_json::to_writer(&mut zip, &manifest)?;
        zip.finish()?;
        assert!(inspect(&path).is_err());
        assert!(restore(&path, &dest).is_err());
        assert!(!dest.exists());
    }
    Ok(())
}

// Preserve the original files, including the database produced by the v0.5.0 writer.
// A new writer must be able to resume both representations independently.
#[test]
fn v050_workspace_and_archive_resume_without_losing_history() -> Result<()> {
    use sha2::{Digest, Sha256};
    use std::path::Path;
    let fixtures = Path::new("tests/fixtures");
    for (name, hash) in [
        (
            "workspace-v0.5.0.zip",
            "719b86dec4a3e899734809fd9aac59e57c956bc1b5b693700c93698ccbeb7039",
        ),
        (
            "evidence-v2.prop",
            "4f515e5316ea78cf78325aca7c322eb3a129936042a28dd46058d7f927b3d79d",
        ),
        (
            "research-v2.prop",
            "980d91817475892509a134dfcd6179b576769098f0285701b914becbd143cd3f",
        ),
    ] {
        assert_eq!(
            hex::encode(Sha256::digest(fs::read(fixtures.join(name))?)),
            hash,
            "Frozen fixture changed: {name}"
        );
    }
    fn entries(path: &Path) -> Result<Vec<serde_json::Value>> {
        Ok(stream(path)?
            .lines()
            .map(serde_json::from_str)
            .collect::<serde_json::Result<_>>()?)
    }
    let source = fixtures.join("evidence-v2.prop");
    let original = entries(&source)?;
    assert_eq!(
        original
            .iter()
            .filter(|v| v.get("attempt").is_some())
            .count(),
        2
    );
    assert!(original.iter().any(|v| v.get("seal").is_some()));
    let root = &original[0]["revision"]["root"];
    for local in [true, false] {
        let tmp = tempfile::tempdir()?;
        let project = tmp.path().join("historical");
        if local {
            zip::ZipArchive::new(fs::File::open(fixtures.join("workspace-v0.5.0.zip"))?)?
                .extract(&project)?;
        } else {
            assert_eq!(restore(&source, &project)?["verification"], "historical");
        }
        let workspace = Workspace::open(&project, false)?;
        let first = tmp.path().join("before.prop");
        pack(&project, &first)?;
        assert_eq!(entries(&first)?, original);
        assert_eq!(verify(&first, false)?["history"], "passed");
        let edit = workspace.handle(json!({"op":"write","root":root,"id":"@4","revision":1,"content":"Continued after restore"}))?;
        assert_eq!(edit["revision"], 2);
        drop(workspace);
        let second = tmp.path().join("edited.prop");
        pack(&project, &second)?;
        let edited = entries(&second)?;
        assert_eq!(edited.len(), original.len() + 2);
        assert!(original.iter().all(|entry| edited.contains(entry)));
        let copy = tmp.path().join("copy");
        restore(&second, &copy)?;
        assert_eq!(verify(&copy, false)?["history"], "passed");
        let resumed = Workspace::open(&copy, false)?;
        assert_eq!(
            resumed.handle(json!({"op":"read","root":root,"id":"@4","detail":true}))?["content"],
            "Continued after restore"
        );
    }
    Ok(())
}
