use std::{sync::Arc, time::SystemTime};

use fleet_core::{Activity, ActivityBucket, Commit, Repository, RepositoryId, Upstream};
use ratatui::{
    Terminal,
    backend::TestBackend,
    style::{Color, Modifier},
};

use super::*;

fn repo(name: &str, status: Status) -> MonitoredRepository {
    let path = std::path::Path::new("/fleet").join(name);
    MonitoredRepository {
        id: RepositoryId {
            root_id: "1".into(),
            relative_path: name.into(),
        },
        path: path.clone(),
        worktrees: None,
        observed_at: SystemTime::UNIX_EPOCH,
        last_change: None,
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

fn mouse(kind: MouseEventKind, column: u16, row: u16) -> MouseEvent {
    MouseEvent {
        kind,
        column,
        row,
        modifiers: crossterm::event::KeyModifiers::NONE,
    }
}

fn type_keys(app: &mut Dashboard, keys: &str) {
    for c in keys.chars() {
        app.key(KeyCode::Char(c));
    }
}

#[test]
fn live_search_matches_paths_and_branches_and_cancel_restores_selection() {
    let mut app = Dashboard::default();
    app.lazygit = true;
    let mut web = repo("team/web", Status::default());
    Arc::get_mut(&mut web.summary).unwrap().head = Ok(Head::Branch("fix/QRg-1".into()));
    app.update(MonitorSnapshot {
        repositories: vec![repo("api", Status::default()), web],
        ..Default::default()
    });
    type_keys(&mut app, "/FIX/qrg-1");
    let view = screen(&mut app, 80, 16);
    assert!(
        view.contains("› team/web") && view.contains("1 of 1"),
        "{view}"
    );
    app.key(KeyCode::Char('x'));
    assert!(screen(&mut app, 34, 8).contains("No matching repositories"));
    assert!(app.lazygit_path().is_none());
    app.key(KeyCode::Backspace);
    assert!(screen(&mut app, 34, 8).contains("› team/web"));
    app.key(KeyCode::Esc);
    assert!(screen(&mut app, 80, 16).contains("› api"));

    type_keys(&mut app, "//FLEET/team");
    app.key(KeyCode::Enter);
    assert_eq!(app.lazygit_path(), Some(Path::new("/fleet/team/web")));
    type_keys(&mut app, "/absent");
    app.key(KeyCode::Esc);
    assert!(screen(&mut app, 80, 16).contains("1 of 1"));
    app.key(KeyCode::Esc);
    assert!(screen(&mut app, 80, 16).contains("2 of 2"));
}

#[test]
fn agent_filter_tracks_live_changes_and_attention_respects_search() {
    let mut app = Dashboard::default();
    let snapshot = || MonitorSnapshot {
        repositories: vec![
            repo("api", Status::default()),
            repo("web", Status::default()),
        ],
        ..Default::default()
    };
    let api = Path::new("/fleet/api");
    app.agents = crate::rex::Agents::fixture(api, false);
    app.update(snapshot());
    type_keys(&mut app, "jA");
    assert_eq!(app.selected_repo().unwrap().path, Path::new("/fleet/web"));
    type_keys(&mut app, "f");
    let menu = screen(&mut app, 34, 8);
    assert!(menu.contains("g  Agents") && menu.contains("Clear quick filter"));
    type_keys(&mut app, "g");
    let view = screen(&mut app, 80, 16);
    assert!(view.contains("◐ OMP") && view.contains("1 of 1"), "{view}");
    app.agents = Default::default();
    app.update(snapshot());
    assert!(screen(&mut app, 80, 16).contains("No matching repositories"));
    app.agents = crate::rex::Agents::fixture(api, true);
    app.update(snapshot());
    assert_eq!(app.selected_repo().unwrap().path, api);
    type_keys(&mut app, "fc/web");
    app.key(KeyCode::Enter);
    type_keys(&mut app, "A");
    assert_eq!(app.selected_repo().unwrap().path, Path::new("/fleet/web"));
    app.key(KeyCode::Esc);
    type_keys(&mut app, "A");
    assert_eq!(app.selected_repo().unwrap().path, api);
}

#[test]
fn quick_filters_combine_with_search_and_exclude_stale_status() {
    let tracked = |name, ahead, behind| {
        let mut entry = repo(name, Status::default());
        Arc::get_mut(&mut entry.summary).unwrap().upstream = Ok(Some(Upstream {
            reference: "refs/remotes/origin/main".into(),
            ahead,
            behind,
        }));
        entry
    };
    let mut stale = tracked("svc-stale", 2, 1);
    stale.stale = true;
    let mut app = Dashboard::default();
    app.update(MonitorSnapshot {
        repositories: vec![
            tracked("other", 1, 1),
            tracked("svc-a", 1, 0),
            tracked("svc-b", 0, 1),
            tracked("svc-both", 2, 3),
            repo("svc-local", Status::default()),
            stale,
        ],
        ..Default::default()
    });
    type_keys(&mut app, "/svc");
    app.key(KeyCode::Enter);
    type_keys(&mut app, "f");
    assert!(screen(&mut app, 34, 8).contains("Diverged"));
    app.key(KeyCode::Esc);
    for (keys, expected) in [
        ("fa", vec!["svc-a", "svc-both"]),
        ("fb", vec!["svc-b", "svc-both"]),
        ("fv", vec!["svc-both"]),
        ("fd", vec![]),
        (
            "fc",
            vec!["svc-a", "svc-b", "svc-both", "svc-local", "svc-stale"],
        ),
    ] {
        type_keys(&mut app, keys);
        let view = screen(&mut app, 100, 24);
        let names = view
            .lines()
            .filter_map(|line| {
                let (left, _) = line.split_once(" → main")?;
                left.trim_start_matches(['│', '›', ' '])
                    .split_whitespace()
                    .next()
            })
            .collect::<Vec<_>>();
        assert_eq!(names, expected, "{view}");
    }
}

#[test]
fn filtered_navigation_and_refresh_follow_the_visible_repository() {
    let dirty = |name| {
        repo(
            name,
            Status {
                untracked: vec![format!("{name}.rs").into()],
                ..Default::default()
            },
        )
    };
    let mut app = Dashboard::default();
    app.lazygit = true;
    app.update(MonitorSnapshot {
        repositories: vec![
            repo("a", Status::default()),
            dirty("b"),
            repo("c", Status::default()),
            dirty("d"),
        ],
        ..Default::default()
    });
    type_keys(&mut app, "fd");
    let view = screen(&mut app, 100, 24);
    let row = view.lines().position(|l| l.contains("  d →")).unwrap();
    app.mouse(mouse(
        MouseEventKind::Down(MouseButton::Left),
        2,
        row as u16,
    ));
    assert_eq!(app.lazygit_path(), Some(Path::new("/fleet/d")));
    assert!(screen(&mut app, 34, 8).contains("d.rs"));
    app.key(KeyCode::PageUp);
    assert!(screen(&mut app, 34, 8).contains("b.rs"));
    app.key(KeyCode::Down);
    app.update(MonitorSnapshot {
        repositories: vec![dirty("a"), dirty("b"), dirty("d")],
        ..Default::default()
    });
    assert!(screen(&mut app, 100, 24).contains("3 of 3"));
    app.update(MonitorSnapshot {
        repositories: vec![repo("a", Status::default()), repo("d", Status::default())],
        ..Default::default()
    });
    assert!(screen(&mut app, 100, 24).contains("No matching repositories"));
    assert!(app.lazygit_path().is_none());
    app.update(MonitorSnapshot {
        repositories: vec![repo("a", Status::default()), dirty("d")],
        ..Default::default()
    });
    assert!(screen(&mut app, 100, 24).contains("d.rs"));
    type_keys(&mut app, "fd");
    assert!(screen(&mut app, 100, 24).contains("2 of 2"));
}

#[test]
fn recent_filter_distinguishes_local_changes_and_commit_dates_from_rescans() {
    let author_time = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_secs() as i64 - 3600;
    let snapshot = |last_change| {
        let mut local = repo("local", Status::default());
        local.last_change = last_change;
        let mut entry = repo("new", Status::default());
        Arc::get_mut(&mut entry.summary).unwrap().latest_commit = Ok(Some(Commit {
            id: "0123456789".into(),
            subject: "Change".into(),
            author_name: "A".into(),
            author_email: "a@example.org".into(),
            author_time,
        }));
        MonitorSnapshot {
            repositories: vec![local, entry, repo("quiet", Status::default())],
            ..Default::default()
        }
    };
    let mut app = Dashboard::default();
    app.update(snapshot(None));
    type_keys(&mut app, "fr");
    app.update(snapshot(None));
    let view = screen(&mut app, 100, 24);
    assert!(view.contains("› new") && view.contains("1 of 1"), "{view}");
    app.update(snapshot(Some(Instant::now())));
    let view = screen(&mut app, 100, 24);
    assert!(
        view.contains("local →") && view.contains("2 of 2") && !view.contains("quiet"),
        "{view}"
    );
}

#[test]
fn unseen_changes_follow_checkouts_and_reappear_after_another_save() {
    let mut app = Dashboard::default();
    let mut snapshot = MonitorSnapshot {
        repositories: vec![
            repo("api", Status::default()),
            repo(
                "web",
                Status {
                    unstaged: vec!["edit".into()],
                    ..Default::default()
                },
            ),
        ],
        ..Default::default()
    };
    app.update(snapshot.clone());
    assert!(!screen(&mut app, 100, 24).contains("● web"));

    let change = Instant::now();
    snapshot.repositories[0].last_change = Some(change);
    snapshot.repositories[1].last_change = Some(change);
    app.update(snapshot.clone());
    let view = screen(&mut app, 100, 24);
    assert!(view.contains("› api") && view.contains("● web"), "{view}");
    let row = view.lines().position(|l| l.contains("● web")).unwrap();
    app.mouse(mouse(
        MouseEventKind::Down(MouseButton::Left),
        2,
        row as u16,
    ));
    app.key(KeyCode::Up);
    snapshot
        .repositories
        .insert(0, repo("a", Status::default()));
    app.update(snapshot.clone());
    let view = screen(&mut app, 100, 24);
    assert!(view.contains("› api") && !view.contains("● web"), "{view}");

    snapshot.repositories[2].last_change = Some(change + std::time::Duration::from_secs(1));
    app.update(snapshot);
    assert!(screen(&mut app, 100, 24).contains("● web"));
}

#[test]
fn unseen_jumps_wrap_both_ways_and_respect_search_and_collapse() {
    let mut app = Dashboard::default();
    let mut snapshot = MonitorSnapshot {
        repositories: ["svc-a", "other", "svc-b", "svc-c", "svc-d"]
            .map(|name| repo(name, Status::default()))
            .into(),
        ..Default::default()
    };
    app.update(snapshot.clone());
    for i in [1, 2, 4] {
        snapshot.repositories[i].last_change = Some(Instant::now());
    }
    app.update(snapshot.clone());
    type_keys(&mut app, "/svc");
    app.key(KeyCode::Enter);
    type_keys(&mut app, "-N");
    assert!(screen(&mut app, 100, 24).contains("› svc-a"));
    type_keys(&mut app, "+N");
    assert!(screen(&mut app, 100, 24).contains("› svc-d"));
    type_keys(&mut app, "3n");
    assert!(screen(&mut app, 100, 24).contains("› svc-b"));
    type_keys(&mut app, "nN");
    assert!(screen(&mut app, 100, 24).contains("› svc-b"));
    app.key(KeyCode::Esc);
    type_keys(&mut app, "N");
    assert!(screen(&mut app, 100, 24).contains("› other"));
}

#[test]
fn unseen_filter_keeps_the_current_checkout_without_consuming_search_previews() {
    let mut app = Dashboard::default();
    let mut snapshot = MonitorSnapshot {
        repositories: ["api", "backend", "frontend", "old"]
            .map(|name| repo(name, Status::default()))
            .into(),
        ..Default::default()
    };
    app.update(snapshot.clone());
    type_keys(&mut app, "f");
    let menu = screen(&mut app, 34, 8);
    assert!(menu.contains("Unseen changes") && menu.contains("Clear quick filter"));
    type_keys(&mut app, "unN");
    assert!(screen(&mut app, 34, 8).contains("No matching repositories"));
    for entry in &mut snapshot.repositories[1..] {
        entry.last_change = Some(Instant::now());
    }
    snapshot.repositories[3].stale = true;
    app.update(snapshot.clone());
    app.update(snapshot.clone());
    let view = screen(&mut app, 100, 24);
    assert!(
        view.contains("› backend") && view.contains("● frontend"),
        "{view}"
    );
    assert!(view.contains("1 of 2"), "{view}");

    type_keys(&mut app, "/front");
    app.update(snapshot.clone());
    assert!(screen(&mut app, 100, 24).contains("›●frontend"));
    app.key(KeyCode::Esc);
    let view = screen(&mut app, 100, 24);
    assert!(
        view.contains("› backend") && view.contains("● frontend"),
        "{view}"
    );
    type_keys(&mut app, "n");
    let view = screen(&mut app, 100, 24);
    assert!(
        view.contains("› frontend") && view.contains("1 of 1"),
        "{view}"
    );
    app.update(snapshot);
    assert!(screen(&mut app, 34, 8).contains("› frontend"));
    type_keys(&mut app, "fcfu");
    assert!(screen(&mut app, 100, 24).contains("No matching repositories"));
}

#[test]
fn activity_fades_without_overwriting_selection_or_git_status() {
    use std::time::Duration;

    let mut entry = repo(
        "api",
        Status {
            unstaged: vec!["edit".into()],
            ..Default::default()
        },
    );
    Arc::get_mut(&mut entry.summary).unwrap().upstream = Ok(Some(Upstream {
        reference: "refs/remotes/origin/main".into(),
        ahead: 1,
        behind: 2,
    }));
    let start = Instant::now();
    entry.last_change = Some(start);
    let mut terminal = Terminal::new(TestBackend::new(32, 1)).unwrap();
    for (seconds, text, colour) in [
        (0, "now", Color::LightCyan),
        (2, "now", Color::Cyan),
        (5, "5s", Color::White),
        (59, "59s", Color::White),
        (60, "1m", Color::White),
        (3600, "1h", Color::White),
        (DAY - 1, "23h", Color::White),
    ] {
        let age = activity_age(&entry, start + Duration::from_secs(seconds)).unwrap();
        assert_eq!(activity_label(age).content, text);
        terminal
            .draw(|frame| {
                draw_repository(frame, frame.area(), &entry, true, false, Some(age));
            })
            .unwrap();
        let buffer = terminal.backend().buffer();
        assert_eq!(buffer[(2, 0)].fg, colour);
        assert_eq!(buffer[(0, 0)].symbol(), "›");
        assert_eq!(buffer[(31, 0)].fg, Color::Yellow);
    }
    assert_eq!(activity_age(&entry, start + Duration::from_secs(DAY)), None);
    entry.stale = true;
    assert_eq!(activity_age(&entry, start), None);
}

#[test]
fn activity_stays_on_its_repository_in_compact_and_filtered_views() {
    let mut app = Dashboard::default();
    let mut active = repo("web", Status::default());
    active.last_change = Some(Instant::now());
    app.update(MonitorSnapshot {
        repositories: vec![repo("api", Status::default()), active],
        ..Default::default()
    });
    let wide = screen(&mut app, 100, 24);
    assert!(
        wide.lines()
            .any(|row| row.contains("web → main") && row.contains("● now│")),
        "{wide}"
    );
    assert!(wide.contains("› api") && wide.contains("1 of 2"), "{wide}");
    type_keys(&mut app, "/web");
    app.key(KeyCode::Enter);
    let small = screen(&mut app, 34, 8);
    assert!(
        small
            .lines()
            .any(|row| row.contains("› web → main") && row.ends_with("● now│")),
        "{small}"
    );
}

#[test]
fn clicking_a_scrolled_row_accounts_for_warnings_and_keeps_it_under_the_pointer() {
    let mut app = Dashboard::default();
    app.update(MonitorSnapshot {
        repositories: (0..8)
            .map(|i| repo(&format!("project-{i}"), Status::default()))
            .collect(),
        watcher_error: Some("watch unavailable".into()),
        ..Default::default()
    });
    app.move_by(3);
    let view = screen(&mut app, 60, 22);
    let row = view
        .lines()
        .position(|line| line.contains("project-4"))
        .unwrap();
    let click = mouse(MouseEventKind::Down(MouseButton::Left), 58, row as u16);
    app.mouse(click);
    let view = screen(&mut app, 60, 22);
    assert!(view.lines().nth(row).unwrap().contains("› project-4"));
    assert!(view.contains("/fleet/project-4"));

    // After shrinking to a single row, only that row can select a repository.
    let view = screen(&mut app, 34, 8);
    assert!(view.contains("› project-4"));
    app.mouse(mouse(MouseEventKind::ScrollDown, 1, 2));
    assert!(screen(&mut app, 34, 8).contains("› project-5"));
}

#[test]
fn collapsed_panes_lock_selection_and_hide_tabs_until_expanded() {
    let mut app = Dashboard::default();
    app.update(MonitorSnapshot {
        repositories: vec![
            repo("api", Status::default()),
            with_stash(repo("web", Status::default())),
        ],
        ..Default::default()
    });
    app.key(KeyCode::Down);
    app.key(KeyCode::Char('-'));
    app.key(KeyCode::Up);
    app.key(KeyCode::PageUp);
    app.key(KeyCode::Char('3'));
    app.key(KeyCode::Char(']'));
    app.key(KeyCode::Char('-'));
    for (width, height) in [(100, 24), (34, 8)] {
        let view = screen(&mut app, width, height);
        assert!(view.contains("› web"));
        for title in ["[1]─Repositories", "[3]─Log"] {
            assert!(
                view.lines()
                    .any(|line| line.contains(title) && line.ends_with("[+]╮"))
            );
        }
        assert!(!view.contains("api") && !view.contains("Stash") && !view.contains("README"));
        assert!(view.contains("No commits yet"));
        app.mouse(mouse(MouseEventKind::ScrollUp, 3, app.mouse_areas.rows.y));
        app.key(KeyCode::Char('['));
        assert_eq!(screen(&mut app, width, height), view);
    }
    app.key(KeyCode::Char('+'));
    assert_eq!(tab_color(&mut app, 12), Color::Green);
    let column = app.mouse_areas.repositories.right() - 2;
    app.mouse(mouse(MouseEventKind::Down(MouseButton::Left), column, 0));
    app.key(KeyCode::Up);
    assert!(screen(&mut app, 100, 24).contains("› api"));
}

#[test]
fn wheel_and_page_keys_scroll_repository_rows() {
    let mut app = Dashboard::default();
    app.update(MonitorSnapshot {
        repositories: (0..20)
            .map(|i| repo(&format!("project-{i}"), Status::default()))
            .collect(),
        ..Default::default()
    });
    let view = screen(&mut app, 100, 17);
    let rows = view.lines().filter(|line| line.contains("→ main")).count();
    assert!(rows > 1);
    assert!(view.contains("1 of 20─╯"));
    assert!(view.lines().nth(1).unwrap().contains("●▐"));
    app.mouse(mouse(MouseEventKind::ScrollDown, 2, 1));
    let view = screen(&mut app, 100, 17);
    assert!(view.contains("2 of 20─╯"));
    assert!(view.lines().nth(1).unwrap().contains("●│"));
    assert!(view.lines().nth(2).unwrap().contains("●▐"));
    assert!(view.lines().nth(1).unwrap().contains("› project-1 "));
    app.key(KeyCode::PageDown);
    let view = screen(&mut app, 100, 17);
    let next = format!("› project-{} ", rows + 1);
    assert!(view.lines().nth(1).unwrap().contains(&next), "{view}");
    app.key(KeyCode::PageUp);
    assert!(screen(&mut app, 100, 17).contains("› project-1 "));
    let compact = screen(&mut app, 34, 8);
    assert!(compact.lines().next().unwrap().ends_with("2 of 20─[-]╮"));
    assert!(!compact.contains('▐'));
    let expanded = screen(&mut app, 100, 40);
    assert!(expanded.contains("2 of 20─╯"));
    assert!(!expanded.contains('▐'));
}

#[test]
fn clicking_between_dirty_and_clean_repositories_keeps_the_sidebar_under_the_pointer() {
    let mut app = Dashboard::default();
    app.update(MonitorSnapshot {
        repositories: vec![
            repo(
                "api",
                Status {
                    unstaged: (0..10).map(|i| format!("file-{i}").into()).collect(),
                    ..Default::default()
                },
            ),
            repo("web", Status::default()),
        ],
        ..Default::default()
    });
    let view = screen(&mut app, 112, 27);
    let row = view
        .lines()
        .position(|line| line.contains("  web "))
        .unwrap();
    app.mouse(mouse(
        MouseEventKind::Down(MouseButton::Left),
        4,
        row as u16,
    ));
    let view = screen(&mut app, 112, 27);
    assert!(view.lines().nth(row).unwrap().contains("› web"), "{view}");
    assert!(
        view.contains("Working tree clean") && !view.contains("file-0"),
        "{view}"
    );
}

#[test]
fn wheel_scrolls_only_the_target_pane_and_selection_resets_file_scroll() {
    let mut app = Dashboard::default();
    let status = Status {
        untracked: vec!["first".into(), "last".into()],
        ..Default::default()
    };
    app.update(MonitorSnapshot {
        repositories: vec![repo("api", status), repo("web", Status::default())],
        ..Default::default()
    });
    let view = screen(&mut app, 34, 8);
    assert!(view.contains("first"));
    app.mouse(mouse(MouseEventKind::ScrollDown, 1, 3));
    let view = screen(&mut app, 34, 8);
    assert!(view.contains("› api") && view.contains("last"));
    app.mouse(mouse(MouseEventKind::ScrollUp, 1, 3));
    assert!(screen(&mut app, 34, 8).contains("first"));

    app.mouse(mouse(MouseEventKind::ScrollDown, 1, 3));
    app.mouse(mouse(MouseEventKind::ScrollDown, 1, 1));
    assert!(screen(&mut app, 34, 8).contains("› web"));
    app.mouse(mouse(MouseEventKind::ScrollUp, 1, 1));
    let view = screen(&mut app, 34, 8);
    assert!(view.contains("› api") && view.contains("first"));
}

#[test]
fn file_scrollbar_tracks_file_rows_without_covering_metadata_or_the_last_file() {
    let mut app = Dashboard::default();
    let status = Status {
        untracked: (0..12).map(|i| format!("file-{i}").into()).collect(),
        ..Default::default()
    };
    app.update(MonitorSnapshot {
        repositories: vec![repo("api", status)],
        ..Default::default()
    });
    let view = screen(&mut app, 60, 22);
    assert!(view.contains("1 of 12─╯"));
    assert!(
        view.lines()
            .find(|l| l.contains("file-0"))
            .unwrap()
            .ends_with('▐')
    );
    assert!(
        view.lines()
            .find(|l| l.contains("12 untracked"))
            .unwrap()
            .ends_with('│')
    );
    app.key(KeyCode::Char('2'));
    for _ in 1..12 {
        app.key(KeyCode::Down);
    }
    let view = screen(&mut app, 60, 22);
    assert!(view.contains("12 of 12─╯"));
    let last = view
        .lines()
        .find(|l| l.contains("› untracked  file-11"))
        .unwrap();
    assert!(last.ends_with('▐'));
}

#[test]
fn non_row_clicks_and_hidden_rows_cannot_change_selection() {
    let mut app = Dashboard::default();
    app.update(MonitorSnapshot {
        repositories: vec![
            repo("api", Status::default()),
            repo("web", Status::default()),
        ],
        ..Default::default()
    });
    let view = screen(&mut app, 40, 10);
    let left = MouseEventKind::Down(MouseButton::Left);
    app.mouse(mouse(left, 3, 3));
    assert!(app.active_list == ListPane::Files);
    for row in [0, 9] {
        app.mouse(mouse(left, 3, row));
        app.mouse(mouse(MouseEventKind::ScrollDown, 3, row));
    }
    app.mouse(mouse(MouseEventKind::Down(MouseButton::Right), 3, 2));
    app.mouse(mouse(MouseEventKind::Up(MouseButton::Left), 3, 2));
    app.mouse(mouse(left, 40, 2));
    assert_eq!(screen(&mut app, 40, 10), view);
    assert!(screen(&mut app, 30, 10).contains("Need 34x8"));
    app.mouse(mouse(left, 3, 2));
    assert!(screen(&mut app, 40, 10).contains("› api"));
    app.update(MonitorSnapshot::default());
    assert!(screen(&mut app, 40, 10).contains("No repositories found"));
    assert!(!app.mouse(mouse(left, 3, 3)));
}

#[test]
fn repository_rows_show_coloured_status_indicators() {
    let mut app = Dashboard::default();
    let mut stale = repo("old", Status::default());
    stale.stale = true;
    let dirty = Status {
        untracked: vec!["new.txt".into()],
        ..Default::default()
    };
    app.update(MonitorSnapshot {
        repositories: vec![repo("api", Status::default()), repo("web", dirty), stale],
        ..Default::default()
    });
    let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
    terminal.draw(|f| app.draw(f, false)).unwrap();
    let rows = app.mouse_areas.rows;
    for (y, (symbol, colour)) in (rows.y..).zip([
        ("●", Color::Green),
        ("*", Color::Yellow),
        ("-", Color::Gray),
    ]) {
        let cell = &terminal.backend().buffer()[(rows.right() - 1, y)];
        assert_eq!((cell.symbol(), cell.fg), (symbol, colour));
    }
}

#[test]
fn stale_data_is_not_presented_as_clean() {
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
    app.move_by(1);
    let view = screen(&mut app, 60, 12);
    assert!(view.contains("Incomplete scan: unreadable directory"));
    assert!(view.contains("› api"));
    assert!(view.contains("Stale: status failed"));
    assert!(!view.contains("old.txt"));
}

#[test]
fn refresh_keeps_repository_order_and_selection_when_status_changes() {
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
    app.update(MonitorSnapshot {
        repositories: vec![api.clone(), repo("web", Status::default())],
        ..Default::default()
    });
    app.move_by(1);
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
    assert!(
        view.find("  api → main").unwrap() < view.find("› web → main").unwrap(),
        "{view}"
    );
    assert!(view.contains("↑3 ↓2 ●│"), "{view}");
    assert!(!view.contains("Fix parser"), "{view}");
    for text in ["1 staged  1 unstaged  1 untracked", "test.rs"] {
        assert!(view.contains(text), "{view}");
    }
    assert_eq!(view.matches("app.rs").count(), 2);
    app.move_by(-1);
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
    let files = view.lines().find(|row| row.contains("[2]─Files")).unwrap();
    assert!(!files.contains("payment"), "{view}");
    assert!(view.contains("checkout/payment"), "{view}");
    assert!(view.lines().any(|line| {
        line.trim_end_matches('│')
            .trim_end()
            .ends_with("0 untracked")
    }));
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

#[test]
fn tab_cycles_through_all_three_panes_at_minimum_size() {
    let mut app = Dashboard::default();
    assert!(!app.key(KeyCode::Tab));
    app.update(MonitorSnapshot {
        repositories: vec![
            repo(
                "api",
                Status {
                    untracked: vec!["first".into(), "last".into()],
                    ..Default::default()
                },
            ),
            repo("web", Status::default()),
        ],
        ..Default::default()
    });
    app.key(KeyCode::Tab);
    app.key(KeyCode::Down);
    assert!(screen(&mut app, 34, 8).contains("› untracked  last"));
    app.key(KeyCode::Tab);
    app.key(KeyCode::Char(']'));
    assert!(app.active_list == ListPane::History);
    assert!(screen(&mut app, 34, 8).contains("No commits yet"));
    app.key(KeyCode::Tab);
    app.key(KeyCode::Down);
    assert!(screen(&mut app, 34, 8).contains("› web"));
}

fn with_stash(mut entry: MonitoredRepository) -> MonitoredRepository {
    Arc::get_mut(&mut entry.summary).unwrap().stash_count = Ok(1);
    entry
}

fn tab_color(app: &mut Dashboard, offset: u16) -> Color {
    let mut terminal = Terminal::new(TestBackend::new(100, 24)).unwrap();
    terminal.draw(|f| app.draw(f, false)).unwrap();
    let pane = app.mouse_areas.main;
    terminal.backend().buffer()[(pane.x + offset, pane.y)].fg
}

#[test]
fn empty_history_tabs_are_gray_and_ignore_clicks_and_keys() {
    let mut app = Dashboard::default();
    app.update(MonitorSnapshot {
        repositories: vec![repo("api", Status::default())],
        ..Default::default()
    });
    for offset in [12, 20, 29, 41] {
        assert_eq!(tab_color(&mut app, offset), Color::DarkGray);
        let pane = app.mouse_areas.main;
        app.mouse(mouse(
            MouseEventKind::Down(MouseButton::Left),
            pane.x + offset,
            pane.y,
        ));
        assert_eq!(tab_color(&mut app, 6), Color::Green);
    }
    app.key(KeyCode::Char('3'));
    for key in ['[', ']'] {
        app.key(KeyCode::Char(key));
        assert_eq!(tab_color(&mut app, 6), Color::Green);
    }
}

#[test]
fn jump_chooses_the_only_agent_or_keeps_the_selected_pane_across_reordering() {
    let mut app = Dashboard::default();
    let api = repo("api", Status::default());
    let snapshot = || MonitorSnapshot {
        repositories: vec![api.clone()],
        ..Default::default()
    };
    app.update(snapshot());
    type_keys(&mut app, "G");
    assert!(app.pending_focus.is_none());
    assert!(screen(&mut app, 120, 24).contains("No Rex agent"));
    app.agents = crate::rex::Agents::fixture(&api.path, false);
    app.update(snapshot());
    type_keys(&mut app, "G");
    assert_eq!(app.pending_focus.take().unwrap().pid, Some(42));

    app.agents = crate::rex::Agents::pair(&api.path, false);
    app.update(snapshot());
    type_keys(&mut app, "G");
    assert!(app.pending_focus.is_none());
    assert!(screen(&mut app, 120, 24).contains("› ▲ OMP"));
    type_keys(&mut app, "j");
    assert!(screen(&mut app, 120, 24).contains("› ◐ OMP"));
    app.agents = crate::rex::Agents::pair(&api.path, true);
    app.update(snapshot());
    let view = screen(&mut app, 120, 24);
    assert!(view.contains("› ◐ OMP"), "{view}");
    app.key(KeyCode::Enter);
    assert_eq!(app.pending_focus.take().unwrap().pid, Some(43));
    let pane = app.mouse_areas.main;
    app.mouse(mouse(
        MouseEventKind::Down(MouseButton::Left),
        pane.x + 4,
        pane.y + 3,
    ));
    type_keys(&mut app, "G");
    assert_eq!(app.pending_focus.take().unwrap().pid, Some(42));
}

#[test]
fn agents_tab_follows_rex_without_git_changes_and_scrolls_at_minimum_size() {
    let mut app = Dashboard::default();
    let api = repo("api", Status::default());
    let snapshot = || MonitorSnapshot {
        repositories: vec![api.clone()],
        ..Default::default()
    };
    app.update(snapshot());
    app.agents = crate::rex::Agents::fixture(&api.path, false);
    app.update(snapshot());
    type_keys(&mut app, "3[");
    let view = screen(&mut app, 120, 24);
    assert!(view.contains("◐ OMP  Working  main  PID 42"), "{view}");
    type_keys(&mut app, "]");
    let view = screen(&mut app, 34, 8);
    let (row, title) = view
        .lines()
        .enumerate()
        .find(|(_, l)| l.contains("Agents"))
        .unwrap();
    let col = title.split_once("Agents").unwrap().0.chars().count();
    app.mouse(mouse(
        MouseEventKind::Down(MouseButton::Left),
        col as u16,
        row as u16,
    ));
    app.agents = crate::rex::Agents::fixture(&api.path, true);
    app.update(snapshot());
    let view = screen(&mut app, 34, 8);
    assert!(view.contains("▲ OMP  Blocked: permission"), "{view}");
    app.key(KeyCode::PageDown);
    assert!(screen(&mut app, 34, 8).contains("Allow cargo test?"));
    app.agents = Default::default();
    app.update(snapshot());
    assert!(screen(&mut app, 34, 8).contains("No commits yet"));
}

#[test]
fn worktrees_follow_the_checkout_and_show_unwatched_registrations() {
    let mut main = repo("project", Status::default());
    let mut linked = repo("feature", Status::default());
    let tree = |path, branch: Option<&str>| fleet_core::Worktree {
        path,
        branch: branch.map(|b| format!("refs/heads/{b}")),
        head: Some("123456789abcdef".into()),
        bare: false,
        detached: branch.is_none(),
    };
    let group = Arc::new(fleet_watch::WorktreeGroup {
        common_dir: main.path.join(".git"),
        entries: Ok(vec![
            tree(main.path.clone(), Some("main")),
            tree(linked.path.clone(), Some("feature/login")),
            tree("/elsewhere/review".into(), None),
        ]),
    });
    main.worktrees = Some(Arc::clone(&group));
    linked.worktrees = Some(group);
    let mut app = Dashboard::default();
    app.lazygit = true;
    let snapshot = || MonitorSnapshot {
        repositories: vec![main.clone(), linked.clone()],
        ..Default::default()
    };
    app.update(snapshot());
    type_keys(&mut app, "3[");
    let view = screen(&mut app, 120, 24);
    assert!(view.contains("* main  /fleet/project"), "{view}");
    assert!(view.contains("feature/login  /fleet/feature"), "{view}");
    assert!(
        view.contains("detached 12345678 [not watched]  /elsewhere/review"),
        "{view}"
    );
    app.agents = crate::rex::Agents::fixture(Path::new("/fleet/feature"), true);
    app.update(snapshot());
    let view = screen(&mut app, 120, 24);
    assert!(
        view.contains("feature/login  ▲ OMP  /fleet/feature"),
        "{view}"
    );
    assert_eq!(view.matches("▲ OMP").count(), 2, "{view}");
    type_keys(&mut app, "]");
    let view = screen(&mut app, 120, 24);
    assert!(
        view.contains("▲ OMP  Blocked: permission  main  PID 42  /fleet/feature"),
        "{view}"
    );
    type_keys(&mut app, "[A");
    app.agents = Default::default();
    app.update(snapshot());
    assert_eq!(app.lazygit_path(), Some(Path::new("/fleet/feature")));
    assert!(screen(&mut app, 120, 24).contains("* feature/login"));
    type_keys(&mut app, "3]");
    let narrow = screen(&mut app, 34, 8);
    assert!(narrow.contains("No commits yet"), "{narrow}");
    let (row, title) = narrow
        .lines()
        .enumerate()
        .find(|(_, line)| line.contains("Worktrees"))
        .unwrap();
    let column = title.split_once("Worktrees").unwrap().0.chars().count();
    app.mouse(mouse(
        MouseEventKind::Down(MouseButton::Left),
        column as u16,
        row as u16,
    ));
    assert!(screen(&mut app, 34, 8).contains("* feature/login"));
    app.key(KeyCode::PageDown);
    assert!(screen(&mut app, 34, 8).contains("detached 12345678"));
    app.update(MonitorSnapshot {
        repositories: vec![repo("feature", Status::default())],
        ..Default::default()
    });
    assert!(screen(&mut app, 120, 24).contains("No commits yet"));
}

#[test]
fn layout_toggle_preserves_history_focus_and_tab_across_resizes() {
    let mut app = Dashboard::default();
    app.update(MonitorSnapshot {
        repositories: vec![
            with_stash(repo("api", Status::default())),
            repo("web", Status::default()),
        ],
        ..Default::default()
    });
    let toggle = KeyCode::Char('l');
    let wide = screen(&mut app, 80, 15);
    assert!(wide.contains("Log - Stash") && wide.contains("l layout"));
    app.key(KeyCode::Char('3'));
    assert!(app.key(toggle));
    let compact = screen(&mut app, 80, 15);
    assert!(compact.find("[2]─Files").unwrap() < compact.find("Log - Stash").unwrap());
    assert!(compact.contains("l layout"));
    for (left, right) in [('╭', '╮'), ('╰', '╯')] {
        let borders = compact
            .lines()
            .filter(|row| row.starts_with(left) && row.ends_with(right));
        assert_eq!(borders.count(), 3, "{compact}");
    }
    app.key(KeyCode::Char(']'));
    let narrow = screen(&mut app, 79, 15);
    assert!(!narrow.contains("No commits yet") && !narrow.contains("l layout"));
    assert!(!app.key(toggle));
    let compact = screen(&mut app, 100, 24);
    assert!(compact.find("[2]─Files").unwrap() < compact.find("Log - Stash").unwrap());
    assert!(app.key(toggle));
    let split = screen(&mut app, 100, 24);
    let top = split.lines().next().unwrap();
    assert!(top.contains("[1]─Repositories") && top.contains("[2]─Files"));
    assert_eq!(app.mouse_areas.repositories.width, 33);
    assert_eq!(app.mouse_areas.details.width, 66);
    assert_eq!(app.mouse_areas.main.width, 100);
    assert!(app.mouse_areas.main.y > 0);
    assert_eq!(tab_color(&mut app, 12), Color::Green);
    screen(&mut app, 79, 15);
    assert_eq!(tab_color(&mut app, 12), Color::Green);
    assert_eq!(app.mouse_areas.main.width, 100);
    assert!(app.key(toggle));
    let wide = screen(&mut app, 100, 24);
    assert!(wide.lines().next().unwrap().contains("Log - Stash"));
    assert_eq!(tab_color(&mut app, 12), Color::Green);
    let short = screen(&mut app, 80, 14);
    assert!(short.find("[2]─Files").unwrap() < short.find("Log - Stash").unwrap());
}

#[test]
fn clicking_history_labels_selects_tabs_in_each_layout() {
    let mut app = Dashboard::default();
    app.update(MonitorSnapshot {
        repositories: vec![with_stash(repo("api", Status::default()))],
        ..Default::default()
    });
    for _ in 0..3 {
        app.key(KeyCode::Char('1'));
        screen(&mut app, 100, 24);
        let pane = app.mouse_areas.main;
        for (x, y, stash) in [
            (16, 0, true),
            (12, 0, true),
            (10, 0, true),
            (6, 1, true),
            (8, 0, false),
        ] {
            app.mouse(mouse(
                MouseEventKind::Down(MouseButton::Left),
                pane.x + x,
                pane.y + y,
            ));
            assert!(app.active_list == ListPane::History);
            assert_eq!(
                tab_color(&mut app, if stash { 12 } else { 6 }),
                Color::Green
            );
        }
        app.key(KeyCode::Char('l'));
    }
}

#[test]
fn only_the_selected_tab_is_green_and_focus_makes_it_bold() {
    let mut app = Dashboard::default();
    app.update(MonitorSnapshot {
        repositories: vec![with_stash(repo("api", Status::default()))],
        ..Default::default()
    });
    let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
    for (key, active, bold) in [
        (None, "L", false),
        (Some('3'), "L", true),
        (Some(']'), "S", true),
    ] {
        if let Some(key) = key {
            app.key(KeyCode::Char(key));
        }
        terminal.draw(|f| app.draw(f, false)).unwrap();
        let buffer = terminal.backend().buffer();
        let pane = app.mouse_areas.main;
        for (offset, name) in [(6, "L"), (12, "S")] {
            let cell = &buffer[(pane.x + offset, pane.y)];
            assert_eq!(cell.symbol(), name);
            assert_eq!(cell.fg == Color::Green, name == active);
            assert_eq!(
                cell.modifier.contains(Modifier::BOLD),
                bold && name == active
            );
        }
    }
}

#[test]
fn history_tabs_follow_focus_and_leave_files_selected() {
    let mut app = Dashboard::default();
    app.update(MonitorSnapshot {
        repositories: vec![with_stash(repo(
            "api",
            Status {
                untracked: vec!["first".into(), "last".into()],
                ..Default::default()
            },
        ))],
        ..Default::default()
    });
    let view = screen(&mut app, 100, 24);
    assert_eq!(view.matches("Stash").count(), 1);
    assert!(view.lines().next().unwrap().contains("Log - Stash"));
    assert!(!view.contains("No stashes"));
    let left = MouseEventKind::Down(MouseButton::Left);
    app.mouse(mouse(left, 99, 0));
    assert!(app.active_list == ListPane::History);
    app.mouse(mouse(left, 0, app.mouse_areas.repositories.y));
    assert!(app.active_list == ListPane::Repositories);
    app.key(KeyCode::Tab);
    app.key(KeyCode::Char(']'));
    app.key(KeyCode::Tab);
    app.key(KeyCode::Char(']'));
    let view = screen(&mut app, 100, 24);
    assert!(view.contains("› untracked  last"));
    assert_eq!(tab_color(&mut app, 12), Color::Green);
    app.key(KeyCode::Char('['));
    assert_eq!(tab_color(&mut app, 6), Color::Green);
    app.key(KeyCode::Char('['));
    assert_eq!(tab_color(&mut app, 12), Color::Green);
    app.key(KeyCode::Tab);
    assert!(app.active_list == ListPane::Repositories);
    app.key(KeyCode::Char('3'));
    screen(&mut app, 40, 12);
    assert!(app.key(KeyCode::Char('3')));
    app.key(KeyCode::Char('['));
    assert!(screen(&mut app, 40, 12).contains("No commits yet"));
    app.key(KeyCode::Char('2'));
    app.mouse(mouse(left, 1, 9));
    app.key(KeyCode::Char(']'));
    assert_eq!(tab_color(&mut app, 12), Color::Green);
}

#[test]
fn numbered_lists_route_movement_and_keep_their_selection_across_resizes() {
    let mut app = Dashboard::default();
    app.update(MonitorSnapshot {
        repositories: vec![
            repo(
                "api",
                Status {
                    untracked: vec!["first".into(), "last".into()],
                    ..Default::default()
                },
            ),
            repo("web", Status::default()),
        ],
        ..Default::default()
    });
    let view = screen(&mut app, 100, 24);
    assert!(
        view.contains("[1]─Repositories") && view.contains("[2]─Files"),
        "{view}"
    );
    assert!(view.contains("[3]") && app.key(KeyCode::Char('3')));
    app.key(KeyCode::Char('2'));
    app.key(KeyCode::Down);
    let view = screen(&mut app, 34, 8);
    assert!(
        view.contains("[2]─Files") && view.contains("› untracked  last"),
        "{view}"
    );
    app.key(KeyCode::Char('1'));
    app.key(KeyCode::Char('2'));
    let view = screen(&mut app, 100, 24);
    assert!(
        view.contains("› api") && view.contains("› untracked  last"),
        "{view}"
    );
    app.key(KeyCode::Char('k'));
    assert!(screen(&mut app, 34, 8).contains("› untracked  first"));
    app.key(KeyCode::Char('1'));
    app.key(KeyCode::Char('j'));
    assert!(screen(&mut app, 34, 8).contains("› web"));
    app.key(KeyCode::Char('2'));
    app.key(KeyCode::Esc);
    app.key(KeyCode::Up);
    assert!(screen(&mut app, 34, 8).contains("› api"));
}

#[test]
fn readme_tracks_the_working_tree_and_selected_repository() {
    let temp = TempRepo::new("readme");
    let mut project = repo("project", Status::default());
    project.path = temp.0.clone();
    let config = toml::from_str("render_markdown = false\ndifftastic = false").unwrap();
    let mut app = Dashboard::new(config);
    let path = temp.0.join("README.md");
    std::fs::write(&path, "# Project\nSecond line\nLast line").unwrap();
    app.update(MonitorSnapshot {
        repositories: vec![project, repo("other", Status::default())],
        ..Default::default()
    });
    app.key(KeyCode::Char('3'));
    app.key(KeyCode::Char('['));
    screen(&mut app, 34, 8);
    app.log.finish();
    assert!(screen(&mut app, 34, 8).contains("# Project"));
    app.key(KeyCode::Down);
    assert!(screen(&mut app, 34, 8).contains("Second line"));
    app.move_by(1);
    screen(&mut app, 34, 8);
    app.log.finish();
    assert!(screen(&mut app, 34, 8).contains("No commits yet"));
    app.move_by(-1);
    app.key(KeyCode::Char('3'));
    app.key(KeyCode::Char(']'));
    screen(&mut app, 34, 8);
    app.log.finish();
    assert!(screen(&mut app, 34, 8).contains("# Project"));
    std::fs::remove_file(path).unwrap();
    let mut refreshed = repo("project", Status::default());
    refreshed.path = temp.0.clone();
    app.update(MonitorSnapshot {
        repositories: vec![refreshed],
        ..Default::default()
    });
    screen(&mut app, 34, 8);
    app.log.finish();
    assert!(screen(&mut app, 34, 8).contains("No commits yet"));
    assert_eq!(tab_color(&mut app, 20), Color::DarkGray);
}

struct TempRepo(std::path::PathBuf);

impl TempRepo {
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!("fleet-dash-{name}-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let temp = Self(root);
        temp.git(&["init", "-q"]);
        temp
    }

    fn git(&self, args: &[&str]) {
        let result = std::process::Command::new("git")
            .arg("-C")
            .arg(&self.0)
            .args(args)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .output()
            .unwrap();
        assert!(result.status.success(), "{:?}", result.stderr);
    }
}

impl Drop for TempRepo {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn fetch_retries_a_failed_remote_only_after_the_configured_interval() {
    use std::time::{Duration, Instant};

    let local = TempRepo::new("fetch-local");
    local.git(&["config", "user.name", "Test"]);
    local.git(&["config", "user.email", "test@example.com"]);
    local.git(&["commit", "--allow-empty", "-qm", "local"]);
    local.git(&["branch", "-M", "main"]);
    local.git(&["remote", "add", "team", "./missing"]);
    let mut entry = repo("local", Status::default());
    entry.path = std::fs::canonicalize(&local.0).unwrap();
    Arc::get_mut(&mut entry.summary).unwrap().remotes = fleet_core::remotes(&local.0);
    let config = toml::from_str("difftastic = false\nfetch_interval_minutes = 2").unwrap();
    let mut app = Dashboard::new(config);
    app.update(MonitorSnapshot {
        repositories: vec![entry],
        ..Default::default()
    });

    let now = Instant::now();
    let repos = &app.snapshot.repositories;
    let fetch = app.fetch.as_mut().unwrap();
    while !fetch.failed(&repos[0]) {
        assert!(now.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(10));
        fetch.tick(repos, now);
    }
    assert!(screen(&mut app, 100, 24).contains("Fetch failed:"));

    local.git(&["worktree", "add", "-qb", "linked", "linked"]);
    let group = Arc::new(fleet_watch::WorktreeGroup {
        common_dir: local.0.join(".git"),
        entries: fleet_core::worktrees(&local.0),
    });
    let mut linked = app.snapshot.repositories[0].clone();
    linked.path = local.0.join("linked");
    linked.worktrees = Some(group);
    assert!(app.fetch.as_ref().unwrap().failed(&linked));

    let remote = TempRepo::new("fetch-team");
    remote.git(&["config", "user.name", "Test"]);
    remote.git(&["config", "user.email", "test@example.com"]);
    remote.git(&["commit", "--allow-empty", "-qm", "remote"]);
    remote.git(&["branch", "-M", "main"]);
    local.git(&["remote", "set-url", "team", remote.0.to_str().unwrap()]);
    local.git(&["config", "branch.main.remote", "team"]);
    local.git(&["config", "branch.main.merge", "refs/heads/main"]);
    let repos = &app.snapshot.repositories;
    let fetch = app.fetch.as_mut().unwrap();
    fetch.tick(repos, now + Duration::from_secs(119));
    assert!(fetch.failed(&repos[0]));
    let due = now + Duration::from_secs(120);
    fetch.tick(repos, due);
    while !matches!(fleet_core::upstream(&local.0), Ok(Some(up)) if up.behind == 1) {
        assert!(now.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(10));
        fetch.tick(repos, due);
        assert!(!fetch.failed(&repos[0]));
    }
    assert!(!screen(&mut app, 100, 24).contains("Fetch failed:"));
}

#[test]
fn stash_refresh_keeps_rows_visible_until_the_replacement_is_ready() {
    let temp = TempRepo::new("stash");
    temp.git(&["config", "user.name", "Test"]);
    temp.git(&["config", "user.email", "test@example.com"]);
    temp.git(&["commit", "--allow-empty", "-qm", "initial"]);
    let stash = |message: &str| {
        std::fs::write(temp.0.join("file"), message).unwrap();
        temp.git(&["stash", "push", "-uqm", message]);
    };
    let snapshot = |count| {
        let mut entry = repo("api", Status::default());
        entry.path = temp.0.clone();
        Arc::get_mut(&mut entry.summary).unwrap().stash_count = Ok(count);
        MonitorSnapshot {
            repositories: vec![entry],
            ..Default::default()
        }
    };
    stash("original work");
    let mut app = Dashboard::default();
    app.update(snapshot(1));
    app.key(KeyCode::Char('3'));
    app.key(KeyCode::Char(']'));
    assert!(screen(&mut app, 100, 24).contains("Loading stashes"));
    app.log.finish();
    let loaded = screen(&mut app, 100, 24);
    assert!(loaded.contains("original work"), "{loaded}");

    temp.git(&["stash", "drop", "-q"]);
    stash("replacement work");
    app.update(snapshot(1));
    assert_eq!(screen(&mut app, 100, 24), loaded);
    app.log.finish();
    let refreshed = screen(&mut app, 100, 24);
    assert!(refreshed.contains("replacement work"), "{refreshed}");
    assert!(!refreshed.contains("original work"));

    temp.git(&["stash", "drop", "-q"]);
    app.update(snapshot(0));
    assert_eq!(tab_color(&mut app, 6), Color::Green);
    assert_eq!(tab_color(&mut app, 12), Color::DarkGray);
    stash("new work");
    app.update(snapshot(1));
    app.key(KeyCode::Char(']'));
    assert!(screen(&mut app, 100, 24).contains("Loading stashes"));
    app.log.finish();
    assert!(screen(&mut app, 100, 24).contains("new work"));
}

#[test]
fn opens_the_selected_comparison_and_follows_the_file_across_refreshes() {
    use std::fs;

    let temp = TempRepo::new("diff");
    let root = &temp.0;
    fs::write(root.join("edited"), "in index\n").unwrap();
    fs::write(root.join("gone"), "removed\n").unwrap();
    temp.git(&["add", "edited", "gone"]);
    fs::write(root.join("edited"), "on disk\n").unwrap();
    fs::remove_file(root.join("gone")).unwrap();
    fs::write(root.join("new file"), "first\nsecond\nlast\n").unwrap();

    let snapshot = || {
        let mut entry = repo("project", fleet_core::status(root).unwrap());
        entry.path = root.clone();
        MonitorSnapshot {
            repositories: vec![entry],
            ..Default::default()
        }
    };
    let mut app = Dashboard::default();
    app.update(snapshot());
    app.key(KeyCode::Enter);
    app.diff.as_mut().unwrap().finish();
    let view = screen(&mut app, 80, 24);
    let heading = view.lines().next().unwrap();
    assert!(
        heading.contains("[1]─Repositories") && heading.contains("[3]─Diff"),
        "{view}"
    );
    assert!(
        view.contains("› project") && view.contains("unstaged   edited"),
        "{view}"
    );
    assert!(
        view.contains("+in index") && !view.contains("on disk"),
        "{view}"
    );
    assert!(app.key(KeyCode::Char('l')));
    let compact = screen(&mut app, 80, 24);
    assert!(!compact.lines().next().unwrap().contains("[3]─Diff"));
    assert!(compact.contains("[3]─Diff") && compact.contains("+in index"));
    assert!(app.diff.as_ref().unwrap().focused);
    assert!(app.key(KeyCode::Char('l')));
    let split = screen(&mut app, 80, 24);
    assert!(split.lines().next().unwrap().contains("[2]─Files"));
    assert!(split.contains("[3]─Diff") && split.contains("+in index"));
    assert!(app.diff.as_ref().unwrap().focused);
    assert!(app.key(KeyCode::Char('l')));
    let view = screen(&mut app, 80, 24);
    assert!(view.lines().next().unwrap().contains("[3]─Diff"));
    let row = view
        .lines()
        .position(|s| s.contains("unstaged   edited"))
        .unwrap();
    app.mouse(mouse(
        MouseEventKind::Down(MouseButton::Left),
        15,
        row as u16,
    ));
    app.diff.as_mut().unwrap().finish();
    let view = screen(&mut app, 80, 24);
    assert!(
        view.contains("-in index") && view.contains("+on disk"),
        "{view}"
    );

    assert!(app.active_list == ListPane::Files && !app.diff.as_ref().unwrap().focused);
    app.mouse(mouse(MouseEventKind::Down(MouseButton::Left), 79, 0));
    assert!(app.diff.as_ref().unwrap().focused);
    app.key(KeyCode::Char('2'));
    app.key(KeyCode::Up);
    app.diff.as_mut().unwrap().finish();
    let view = screen(&mut app, 80, 24);
    assert!(
        view.contains("+removed") && view.contains("› staged     gone"),
        "{view}"
    );
    app.key(KeyCode::Char('j'));
    app.diff.as_mut().unwrap().finish();
    assert!(screen(&mut app, 80, 24).contains("+on disk"));
    app.key(KeyCode::Char('3'));

    app.key(KeyCode::Char(']'));
    app.diff.as_mut().unwrap().finish();
    let view = screen(&mut app, 80, 24);
    assert!(
        view.contains("-removed") && view.contains("+++ /dev/null"),
        "{view}"
    );
    app.key(KeyCode::Esc);

    app.key(KeyCode::Char(']'));
    app.key(KeyCode::Enter);
    app.diff.as_mut().unwrap().finish();
    let view = screen(&mut app, 34, 8);
    assert!(
        view.contains("› project") && view.contains("diff --git") && !view.contains("+last"),
        "{view}"
    );
    app.mouse(mouse(MouseEventKind::ScrollDown, 1, 6));
    let view = screen(&mut app, 34, 8);
    assert!(
        view.contains("› project") && !view.contains("diff --git"),
        "{view}"
    );
    app.key(KeyCode::Char('1'));
    let view = screen(&mut app, 34, 8);
    for title in ["[1]─Repositories", "[2]─Files", "[3]─Diff"] {
        assert!(view.contains(title), "{view}");
    }
    assert!(!app.key(KeyCode::PageDown));
    app.key(KeyCode::Tab);
    assert!(!app.key(KeyCode::PageDown));
    app.key(KeyCode::Tab);
    app.key(KeyCode::Down);
    assert!(screen(&mut app, 34, 8).contains("index "));
    app.key(KeyCode::Tab);
    assert!(!app.key(KeyCode::PageDown));
    app.key(KeyCode::Char('3'));
    assert!(!screen(&mut app, 34, 8).contains("diff --git"));
    for _ in 0..10 {
        app.key(KeyCode::PageDown);
    }
    assert!(screen(&mut app, 34, 8).contains("+last"));

    fs::write(root.join("another"), "unrelated\n").unwrap();
    fs::write(root.join("new file"), "refreshed\n").unwrap();
    app.update(snapshot());
    app.diff.as_mut().unwrap().finish();
    let view = screen(&mut app, 80, 24);
    assert!(
        view.contains("+refreshed") && !view.contains("unrelated"),
        "{view}"
    );
    fs::remove_file(root.join("new file")).unwrap();
    app.update(snapshot());
    let view = screen(&mut app, 80, 16);
    assert!(
        view.contains("› project") && view.contains("─Log - Stash") && !view.contains("─Diff"),
        "{view}"
    );
}
