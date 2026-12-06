//! Release dry-run structure and policy tests.

#![expect(
    clippy::expect_used,
    reason = "test fixtures use expect to state their assumptions"
)]

use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

use mockall::predicate::eq;
use rstest::rstest;

use crate::{
    github::{Artifact, GitHubError, Job, MockGitHubApi},
    report::ExitStatus,
};

use super::run;
use super::test_support::{
    Captured, captured, completed_run, config, deps, expect_completed_run, expect_no_releases,
    passing_jobs,
};

#[rstest]
#[tokio::test]
async fn a_well_formed_dry_run_passes(mut captured: Captured) {
    expect_no_releases(&mut captured.api);
    expect_completed_run(&mut captured.api, Arc::clone(&captured.store), "success");
    captured
        .api
        .expect_list_jobs()
        .returning(|_| Ok(passing_jobs()));
    captured
        .api
        .expect_list_artifacts()
        .returning(|_| Ok(Vec::new()));

    let outcome = run(&config(), &deps(&captured.api)).await;

    assert_eq!(outcome.status, ExitStatus::Pass);
    assert_eq!(
        outcome.report.skipped_jobs,
        vec!["release / Publish GitHub release".to_owned()]
    );
    assert!(
        outcome
            .report
            .notes
            .iter()
            .any(|note| note.contains("no workflow artefacts"))
    );
}

#[rstest]
#[tokio::test]
async fn a_publishing_job_that_is_not_skipped_fails(mut captured: Captured) {
    expect_no_releases(&mut captured.api);
    expect_completed_run(&mut captured.api, Arc::clone(&captured.store), "success");
    captured.api.expect_list_jobs().returning(|_| {
        let mut jobs = passing_jobs();
        if let Some(publish) = jobs.iter_mut().find(|job| job.name.contains("Publish")) {
            publish.conclusion = Some("success".to_owned());
            publish.runner_name = Some("runner-1".to_owned());
        }
        Ok(jobs)
    });

    captured
        .api
        .expect_list_artifacts()
        .returning(|_| Ok(Vec::new()));
    let outcome = run(&config(), &deps(&captured.api)).await;

    assert_eq!(outcome.status, ExitStatus::Failure);
    assert!(
        outcome
            .report
            .notes
            .iter()
            .any(|note| note.contains("expected \"skipped\""))
    );
}

#[rstest]
#[tokio::test]
async fn a_missing_matrix_build_fails_and_lists_the_jobs(mut captured: Captured) {
    expect_no_releases(&mut captured.api);
    expect_completed_run(&mut captured.api, Arc::clone(&captured.store), "success");
    captured.api.expect_list_jobs().returning(|_| {
        let mut jobs = passing_jobs();
        jobs.retain(|job| !job.name.contains("aarch64"));
        Ok(jobs)
    });

    captured
        .api
        .expect_list_artifacts()
        .returning(|_| Ok(Vec::new()));
    let outcome = run(&config(), &deps(&captured.api)).await;

    assert_eq!(outcome.status, ExitStatus::Failure);
    assert!(
        outcome
            .report
            .notes
            .iter()
            .any(|note| note.contains("is missing"))
    );
}

#[rstest]
#[tokio::test]
async fn a_failed_policy_job_fails(mut captured: Captured) {
    expect_no_releases(&mut captured.api);
    expect_completed_run(&mut captured.api, Arc::clone(&captured.store), "success");
    captured.api.expect_list_jobs().returning(|_| {
        let mut jobs = passing_jobs();
        if let Some(policy) = jobs
            .iter_mut()
            .find(|job| job.name == "assert-dry-run-policy")
        {
            policy.conclusion = Some("failure".to_owned());
        }
        Ok(jobs)
    });

    captured
        .api
        .expect_list_artifacts()
        .returning(|_| Ok(Vec::new()));
    let outcome = run(&config(), &deps(&captured.api)).await;

    assert_eq!(outcome.status, ExitStatus::Failure);
    assert!(
        outcome
            .report
            .notes
            .iter()
            .any(|note| note.contains("assert-dry-run-policy"))
    );
}

#[rstest]
#[tokio::test]
async fn a_failed_policy_still_reports_unexpected_artefacts(mut captured: Captured) {
    expect_no_releases(&mut captured.api);
    expect_completed_run(&mut captured.api, Arc::clone(&captured.store), "success");
    captured.api.expect_list_jobs().returning(|_| {
        let mut jobs = passing_jobs();
        if let Some(policy) = jobs
            .iter_mut()
            .find(|job| job.name == "assert-dry-run-policy")
        {
            policy.conclusion = Some("failure".to_owned());
        }
        Ok(jobs)
    });
    captured.api.expect_list_artifacts().returning(|_| {
        Ok(vec![Artifact {
            id: 9,
            name: "comenq-amd64".to_owned(),
        }])
    });

    let outcome = run(&config(), &deps(&captured.api)).await;

    assert_eq!(outcome.status, ExitStatus::Failure);
    assert!(
        outcome
            .report
            .notes
            .iter()
            .any(|note| note.contains("assert-dry-run-policy"))
    );
    assert!(
        outcome
            .report
            .notes
            .iter()
            .any(|note| note.contains("9 (comenq-amd64)"))
    );
}

