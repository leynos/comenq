//! `request_state` against a small model over generated queue histories.
//!
//! Generated sequences of puts, attempts, removals and restarts check that no
//! order of events gives a wrong answer that the named cases miss.

use super::tests::outcome;
use crate::config::Config;
use crate::listener::protocol::dispatch_request;
use crate::queue::SharedQueue;
use comenq_domain::{QueuedEntry, RequestStatus};
use comenq_lib::{
    CommentRequest,
    protocol::{Request, Response},
};
use proptest::prelude::*;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use tempfile::TempDir;
use test_support::temp_config;

const URL: &str = "https://github.com/o/r/issues/1#issuecomment-1";

#[derive(Debug, Clone, Copy)]
enum Op {
    Put,
    Claim,
    Succeed,
    Refuse,
    Doubt,
    Del(usize),
    Restart,
}

/// What the model knows about one request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Model {
    /// Queued; `true` once an attempt has left its outcome open.
    Queued(bool),
    Posted,
    Removed,
    /// Removed during an attempt; `true` when an earlier one was left open.
    RemovedInFlight(bool),
    RemovedUnconfirmed,
}

impl Model {
    fn agrees_with(self, status: &RequestStatus) -> bool {
        matches!(
            (self, status),
            (Self::Queued(_), RequestStatus::Queued { .. })
                | (Self::Posted, RequestStatus::Posted { .. })
                | (Self::Removed, RequestStatus::Removed)
                | (Self::RemovedInFlight(_), RequestStatus::RemovalPending)
                | (Self::RemovedUnconfirmed, RequestStatus::RemovedUnconfirmed)
        )
    }
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        3 => Just(Op::Put),
        3 => Just(Op::Claim),
        1 => Just(Op::Succeed),
        1 => Just(Op::Refuse),
        1 => Just(Op::Doubt),
        3 => (0..4_usize).prop_map(Op::Del),
        1 => Just(Op::Restart),
    ]
}

struct World {
    config: Arc<Config>,
    queue: Arc<SharedQueue>,
    requests: BTreeMap<String, Model>,
    attempt: Option<QueuedEntry>,
}

impl World {
    async fn apply(&mut self, step: usize, op: Op) -> anyhow::Result<()> {
        match op {
            Op::Put => self.put(step).await?,
            Op::Claim if self.attempt.is_none() => {
                let due = self.queue.claim_next_due_domain().await?;
                self.attempt = due.map(|due| due.entry);
            }
            Op::Claim => {}
            Op::Succeed => self.succeed().await?,
            Op::Refuse => self.fail(true).await?,
            Op::Doubt => self.fail(false).await?,
            Op::Del(pick) => self.del(pick).await?,
            Op::Restart => self.restart()?,
        }
        Ok(())
    }

    async fn succeed(&mut self) -> anyhow::Result<()> {
        if let Some(entry) = self.attempt.take() {
            self.queue
                .complete_entry(&entry, "hash", Some(URL.into()))
                .await?;
            self.requests
                .insert(entry.id.as_str().to_owned(), Model::Posted);
        }
        Ok(())
    }

    /// Reopen the queue, which forgets any attempt that was running.
    fn restart(&mut self) -> anyhow::Result<()> {
        self.queue = SharedQueue::open(Arc::clone(&self.config))?;
        self.end_attempt(false);
        Ok(())
    }

    /// The open attempt ends without a post: `refused` says GitHub said no.
    fn end_attempt(&mut self, refused: bool) {
        let Some(entry) = self.attempt.take() else {
            return;
        };
        if let Some(model) = self.requests.get_mut(entry.id.as_str()) {
            *model = match *model {
                Model::Queued(doubt) => Model::Queued(doubt || !refused),
                Model::RemovedInFlight(false) if refused => Model::Removed,
                Model::RemovedInFlight(_) => Model::RemovedUnconfirmed,
                other => other,
            };
        }
    }

    async fn put(&mut self, step: usize) -> anyhow::Result<()> {
        let request = CommentRequest {
            owner: "o".into(),
            repo: "r".into(),
            pr_number: 1,
            body: format!("step {step}"),
        };
        let put = Request::Put {
            request,
            immediate: true,
        };
        let Response::Ok {
            entry: Some(entry), ..
        } = dispatch_request(&self.queue, put).await
        else {
            anyhow::bail!("put failed");
        };
        self.requests.insert(entry.id, Model::Queued(false));
        Ok(())
    }

    /// End the open attempt without a post.
    async fn fail(&mut self, refused: bool) -> anyhow::Result<()> {
        let Some(entry) = self.attempt.as_ref() else {
            return Ok(());
        };
        let token = entry
            .claim_token
            .as_ref()
            .map_or("", |token| token.as_str());
        self.queue
            .release_attempt(entry.id.as_str(), token, outcome(refused))
            .await?;
        self.end_attempt(refused);
        Ok(())
    }

    async fn del(&mut self, pick: usize) -> anyhow::Result<()> {
        let queued: Vec<String> = self
            .requests
            .iter()
            .filter(|(_, model)| matches!(model, Model::Queued(_)))
            .map(|(id, _)| id.clone())
            .collect();
        let Some(id) = queued.get(pick % queued.len().max(1)) else {
            return Ok(());
        };
        self.queue.del(id).await?;
        let in_flight = self
            .attempt
            .as_ref()
            .is_some_and(|entry| entry.id.as_str() == id);
        let doubt = self.requests.get(id) == Some(&Model::Queued(true));
        let model = match (in_flight, doubt) {
            (true, _) => Model::RemovedInFlight(doubt),
            (false, true) => Model::RemovedUnconfirmed,
            (false, false) => Model::Removed,
        };
        self.requests.insert(id.clone(), model);
        Ok(())
    }

    /// Every request reads as the model says, and asking changes no file.
    async fn check(&self, step: usize, op: Op) -> Result<(), TestCaseError> {
        let before = contents(&self.config.queue_path);
        for (id, model) in &self.requests {
            let status = self.queue.request_state(id).await;
            let status = status.map_err(|error| TestCaseError::fail(error.to_string()))?;
            prop_assert!(
                model.agrees_with(&status),
                "step {step} {op:?}: {id} is {model:?}, reported {status:?}"
            );
        }
        let unknown = self.queue.request_state("deadbeef").await;
        prop_assert!(matches!(unknown, Ok(RequestStatus::Unknown)));
        prop_assert_eq!(contents(&self.config.queue_path), before);
        Ok(())
    }
}

/// Every file below `root` with its bytes.
fn contents(root: &Path) -> BTreeMap<std::path::PathBuf, Vec<u8>> {
    let mut found = BTreeMap::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        for file in std::fs::read_dir(directory).expect("list").flatten() {
            let path = file.path();
            if path.is_dir() {
                pending.push(path);
            } else {
                let bytes = std::fs::read(&path).expect("read");
                found.insert(path, bytes);
            }
        }
    }
    found
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn every_request_reads_as_the_model_says(ops in prop::collection::vec(op(), 1..24)) {
        let dir = TempDir::new().expect("tempdir");
        let config = Arc::new(Config::from(temp_config(&dir).with_cooldown(0)));
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        runtime.block_on(async {
            let mut world = World {
                queue: SharedQueue::open(Arc::clone(&config)).expect("open"),
                config,
                requests: BTreeMap::new(),
                attempt: None,
            };
            for (step, op) in ops.into_iter().enumerate() {
                let applied = world.apply(step, op).await;
                applied.map_err(|error| TestCaseError::fail(format!("{op:?}: {error}")))?;
                world.check(step, op).await?;
            }
            Ok::<_, TestCaseError>(())
        })?;
    }
}
