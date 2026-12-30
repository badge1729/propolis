//! Publish a proof only after the normal certification job and export checks.
//! All clients use the same fixed output tree. No request supplies a path.
use crate::{
    Record, Workspace, digest, lean,
    model::{Graph, require_revision},
    protocol::Query,
    store::Store,
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
};

/// Publication can only be constructed from a current certificate.
/// Returning JSON and writing a file consume the very same checked source.
struct Publication {
    source: String,
    receipt: Value,
    challenge: Option<String>,
}

impl Store {
    pub(super) fn export(&self, root: &str, q: &Query, epoch: &str, env: &str) -> Result<Value> {
        let mut published = self.publication(
            root,
            q.id()?,
            q.revision.context("Provide revision")?,
            epoch,
            env,
            q.job.as_deref(),
        )?;
        published.receipt["source"] = Value::String(published.source);
        Ok(published.receipt)
    }

    fn publication(
        &self,
        root: &str,
        id: &str,
        revision: i64,
        epoch: &str,
        env: &str,
        requested_job: Option<&str>,
    ) -> Result<Publication> {
        // Finalization also needs competing conclusions about the root.
        let focus = if requested_job.is_some() { root } else { id };
        let graph = Graph::new(self.focused(root, focus)?);
        let record = graph.current(id)?;
        require_revision(revision, record)?;
        // A later ordinary check can affect the display but never supply
        // publication data. A newer certification supersedes an older one.
        let mut cert = record
            .verified_certificate(self, epoch, env)?
            .context("Check this proof revision with certify:true before export")?;
        ensure!(
            requested_job.is_none_or(|id| cert["id"] == id),
            "A newer certification superseded this request. Inspect it before publishing."
        );
        let check = &mut cert["result"];
        let mut receipt = check["verification"].take();
        let (link, verdict) = record.verdict(&mut receipt)?;
        let accepted = if record.objective_target().is_some() {
            let (status, revision) = self.require_accepted_objective(root, link.version)?;
            self.verify_objective(
                root,
                link.version,
                receipt["objectiveHash"]
                    .as_str()
                    .context("Missing certified objective")?,
            )?;
            let goal = self.record(root, root, revision)?;
            ensure!(
                goal.version == link.version,
                "Accepted objective version mismatch"
            );
            receipt["objectiveStatus"] = json!(status);
            receipt["objectiveRevision"] = json!(revision);
            Some(json!({
                "root":root,"id":root,"revision":revision, "version":goal.version, "title":goal.title,
                "content":goal.content, "formal":goal.formal, "modules":goal.modules,
                "links":goal.references()
            }))
        } else {
            None
        };
        if requested_job.is_some() {
            ensure!(
                accepted.is_some(),
                "Expected an unconditional root proof or refutation"
            );
            self.require_opening(root, link.version)?;
            // Judge the selected theorem by this exact certificate even if
            // another client has since started an ordinary check of it.
            for other in graph
                .records
                .iter()
                .filter(|r| r.objective_target().is_some_and(|t| t.rel != link.rel))
            {
                let row = graph.focus_row(self, Some((epoch, env)), &other.id)?;
                ensure!(
                    row["check"]["status"] != "checked",
                    "Conflicting Lean result on {}. Review it before finalizing.",
                    other.id
                );
            }
        }
        let source = serde_json::from_value(check["source"].take())?;
        let original = self.record(root, root, 1)?;
        let mut metadata = json!({
            "root":root, "id":id, "revision":record.revision, "version":record.version,
            "originalObjective":{"title":original.title,"content":original.content,"formal":original.formal,"modules":original.modules},
            "status":verdict, "verification":receipt,
            "links":record.references(), "inputs":check["reused"]
        });
        if let Some(accepted) = accepted {
            metadata["acceptedObjective"] = accepted;
        }
        if let Some(trace) = check.get_mut("proofTrace") {
            metadata["proofTrace"] = trace.take();
        }
        Ok(Publication {
            source,
            receipt: metadata,
            challenge: check["challenge"].as_str().map(str::to_owned),
        })
    }
}