#[rstest]
#[tokio::test]
async fn an_unexpected_artefact_fails_and_names_it(mut captured: Captured) {
    expect_no_releases(&mut captured.api);
    expect_completed_run(&mut captured.api, Arc::clone(&captured.store), "success");
    captured
        .api
        .expect_list_jobs()
        .returning(|_| Ok(passing_jobs()));
    captured.api.expect_list_artifacts().returning(|_| {
        Ok(vec![Artifact {
            id: 9,
            name: "comenq-amd64".to_owned(),
        }])
    });

    let outcome = run(&config(), &deps(&captured.api)).await;

    assert_eq!(outcome.status, ExitStatus::Failure);
    assert!(
        outcome
            .report
            .notes
            .iter()
            .any(|note| note.contains("9 (comenq-amd64)"))
    );
}

#[rstest]
#[tokio::test]
async fn a_failed_run_fails_without_cancelling_a_completed_run(mut captured: Captured) {
    expect_no_releases(&mut captured.api);
    expect_completed_run(&mut captured.api, Arc::clone(&captured.store), "failure");
    captured
        .api
        .expect_list_jobs()
        .returning(|_| Ok(passing_jobs()));

    captured
        .api
        .expect_list_artifacts()
        .returning(|_| Ok(Vec::new()));
    let outcome = run(&config(), &deps(&captured.api)).await;

    assert_eq!(outcome.status, ExitStatus::Failure);
    assert!(
        outcome
            .report
            .notes
            .iter()
            .any(|note| note.contains("concluded failure"))
    );
}

#[rstest]
#[tokio::test]
async fn a_polling_error_preserves_the_owned_run(mut captured: Captured) {
    expect_no_releases(&mut captured.api);
    captured
        .api
        .expect_list_artifacts()
        .returning(|_| Ok(Vec::new()));
    let calls = Arc::new(AtomicUsize::new(0));
    captured
        .api
        .expect_cancel_run()
        .with(eq(7))
        .returning(|_| Ok(()));
    let get_store = Arc::clone(&captured.store);
    let get_calls = Arc::clone(&calls);
    captured.api.expect_get_run().returning(move |_| {
        let call = get_calls.fetch_add(1, Ordering::SeqCst);
        let token = get_store.lock().expect("token store lock").clone();
        match call {
            0 => Ok(completed_run(&token, "success")),
            1 => Err(GitHubError::Transport("boom".to_owned())),
            _ => Ok(completed_run(&token, "cancelled")),
        }
    });

    let outcome = run(&config(), &deps(&captured.api)).await;

    assert_eq!(outcome.status, ExitStatus::Failure);
    assert_eq!(outcome.report.run_id, 7);
    assert_eq!(outcome.report.cleanup, vec!["cancelled".to_owned()]);
    assert!(
        outcome
            .report
            .notes
            .iter()
            .any(|note| note.contains("boom"))
    );
}

#[rstest]
#[tokio::test]
async fn a_new_release_fails_the_dry_run(mut captured: Captured) {
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    captured.api.expect_list_releases().returning(move || {
        let call = counter.fetch_add(1, Ordering::SeqCst);
        if call == 0 {
            Ok(Vec::new())
        } else {
            Ok(vec![crate::github::Release {
                id: 42,
                draft: true,
                assets: Vec::new(),
            }])
        }
    });
    expect_completed_run(&mut captured.api, Arc::clone(&captured.store), "success");
    captured
        .api
        .expect_list_jobs()
        .returning(|_| Ok(passing_jobs()));
    captured
        .api
        .expect_list_artifacts()
        .returning(|_| Ok(Vec::new()));

    let outcome = run(&config(), &deps(&captured.api)).await;

    assert_eq!(outcome.status, ExitStatus::Failure);
    assert!(
        outcome
            .report
            .notes
            .iter()
            .any(|note| note.contains("release 42"))
    );
}

#[rstest]
#[tokio::test]
async fn a_new_release_asset_fails_the_dry_run(mut captured: Captured) {
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    captured.api.expect_list_releases().returning(move || {
        let call = counter.fetch_add(1, Ordering::SeqCst);
        let assets = if call == 0 {
            Vec::new()
        } else {
            vec![crate::github::ReleaseAsset { id: 77 }]
        };
        Ok(vec![crate::github::Release {
            id: 42,
            draft: true,
            assets,
        }])
    });
    expect_completed_run(&mut captured.api, Arc::clone(&captured.store), "success");
    captured
        .api
        .expect_list_jobs()
        .returning(|_| Ok(passing_jobs()));
    captured
        .api
        .expect_list_artifacts()
        .returning(|_| Ok(Vec::new()));

    let outcome = run(&config(), &deps(&captured.api)).await;

    assert_eq!(outcome.status, ExitStatus::Failure);
    assert!(
        outcome
            .report
            .notes
            .iter()
            .any(|note| note.contains("asset 77 on release 42"))
    );
}

