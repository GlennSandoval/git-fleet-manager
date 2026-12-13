use std::{sync::Arc, time::SystemTime};

use fleet_core::{Activity, ActivityBucket, Commit, Repository, RepositoryId, Upstream};
use ratatui::{Terminal, backend::TestBackend};

use super::*;

fn repo(name: &str, status: Status) -> MonitoredRepository {
    let path = std::path::Path::new("/fleet").join(name);
    MonitoredRepository {
        id: RepositoryId {
            root_id: "1".into(),
            relative_path: name.into(),
        },
        path: path.clone(),
        observed_at: SystemTime::UNIX_EPOCH,
        stale: false,
        error: None,
        summary: Arc::new(Repository {
            path,
            status: Ok(status),
            head: Ok(Head::Branch("main".into())),
            latest_commit: Ok(None),
            upstream: Ok(None),
            branches: Ok(vec![]),
            remotes: Ok(vec![]),
            stash_count: Ok(0),
            activity: Ok(Activity {
                total_commits: 0,
                contributor_count: 0,
                weekly_activity: std::array::from_fn(|_| ActivityBucket {
                    start: 0,
                    end: 0,
                    commits: 0,
                }),
            }),
        }),
    }
}

fn screen(app: &mut Dashboard, width: u16, height: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal.draw(|f| app.draw(f, false)).unwrap();
    terminal
        .backend()
        .buffer()
        .content
        .chunks(usize::from(width))
        .map(|row| row.iter().map(|cell| cell.symbol()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn stale_data_is_not_counted_as_current_or_presented_as_clean() {
    let mut app = Dashboard::default();
    let mut old = repo(
        "api",
        Status {
            untracked: vec!["old.txt".into()],
            ..Default::default()
        },
    );
    old.stale = true;
    old.error = Some("status failed".into());
    app.update(MonitorSnapshot {
        repositories: vec![repo("web", Status::default()), old],
        errors: vec!["unreadable directory".into()],
        ..Default::default()
    });
    let view = screen(&mut app, 60, 12);
    assert!(view.contains("0 dirty 1 stale"));
    assert!(view.contains("Incomplete scan: unreadable directory"));
    assert!(view.contains("› api"));
    assert!(view.contains("Stale: status failed"));
    assert!(!view.contains("old.txt"));
}

#[test]
fn refresh_follows_the_selected_repository_when_priorities_change() {
    let mut app = Dashboard::default();
    let mut api = repo("api", Status::default());
    let summary = Arc::get_mut(&mut api.summary).unwrap();
    summary.upstream = Ok(Some(Upstream {
        reference: "refs/remotes/origin/main".into(),
        ahead: 3,
        behind: 2,
    }));
    summary.latest_commit = Ok(Some(Commit {
        id: "f123456789".into(),
        subject: "Fix parser".into(),
        author_name: "A".into(),
        author_email: "a@example.org".into(),
        author_time: 0,
    }));
    let web = repo(
        "web",
        Status {
            staged: vec!["app.rs".into()],
            unstaged: vec!["app.rs".into()],
            untracked: vec!["test.rs".into()],
        },
    );
    app.update(MonitorSnapshot {
        repositories: vec![api.clone(), web],
        ..Default::default()
    });
    let view = screen(&mut app, 100, 18);
    for text in [
        "› web",
        "↑3 ↓2",
        "Fix parser",
        "1 staged  1 unstaged  1 untracked",
        "test.rs",
    ] {
        assert!(view.contains(text), "{view}");
    }
    assert_eq!(view.matches("app.rs").count(), 2);
    app.move_by(1);
    app.update(MonitorSnapshot {
        repositories: vec![api, repo("web", Status::default())],
        ..Default::default()
    });
    let view = screen(&mut app, 40, 14);
    assert!(view.contains("› api"));
    assert!(view.contains("origin/main: ↑3 ↓2"));
    app.update(MonitorSnapshot::default());
    assert!(screen(&mut app, 40, 14).contains("No repositories found"));
}

#[test]
fn narrow_panes_keep_the_repository_end_of_long_paths() {
    let mut app = Dashboard::default();
    let repo = repo(
        "workspace/clients/mobile/checkout/payment",
        Status::default(),
    );
    app.update(MonitorSnapshot {
        repositories: vec![repo],
        ..Default::default()
    });
    let view = screen(&mut app, 40, 12);
    assert!(view.contains("checkout/payment"), "{view}");
    assert!(
        view.lines()
            .any(|line| line.trim_end().ends_with("0 untracked"))
    );
}

#[test]
fn one_visible_file_is_scrollable_and_widening_restores_the_full_list() {
    let mut app = Dashboard::default();
    let status = Status {
        untracked: vec!["first".into(), "last".into()],
        ..Default::default()
    };
    app.update(MonitorSnapshot {
        repositories: vec![repo("api", status)],
        ..Default::default()
    });
    assert!(screen(&mut app, 34, 8).contains("first"));
    app.scroll_files(1);
    assert!(screen(&mut app, 34, 8).contains("last"));
    let view = screen(&mut app, 80, 15);
    assert!(view.contains("first") && view.contains("last"));
}
