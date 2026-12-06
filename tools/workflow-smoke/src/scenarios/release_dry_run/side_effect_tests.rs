//! Release baseline, asset, and artefact side-effect tests.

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

#[tokio::test(start_paused = true)]
async fn a_dispatch_whose_outcome_is_unknown_fails_without_owning_a_run() {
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
    api.expect_list_runs().returning(|_, _| Ok(Vec::new()));

    let outcome = run(&config(), &deps(&api)).await;

    assert_eq!(outcome.status, ExitStatus::Failure);
    assert_eq!(outcome.report.run_id, 0);
    assert_eq!(outcome.report.status, "dispatch outcome unknown");
    assert!(
        outcome
            .report
            .notes
            .iter()
            .any(|note| note.contains("outcome unknown"))
    );
}

#[rstest]
#[tokio::test]
async fn a_release_is_reported_even_when_the_artefact_listing_fails(mut captured: Captured) {
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    captured.api.expect_list_releases().returning(move || {
        if counter.fetch_add(1, Ordering::SeqCst) == 0 {
            Ok(Vec::new())
        } else {
            Ok(vec![crate::github::Release {
                id: 42,
                draft: false,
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
        .returning(|_| Err(GitHubError::Transport("artefact listing failed".to_owned())));

    let outcome = run(&config(), &deps(&captured.api)).await;

    assert_eq!(outcome.status, ExitStatus::Failure);
    let notes = outcome.report.notes.join("\n");
    assert!(notes.contains("release 42"), "{notes}");
    assert!(notes.contains("artefact check failed"), "{notes}");
}