impl Workspace {
    pub(super) fn finalize(
        &self,
        proof: &Record,
        job: &str,
        manuscript: Option<crate::publication::Manuscript>,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Value> {
        // Queue time is independent of the Lean execution timeout.
        let done = self.wait(Some(&proof.root), job, Some(u64::MAX), false, cancelled)?;
        if done["status"] != "finished" || done["outcome"] != "checked" {
            let result = &done["result"];
            let reason = result["error"]
                .as_str()
                .or_else(|| result["errors"][0]["text"].as_str())
                .or_else(|| done["outcome"].as_str())
                .unwrap_or("interrupted");
            bail!(
                "Certification of {} failed ({reason:.512}). Inspect job {job}.",
                proof.id
            );
        }

        let shared = &self.shared;
        let env = lean::fingerprint(&shared.project)?;
        ensure!(!cancelled(), "Call cancelled");
        let Publication {
            source,
            receipt: export,
            challenge,
        } = {
            let state = shared.lock();
            ensure!(!state.stopping, "Workspace closing");
            state.db.publication(
                &proof.root,
                &proof.id,
                proof.revision,
                &shared.epoch,
                &env,
                Some(job),
            )?
        };
        ensure!(
            export["verification"]["sourceHash"] == done["result"]["verification"]["sourceHash"],
            "The certified source changed before publication"
        );
        let mut result = json!({});
        let (dir, file, receipt) = if let Some(paper) = manuscript {
            let package = paper.build(&shared.project, &source, challenge.as_deref(), &export)?;
            ensure!(!cancelled(), "Publication cancelled");
            ensure!(
                lean::fingerprint(&shared.project)? == env,
                "Lean project changed while packaging"
            );
            let state = shared.lock();
            ensure!(!state.stopping, "Workspace closing");
            paper.check_current(&state.db, &proof.root)?;
            state.db.publication(
                &proof.root,
                &proof.id,
                proof.revision,
                &shared.epoch,
                &env,
                Some(job),
            )?;
            let dir = package.commit(&shared.project)?;
            result = json!({"directory":dir,"pdf":dir.join("Paper.pdf"),"format":package.format,"comparator":package.comparator,"paper":paper.pin()});
            (dir, package.proof, "verification/Receipt.json")
        } else {
            (
                publish(&shared.project, &export, &source)?,
                "Proof.lean",
                "Proof.json",
            )
        };
        let mut reply = json!({
            "status":"finalized","verdict":export["status"],
            "root":proof.root,"id":proof.id,"revision":proof.revision,
            "file":dir.join(file), "receipt":dir.join(receipt),
            "originalObjective":export["originalObjective"],
            "acceptedObjective":export["acceptedObjective"],
            "verification":export["verification"],"job":job
        });
        if let Some(fields) = result.as_object_mut() {
            reply.as_object_mut().unwrap().append(fields);
        }
        Ok(reply)
    }
}

// The project fingerprint already excludes dist. Publishing inside the Lean
// source tree would invalidate the certificate we just produced.
fn publish(project: &Path, receipt: &Value, source: &str) -> Result<PathBuf> {
    let theorem = receipt["verification"]["theorem"]
        .as_str()
        .filter(|name| lean::identifier(name))
        .context("Missing Lean theorem name")?;
    let mut metadata = serde_json::to_vec_pretty(receipt)?;
    metadata.push(b'\n');
    let name: String = theorem.chars().take(40).collect();
    let parent = crate::publication::parent(project)?;
    let dir = parent.join(format!("{name}-{}", &digest(&metadata)[..16]));
    let files = [
        ("Proof.lean", source.as_bytes()),
        ("Proof.json", metadata.as_slice()),
    ];
    let staged = tempfile::tempdir_in(&parent)?;
    for (file, bytes) in files {
        fs::write(staged.path().join(file), bytes)?;
    }
    // One rename makes both files visible. Concurrent identical submissions
    // may share an existing pair but must never overwrite a user's edits.
    if let Err(e) = fs::rename(staged.path(), &dir) {
        if !dir.try_exists()? {
            return Err(e).with_context(|| format!("Publishing {}", dir.display()));
        }
        ensure!(
            fs::symlink_metadata(&dir)?.is_dir()
                && files.iter().all(|(file, bytes)| {
                    let path = dir.join(file);
                    fs::symlink_metadata(&path).is_ok_and(|m| m.is_file())
                        && fs::read(path).is_ok_and(|data| data == *bytes)
                }),
            "Existing proof files differ at {}. Move them before retrying.",
            dir.display()
        );
    }
    Ok(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_publication_preserves_local_edits_and_separates_receipts() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let project = tmp.path();
        let receipt = json!({"verification":{"theorem":"Parity.odd"},"revision":1});
        let source = "theorem Parity.odd : True := by\n  trivial\n";
        let before = lean::fingerprint(project)?;
        let dir = publish(project, &receipt, source)?;
        assert_eq!(lean::fingerprint(project)?, before);
        assert_eq!(publish(project, &receipt, source)?, dir);
        let proof = dir.join("Proof.lean");
        assert_eq!(fs::read_to_string(&proof)?, source);
        fs::write(&proof, "local edit")?;
        assert!(publish(project, &receipt, source).is_err());
        let mut next = receipt;
        next["revision"] = json!(2);
        assert_ne!(publish(project, &next, source)?, dir);
        assert_eq!(fs::read_to_string(proof)?, "local edit");
        Ok(())
    }
}
