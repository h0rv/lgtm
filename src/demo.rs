use std::collections::HashMap;

use jiff::{SignedDuration, Timestamp};
use serde::Deserialize;
use serde_json::Value;

use crate::domain::{
    BranchName, ChangeRequest, ChangedFile, CommitSha, CrDetail, CrKey, Login, ReadyReview,
    RepoPath, ThreadId,
};
use crate::forge::{ApprovalResult, ForgeError, ForgeProvider, Inbox, MergeOutcome};

const DATA: &str = include_str!("demo.json");

#[derive(Debug, Deserialize)]
struct Data {
    viewer: Login,
    crs: Vec<ChangeRequest>,
    details: Vec<Entry>,
}

#[derive(Debug, Deserialize)]
struct Entry {
    number: u64,
    detail: CrDetail,
    files: Vec<ChangedFile>,
}

/// Made-up pull requests for screenshots and trying lgtm without a token. Writes succeed and change nothing.
#[derive(Debug)]
pub struct DemoForge {
    viewer: Login,
    crs: Vec<ChangeRequest>,
    details: HashMap<u64, (CrDetail, Vec<ChangedFile>)>,
}

impl DemoForge {
    pub fn new(now: Timestamp) -> Result<Self, ForgeError> {
        let mut raw: Value = serde_json::from_str(DATA)?;
        let anchor: Timestamp = raw
            .get("anchor")
            .and_then(Value::as_str)
            .and_then(|s| s.parse().ok())
            .unwrap_or(now);
        shift(&mut raw, now.duration_since(anchor));
        let data: Data = serde_json::from_value(raw)?;
        Ok(Self {
            viewer: data.viewer,
            crs: data.crs,
            details: data
                .details
                .into_iter()
                .map(|e| (e.number, (e.detail, e.files)))
                .collect(),
        })
    }

    fn entry(&self, key: &CrKey) -> Result<&(CrDetail, Vec<ChangedFile>), ForgeError> {
        self.details
            .get(&key.number.get())
            .ok_or_else(|| ForgeError::Api("not in the demo".to_owned()))
    }
}

fn shift(value: &mut Value, by: SignedDuration) {
    match value {
        Value::Object(map) => {
            for (k, v) in map.iter_mut() {
                if k.ends_with("_at")
                    && let Some(t) = v.as_str().and_then(|s| s.parse::<Timestamp>().ok())
                    && let Ok(moved) = t.checked_add(by)
                {
                    *v = Value::String(moved.to_string());
                } else {
                    shift(v, by);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|v| shift(v, by)),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
    }
}

impl ForgeProvider for DemoForge {
    fn list_open(&self) -> Result<Inbox, ForgeError> {
        Ok(Inbox {
            viewer: self.viewer.clone(),
            crs: self.crs.clone(),
            budget: None,
        })
    }

    fn approve_many(&self, crs: &[ChangeRequest]) -> Vec<ApprovalResult> {
        crs.iter().map(|cr| (cr.key.clone(), Ok(()))).collect()
    }

    fn image(&self, _url: &str) -> Result<Vec<u8>, ForgeError> {
        Err(ForgeError::Api("the demo has no images".to_owned()))
    }

    fn submit_review(&self, _key: &CrKey, _review: &ReadyReview) -> Result<(), ForgeError> {
        Ok(())
    }

    fn reply(&self, _thread: &ThreadId, _body: &str) -> Result<(), ForgeError> {
        Ok(())
    }

    fn set_resolved(&self, _thread: &ThreadId, _resolved: bool) -> Result<(), ForgeError> {
        Ok(())
    }

    fn set_viewed(&self, _pr: &str, _path: &RepoPath, _viewed: bool) -> Result<(), ForgeError> {
        Ok(())
    }

    fn merge(
        &self,
        _key: &CrKey,
        _base: &BranchName,
        _head: &CommitSha,
    ) -> Result<MergeOutcome, ForgeError> {
        Ok(MergeOutcome::Merged)
    }

    fn detail(&self, key: &CrKey) -> Result<CrDetail, ForgeError> {
        self.entry(key).map(|(d, _)| d.clone())
    }

    fn files(&self, key: &CrKey) -> Result<Vec<ChangedFile>, ForgeError> {
        self.entry(key).map(|(_, f)| f.clone())
    }

    fn merge_base(
        &self,
        _key: &CrKey,
        _base: &BranchName,
        _head: &CommitSha,
    ) -> Result<CommitSha, ForgeError> {
        Err(ForgeError::Api("the demo has no git history".to_owned()))
    }

    fn file_at(
        &self,
        _key: &CrKey,
        _rev: &CommitSha,
        _path: &RepoPath,
    ) -> Result<Option<String>, ForgeError> {
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_should_load_and_end_near_now() {
        let now: Timestamp = "2030-06-01T00:00:00Z"
            .parse()
            .unwrap_or_else(|e| unreachable!("{e}"));
        let forge = DemoForge::new(now).unwrap_or_else(|e| unreachable!("{e}"));
        let inbox = forge.list_open().unwrap_or_else(|e| unreachable!("{e}"));
        assert!(inbox.crs.len() >= 5);
        assert!(inbox.crs.iter().all(|c| c.updated_at <= now));
        for cr in &inbox.crs {
            assert!(
                forge.detail(&cr.key).is_ok(),
                "{} has a detail",
                cr.key.number.get()
            );
        }
    }
}