#[rstest]
#[tokio::test]
async fn a_duplicate_build_name_fails(mut captured: Captured) {
    expect_no_releases(&mut captured.api);
    expect_completed_run(&mut captured.api, Arc::clone(&captured.store), "success");
    captured.api.expect_list_jobs().returning(|_| {
        let mut jobs = passing_jobs();
        let mut duplicate = jobs
            .iter()
            .find(|job| job.name.contains("comenq for x86_64"))
            .cloned()
            .expect("the fixture has a build");
        duplicate.name = "release / Build unexpected-target".to_owned();
        jobs.push(duplicate);
        Ok(jobs)
    });
    captured
        .api
        .expect_list_artifacts()
        .returning(|_| Ok(Vec::new()));

    let outcome = run(&config(), &deps(&captured.api)).await;

    assert_eq!(outcome.status, ExitStatus::Failure);
    assert!(
        outcome
            .report
            .notes
            .iter()
            .any(|note| note.contains("distinct matrix build jobs"))
    );
}

#[rstest]
#[tokio::test(start_paused = true)]
async fn artefacts_are_checked_after_a_cancelled_run(mut captured: Captured) {
    expect_no_releases(&mut captured.api);
    let cancelled = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&cancelled);
    captured
        .api
        .expect_cancel_run()
        .with(eq(7))
        .returning(move |_| {
            flag.store(true, Ordering::SeqCst);
            Ok(())
        });
    let flag = Arc::clone(&cancelled);
    let get_store = Arc::clone(&captured.store);
    captured.api.expect_get_run().returning(move |_| {
        let token = get_store.lock().expect("token store lock").clone();
        if flag.load(Ordering::SeqCst) {
            Ok(completed_run(&token, "cancelled"))
        } else {
            let mut run = completed_run(&token, "success");
            run.status = Some("queued".to_owned());
            run.conclusion = None;
            Ok(run)
        }
    });
    captured.api.expect_list_jobs().returning(|_| {
        Ok(vec![Job {
            name: "release / metadata".to_owned(),
            status: Some("queued".to_owned()),
            ..Job::default()
        }])
    });
    captured.api.expect_list_artifacts().returning(|_| {
        Ok(vec![Artifact {
            id: 11,
            name: "comenq-arm64".to_owned(),
        }])
    });

    let outcome = run(&config(), &deps(&captured.api)).await;

    assert_eq!(outcome.status, ExitStatus::Failure);
    assert!(
        outcome
            .report
            .notes
            .iter()
            .any(|note| note.contains("11 (comenq-arm64)"))
    );
}

#[rstest]
#[tokio::test(start_paused = true)]
async fn a_queue_timeout_reports_an_unavailable_runner(mut captured: Captured) {
    expect_no_releases(&mut captured.api);
    captured
        .api
        .expect_list_artifacts()
        .returning(|_| Ok(Vec::new()));
    let cancelled = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&cancelled);
    captured
        .api
        .expect_cancel_run()
        .with(eq(7))
        .returning(move |_| {
            flag.store(true, Ordering::SeqCst);
            Ok(())
        });
    let flag = Arc::clone(&cancelled);
    let get_store = Arc::clone(&captured.store);
    captured.api.expect_get_run().returning(move |_| {
        let token = get_store.lock().expect("token store lock").clone();
        if flag.load(Ordering::SeqCst) {
            Ok(completed_run(&token, "cancelled"))
        } else {
            let mut run = completed_run(&token, "success");
            run.status = Some("queued".to_owned());
            run.conclusion = None;
            Ok(run)
        }
    });
    captured.api.expect_list_jobs().returning(|_| {
        Ok(vec![Job {
            name: "release / metadata".to_owned(),
            status: Some("queued".to_owned()),
            ..Job::default()
        }])
    });

    let outcome = run(&config(), &deps(&captured.api)).await;

    assert_eq!(outcome.status, ExitStatus::RunnerUnavailable);
    assert_eq!(outcome.report.cleanup, vec!["cancelled".to_owned()]);
}

#[tokio::test]
async fn a_dispatch_error_fails_before_a_run_exists() {
    let mut api = MockGitHubApi::new();
    api.expect_list_releases().returning(|| Ok(Vec::new()));
    api.expect_dispatch_workflow().returning(|_, _, _| {
        Err(GitHubError::Http {
            method: "POST",
            path: "/dispatch".to_owned(),
            status: 422,
            body: "invalid".to_owned(),
        })
    });

    let outcome = run(&config(), &deps(&api)).await;

    assert_eq!(outcome.status, ExitStatus::Failure);
    assert_eq!(outcome.report.run_id, 0);
    assert!(
        outcome
            .report
            .notes
            .iter()
            .any(|note| note.contains("HTTP 422"))
    );
}
