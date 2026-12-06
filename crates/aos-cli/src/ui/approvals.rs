use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use aos_core::BoxFuture;
use aos_harness::approval::{ApprovalRequest, Approver};
use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;

use super::lock;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PendingApproval {
    pub session: String,
    pub call_id: String,
    pub tool: String,
    pub input: serde_json::Value,
    pub risk: aos_tools::Risk,
}

struct Waiter {
    view: PendingApproval,
    tx: oneshot::Sender<bool>,
}

type Key = (String, String);

/// Pending requests keyed by (session, call id); an entry lives only while its `approve` future does
/// (test: tests/ui.rs::approval_deny_and_stop).
#[derive(Clone, Default)]
pub struct Approvals {
    pending: Arc<Mutex<HashMap<Key, Waiter>>>,
}

impl Approvals {
    pub fn list(&self) -> Vec<PendingApproval> {
        let mut out: Vec<PendingApproval> = lock(&self.pending)
            .values()
            .map(|w| w.view.clone())
            .collect();
        out.sort_by(|a, b| (&a.session, &a.call_id).cmp(&(&b.session, &b.call_id)));
        out
    }

    pub fn has_session(&self, session: &str) -> bool {
        lock(&self.pending).keys().any(|(s, _)| s == session)
    }

    /// False when no request is waiting under that key (unchecked).
    pub fn decide(&self, session: &str, call_id: &str, approved: bool) -> bool {
        let waiter = lock(&self.pending).remove(&(session.to_owned(), call_id.to_owned()));
        match waiter {
            Some(w) => w.tx.send(approved).is_ok(),
            None => false,
        }
    }

    pub fn approver(&self, session: &str) -> UiApprover {
        UiApprover {
            session: session.to_owned(),
            approvals: self.clone(),
        }
    }
}

struct Remove {
    approvals: Approvals,
    key: Key,
}

impl Drop for Remove {
    fn drop(&mut self) {
        lock(&self.approvals.pending).remove(&self.key);
    }
}

/// Approves only on an explicit user decision; a dropped sender denies (unchecked).
pub struct UiApprover {
    session: String,
    approvals: Approvals,
}

impl Approver for UiApprover {
    fn approve<'a>(&'a self, req: &'a ApprovalRequest) -> BoxFuture<'a, bool> {
        Box::pin(async move {
            let (tx, rx) = oneshot::channel();
            let key = (self.session.clone(), req.call_id.clone());
            let view = PendingApproval {
                session: self.session.clone(),
                call_id: req.call_id.clone(),
                tool: req.tool.clone(),
                input: req.input.clone(),
                risk: req.risk,
            };
            lock(&self.approvals.pending).insert(key.clone(), Waiter { view, tx });
            let _remove = Remove {
                approvals: self.approvals.clone(),
                key,
            };
            rx.await.unwrap_or(false)
        })
    }
}
