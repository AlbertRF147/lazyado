use std::sync::Arc;
use std::time::{Duration, Instant};

use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::app::{Action, App, Modal, Opts, Screen};
use super::state::*;
use super::view;
use crate::backend::Backend;
use crate::demo::DemoBackend;

fn app(pr: Option<u64>) -> App {
    let opts = Opts {
        org: Some("contoso".into()),
        project: Some("Platform".into()),
        repo: Some("web-app".into()),
        pr,
        demo: true,
        ..Default::default()
    };
    App::new(Arc::new(DemoBackend::new()), opts)
}

fn key(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
}

fn code(c: KeyCode) -> KeyEvent {
    KeyEvent::new(c, KeyModifiers::NONE)
}

fn press(app: &mut App, keys: &str) {
    for c in keys.chars() {
        app.on_key(key(c));
    }
}

fn wait(app: &mut App, what: impl Fn(&App) -> bool) {
    let end = Instant::now() + Duration::from_secs(5);
    while !what(app) {
        assert!(Instant::now() < end, "timed out waiting for background work");
        app.pump();
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn loaded(app: &App) -> bool {
    app.review().is_some_and(|r| {
        r.pr.ready().is_some()
            && r.threads.ready().is_some()
            && r.commits.ready().is_some()
            && r.view().is_some_and(|v| v.data.ready().is_some())
    })
}

fn screen(app: &mut App, w: u16, h: u16) -> String {
    let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
    t.draw(|f| view::draw(f, app)).unwrap();
    t.backend().buffer().content().iter().map(|c| c.symbol()).collect::<Vec<_>>().join("")
}

#[test]
fn lists_and_opens_a_pull_request() {
    let mut a = app(None);
    wait(&mut a, |a| a.select.prs.ready().is_some());
    assert!(screen(&mut a, 120, 30).contains("Add per-user rate limiting"));
    press(&mut a, "/");
    press(&mut a, "avatar");
    a.on_key(code(KeyCode::Enter));
    assert_eq!(a.select.visible().len(), 1);
    a.on_key(code(KeyCode::Enter));
    wait(&mut a, loaded);
    let s = screen(&mut a, 140, 40);
    assert!(s.contains("Guard against missing avatar"), "{s}");
    a.on_key(code(KeyCode::Esc));
    assert!(matches!(a.screen, Screen::Select));
}

#[test]
fn help_matches_the_current_context_and_scrolls_on_small_terminals() {
    let mut a = app(None);
    wait(&mut a, |a| a.select.prs.ready().is_some());
    press(&mut a, "?");
    assert!(matches!(a.modal, Some(Modal::Help { scroll: 0 })));
    let selection_help = screen(&mut a, 100, 20);
    assert!(selection_help.contains("Pull requests"), "{selection_help}");
    assert!(selection_help.contains("a / r"), "{selection_help}");
    let narrow_help = screen(&mut a, 38, 20);
    assert!(narrow_help.contains("move through the list"), "{narrow_help}");
    for w in 1..8 {
        for h in 1..8 {
            screen(&mut a, w, h);
        }
    }
    press(&mut a, "j");
    assert!(matches!(a.modal, Some(Modal::Help { scroll: 1 })));
    a.on_key(code(KeyCode::PageDown));
    assert!(matches!(a.modal, Some(Modal::Help { scroll: 11 })));
    a.on_key(code(KeyCode::Esc));
    assert!(a.modal.is_none());

    let mut a = app(Some(1201));
    wait(&mut a, loaded);
    press(&mut a, "1");
    press(&mut a, "?");
    let files_help = screen(&mut a, 100, 32);
    assert!(files_help.contains("Files"), "{files_help}");
    assert!(files_help.find("fold a folder").unwrap() < files_help.find("Review navigation").unwrap(), "{files_help}");
    assert!(!files_help.contains("Code view"), "{files_help}");
    for _ in 0..100 {
        a.on_key(code(KeyCode::PageDown));
        screen(&mut a, 100, 20);
    }
    let end = screen(&mut a, 100, 20);
    assert!(end.contains("refresh / open in browser / quit"), "{end}");
    a.on_key(code(KeyCode::PageUp));
    assert!(screen(&mut a, 100, 20).contains("Review actions"));
    a.on_key(code(KeyCode::Esc));
    press(&mut a, "0?");
    let diff_help = screen(&mut a, 100, 32);
    assert!(diff_help.contains("Diff"), "{diff_help}");
    assert!(diff_help.contains("side-by-side"), "{diff_help}");
    a.on_key(code(KeyCode::Esc));
    assert!(matches!(a.screen, Screen::Review(_)));
}

#[test]
fn diff_modes_keep_the_cursor_and_fall_back_when_narrow() {
    let mut a = app(Some(1201));
    wait(&mut a, loaded);
    screen(&mut a, 160, 40);
    press(&mut a, "0");
    press(&mut a, "jjj");
    let row = a.review().unwrap().view().unwrap().cursor_row();
    assert_eq!(a.review().unwrap().eff, DiffMode::Side);
    press(&mut a, "s");
    screen(&mut a, 160, 40);
    let r = a.review().unwrap();
    assert_eq!(r.eff, DiffMode::Unified);
    assert_eq!(r.view().unwrap().cursor_row(), row);
    press(&mut a, "s");
    let narrow = screen(&mut a, 90, 30);
    assert_eq!(a.review().unwrap().eff, DiffMode::Unified);
    assert!(narrow.contains("unified"), "{}", narrow.as_bytes().chunks(90).map(|c| String::from_utf8_lossy(c).into_owned()).collect::<Vec<_>>().join("\n"));
    screen(&mut a, 160, 40);
    assert_eq!(a.review().unwrap().eff, DiffMode::Side);
    assert_eq!(a.review().unwrap().view().unwrap().cursor_row(), row);
}

#[test]
fn comment_requires_confirmation_and_shows_the_new_thread() {
    let mut a = app(Some(1201));
    wait(&mut a, loaded);
    screen(&mut a, 160, 40);
    press(&mut a, "0");
    let before = a.review().unwrap().threads.ready().unwrap().len();
    press(&mut a, "c");
    assert!(matches!(a.modal, Some(Modal::Input { .. })));
    press(&mut a, "Looks odd");
    a.on_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
    assert!(matches!(a.modal, Some(Modal::Confirm { action: Action::Comment { .. }, .. })));
    assert_eq!(a.review().unwrap().threads.ready().unwrap().len(), before, "nothing posted before confirming");
    press(&mut a, "y");
    wait(&mut a, |a| a.review().is_some_and(|r| r.threads.ready().is_some_and(|t| t.len() == before + 1)));
}

#[test]
fn vote_is_confirmed_and_blocked_when_the_revision_is_stale() {
    let mut a = app(Some(1201));
    wait(&mut a, loaded);
    press(&mut a, "v");
    assert!(matches!(a.modal, Some(Modal::Vote(_))));
    press(&mut a, "k");
    a.on_key(code(KeyCode::Enter));
    assert!(matches!(a.modal, Some(Modal::Confirm { action: Action::Vote(_), .. })));
    press(&mut a, "n");
    assert!(a.modal.is_none());

    // pretend we reviewed an older iteration: the vote must not go through
    if let Screen::Review(r) = &mut a.screen
        && let Load::Ready(rev) = &mut r.rev {
        rev.iteration = 0;
    }
    press(&mut a, "v");
    a.on_key(code(KeyCode::Enter));
    press(&mut a, "y");
    wait(&mut a, |a| a.msg.as_ref().is_some_and(|n| n.text.contains("PR changed")));
    wait(&mut a, loaded);
    assert!(a.review().unwrap().pr.ready().unwrap().reviewers.iter().all(|r| r.vote != crate::model::Vote::Approved || r.identity.name != "You"));
}

#[test]
fn commit_scope_and_search() {
    let mut a = app(Some(1201));
    wait(&mut a, loaded);
    press(&mut a, "2jj");
    a.on_key(code(KeyCode::Enter));
    wait(&mut a, |a| a.review().is_some_and(|r| r.scope.is_some() && r.files().ready().is_some()));
    assert!(screen(&mut a, 160, 40).contains("commit"));
    press(&mut a, "c");
    assert!(a.modal.is_none(), "commenting needs the whole-PR scope");
    a.on_key(code(KeyCode::Esc));
}

#[test]
fn narrow_terminals_unicode_ids_and_extreme_thread_scroll_do_not_panic() {
    let mut a = app(Some(1201));
    wait(&mut a, loaded);
    if let Screen::Review(r) = &mut a.screen
        && let Load::Ready(rev) = &mut r.rev {
        rev.source_commit = "abcdefgé-more".into();
    }
    press(&mut a, "C");
    press(&mut a, "é😀");
    for w in 0..7 {
        for h in 0..7 {
            screen(&mut a, w, h);
        }
    }
    a.on_key(code(KeyCode::Esc));
    let id = a.review().unwrap().threads.ready().unwrap()[0].id;
    a.modal = Some(Modal::Thread { ids: vec![id], idx: 0, scroll: u16::MAX });
    press(&mut a, "j");
    screen(&mut a, 1, 1);
    assert!(matches!(a.modal, Some(Modal::Thread { scroll: u16::MAX, .. })));
}

#[test]
fn refresh_preserves_commit_identity_and_warns_about_changed_revisions() {
    let mut a = app(Some(1201));
    wait(&mut a, loaded);
    let id = {
        let Screen::Review(r) = &mut a.screen else { unreachable!() };
        let Load::Ready(cs) = &mut r.commits else { unreachable!() };
        cs.reverse();
        r.set_scope(Some(0));
        r.scope_commit().unwrap().id.clone()
    };
    press(&mut a, "R");
    wait(&mut a, loaded);
    assert_eq!(a.review().unwrap().scope_commit().unwrap().id, id);
    if let Screen::Review(r) = &mut a.screen
        && let Load::Ready(rev) = &mut r.rev {
        rev.iteration = 0;
    }
    press(&mut a, "R");
    wait(&mut a, |a| a.msg.as_ref().is_some_and(|m| m.text.contains("PR changed")));
    wait(&mut a, loaded);
}

#[test]
fn stale_worker_results_are_ignored_after_refresh() {
    let mut a = app(Some(1201));
    wait(&mut a, loaded);
    let epoch = a.sp.epoch;
    let r = a.review().unwrap();
    let key = r.key_for(&r.current_file().unwrap());
    press(&mut a, "R");
    wait(&mut a, loaded);
    a.sp.tx.send(Msg { epoch, ev: Ev::Diff(key, false, Ok(DiffData::Binary)), finishes_action: false }).unwrap();
    a.sp.tx.send(Msg { epoch, ev: Ev::Failed("stale failure".into()), finishes_action: false }).unwrap();
    a.pump();
    assert!(a.review().unwrap().diff().is_some());
    assert!(a.msg.as_ref().is_none_or(|m| m.text != "stale failure"));
}

#[test]
fn mutation_is_serialized_and_refresh_cannot_hide_its_result() {
    let mut a = app(Some(1201));
    wait(&mut a, loaded);
    press(&mut a, "C");
    press(&mut a, "serialized");
    a.on_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
    press(&mut a, "y");
    assert!(a.busy);
    let epoch = a.sp.epoch;
    press(&mut a, "RCy");
    assert_eq!(a.sp.epoch, epoch);
    assert!(a.modal.is_none());
    wait(&mut a, |a| {
        !a.busy && a.review().unwrap().threads.ready().unwrap().iter()
            .flat_map(|t| &t.comments).any(|c| c.content == "serialized")
    });
    let matches = a.review().unwrap().threads.ready().unwrap().iter()
        .flat_map(|t| &t.comments).filter(|c| c.content == "serialized").count();
    assert_eq!(matches, 1);
}

#[test]
fn content_search_includes_unchanged_lines_and_jumps_to_the_correct_side() {
    let mut a = app(Some(1201));
    wait(&mut a, loaded);
    let (path, number, text) = {
        let r = a.review().unwrap();
        let rev = r.rev.ready().unwrap();
        r.files.ready().unwrap().iter().find_map(|file| {
            let crate::model::Blob::Text(old) = a.sp.backend.file_content(&a.sp.repo,
                file.old_path.as_ref().unwrap_or(&file.path), &rev.base_commit).unwrap() else { return None };
            let crate::model::Blob::Text(new) = a.sp.backend.file_content(&a.sp.repo,
                &file.path, &rev.source_commit).unwrap() else { return None };
            let diff = crate::diff::FileDiff::compute(&old, &new, 3);
            new.lines().enumerate().find(|(i, line)| !line.trim().is_empty()
                && diff.row_for(crate::model::Side::Right, *i as u32 + 1).is_none())
                .map(|(i, text)| (file.path.clone(), i as u32 + 1, text.trim().to_string()))
        }).expect("fixture has unchanged lines outside diff hunks")
    };
    assert!(!text.is_empty());
    press(&mut a, "S");
    press(&mut a, &text);
    a.on_key(code(KeyCode::Enter));
    wait(&mut a, |a| matches!(a.modal, Some(Modal::Matches { .. })));
    let Some(Modal::Matches { hits, sel, .. }) = &mut a.modal else { unreachable!() };
    *sel = hits.iter().position(|h| matches!(&h.target,
        ContentTarget::File(anchor) if anchor.path == path && anchor.line == number && anchor.side == crate::model::Side::Right
    )).unwrap();
    a.on_key(code(KeyCode::Enter));
    wait(&mut a, |a| loaded(a) && a.review().unwrap().jump.is_none());
    let r = a.review().unwrap();
    let line = r.cursor_line().unwrap();
    assert_eq!((r.current_file().unwrap().path, line.number, line.side), (path, number, crate::model::Side::Right));
    assert!(r.full_files.contains(&r.key_for(&r.current_file().unwrap())));
}

#[test]
fn old_side_comments_and_thread_jumps_survive_unified_conversion() {
    let mut a = app(Some(1201));
    wait(&mut a, loaded);
    {
        let Screen::Review(r) = &mut a.screen else { unreachable!() };
        let diff = crate::diff::FileDiff::compute("old\n", "new\n", 3);
        let key = r.key_for(&r.current_file().unwrap());
        r.diff_loaded(key.clone(), Load::Ready(DiffData::text(diff)));
        r.focus = Panel::Diff;
        r.sync_mode(120);
        r.view_mut().unwrap().set_row(1);
        r.preferred_side = crate::model::Side::Left;
        r.sync_mode(70);
        assert_eq!(r.cursor_line().unwrap().side, crate::model::Side::Left);
        r.jump = Some((key, crate::model::Side::Right, 1));
        r.apply_jump();
        assert_eq!(r.cursor_line().unwrap().side, crate::model::Side::Right);
    }
    screen(&mut a, 160, 40);
    press(&mut a, "Hc");
    assert!(matches!(&a.modal, Some(Modal::Input {
        kind: super::app::InputKind::Comment(Some((anchor, _))), ..
    }) if anchor.side == crate::model::Side::Left));
}

#[test]
fn editor_launch_requires_a_separate_trust_confirmation() {
    let mut a = app(Some(1201));
    wait(&mut a, loaded);
    press(&mut a, "e");
    assert!(matches!(&a.modal, Some(Modal::Confirm { action: Action::Navigate { .. }, text })
        if text.contains("execute project code")));
    press(&mut a, "n");
    assert!(!a.busy);
    assert!(a.editor.is_none());
    press(&mut a, "i");
    assert!(screen(&mut a, 160, 40).contains("Adds a rate limiter"));
}

#[test]
fn background_failures_do_not_unlock_a_pending_action() {
    let mut a = app(Some(1201));
    wait(&mut a, loaded);
    a.busy = true;
    a.sp.tx.send(Msg { epoch: a.sp.epoch, ev: Ev::Failed("background load failed".into()), finishes_action: false }).unwrap();
    a.pump();
    assert!(a.busy);
    a.sp.tx.send(Msg { epoch: a.sp.epoch, ev: Ev::Failed("action failed".into()), finishes_action: true }).unwrap();
    a.pump();
    assert!(!a.busy);
}

#[test]
fn header_replaces_the_info_panel() {
    let mut a = app(Some(1201));
    wait(&mut a, loaded);
    let s = screen(&mut a, 160, 40);
    assert!(!s.contains(" Info "), "{s}");
    assert!(s.contains("checks"), "{s}");
    assert!(s.contains("→"), "{s}");
}

#[test]
fn files_are_a_tree_with_the_full_path_of_the_selection() {
    let mut a = app(Some(1201));
    wait(&mut a, loaded);
    let s = screen(&mut a, 160, 40);
    assert!(s.contains("▾ "), "{s}");
    let path = a.review().unwrap().current_file().unwrap().path;
    assert!(s.contains(&path), "selection path {path} missing:\n{s}");
}

#[test]
fn comments_panel_shows_the_conversation_and_inline_blocks() {
    let mut a = app(Some(1201));
    wait(&mut a, loaded);
    press(&mut a, "3");
    a.on_key(code(KeyCode::Enter));
    a.on_key(code(KeyCode::Esc));
    wait(&mut a, loaded);
    let s = screen(&mut a, 160, 50);
    assert!(s.contains("Comments ("), "{s}");
    assert!(s.contains("Good catch, I'll switch"), "{s}");
    assert!(s.contains("┃"), "inline block missing:\n{s}");
}

#[test]
fn h_and_l_cycle_side_panels_and_zero_focuses_the_diff() {
    let mut a = app(Some(1201));
    wait(&mut a, loaded);
    let focus = |a: &App| a.review().unwrap().focus;
    for expected in [Panel::Commits, Panel::Threads, Panel::Files] {
        press(&mut a, "l");
        assert_eq!(focus(&a), expected);
    }
    press(&mut a, "h");
    assert_eq!(focus(&a), Panel::Threads);
    press(&mut a, "0");
    assert_eq!(focus(&a), Panel::Diff);
    press(&mut a, "h");
    assert_eq!(focus(&a), Panel::Threads);
}

#[test]
fn folders_fold_and_backtick_switches_to_a_flat_list() {
    let mut a = app(Some(1201));
    wait(&mut a, loaded);
    let rows = |a: &App| a.review().unwrap().file_rows().len();
    let all = rows(&a);
    press(&mut a, "gg");
    a.on_key(code(KeyCode::Enter));
    assert!(rows(&a) < all, "folder did not fold");
    press(&mut a, "`");
    let r = a.review().unwrap();
    assert_eq!(rows(&a), r.file_list().unwrap().len());
}

#[test]
fn code_view_opens_and_go_to_definition_works_without_a_clone() {
    let mut a = app(Some(1201));
    wait(&mut a, loaded);
    press(&mut a, "f");
    wait(&mut a, |a| a.review().is_some_and(|r| r.code.is_some()));
    let s = screen(&mut a, 160, 40);
    assert!(s.contains("0 Code"), "{s}");
    for _ in 0..2 {
        press(&mut a, "gd");
        assert!(!matches!(a.modal, Some(Modal::Confirm { .. })), "reading symbols needs no trust");
        a.modal = None;
    }
    a.on_key(code(KeyCode::Esc));
    assert!(a.review().unwrap().code.is_none());
    assert_eq!(a.review().unwrap().focus, Panel::Diff);
}

#[test]
fn comments_toggle_and_panel_focus() {
    let mut a = app(Some(1201));
    wait(&mut a, loaded);
    press(&mut a, "3");
    screen(&mut a, 160, 50);
    press(&mut a, "4");
    assert_eq!(a.review().unwrap().focus, Panel::Comments);
    press(&mut a, "t");
    assert!(!screen(&mut a, 160, 50).contains("┃"));
    press(&mut a, "h");
    assert_eq!(a.review().unwrap().focus, Panel::Threads);
}

#[test]
fn commenting_and_polling_keep_the_view_where_it_was() {
    let backend = Arc::new(DemoBackend::new());
    let opts = Opts {
        org: Some("contoso".into()),
        project: Some("Platform".into()),
        repo: Some("web-app".into()),
        pr: Some(1201),
        demo: true,
        poll: Some(Duration::from_millis(1)),
        ..Default::default()
    };
    let mut a = App::new(backend.clone(), opts);
    wait(&mut a, loaded);
    screen(&mut a, 160, 40);
    press(&mut a, "Jljjj");
    let at = |a: &App| {
        let r = a.review().unwrap();
        (r.focus, r.file_cur, r.view().unwrap().cursor)
    };
    press(&mut a, "0jjj");
    wait(&mut a, loaded);
    let before = at(&a);
    let threads = |a: &App| a.review().unwrap().threads.ready().unwrap().len();
    let count = threads(&a);

    press(&mut a, "cLooks odd");
    a.on_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
    press(&mut a, "y");
    wait(&mut a, |a| threads(a) == count + 1);
    assert_eq!(at(&a), before);
    assert!(a.review().unwrap().view().unwrap().data.ready().is_some());

    // someone else comments
    let r = a.review().unwrap();
    let (id, rev, repo) = (r.id, r.rev.ready().unwrap().clone(), a.sp.repo.clone());
    backend.create_thread(&repo, id, "from a colleague", None, &rev).unwrap();
    let end = Instant::now() + Duration::from_secs(5);
    while threads(&a) != count + 2 {
        assert!(Instant::now() < end, "poll did not pick up the comment");
        a.tick();
        a.pump();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(at(&a), before);
}

#[test]
fn full_screen_shows_only_the_file_and_steps_between_files() {
    let mut a = app(Some(1201));
    wait(&mut a, loaded);
    assert!(screen(&mut a, 140, 40).contains("1 Files"));
    press(&mut a, "z");
    let s = screen(&mut a, 140, 40);
    assert!(!s.contains("1 Files") && !s.contains("2 Commits") && s.contains("0 Diff"), "{s}");
    let first = a.review().unwrap().file_cur;
    press(&mut a, "J");
    assert_ne!(a.review().unwrap().file_cur, first);
    press(&mut a, "K");
    assert_eq!(a.review().unwrap().file_cur, first);
    a.on_key(code(KeyCode::Esc));
    assert!(screen(&mut a, 140, 40).contains("1 Files"));
}

#[test]
fn files_filter_narrows_the_list_and_escape_restores_it() {
    let mut a = app(Some(1201));
    wait(&mut a, loaded);
    screen(&mut a, 140, 40);
    let files = a.review().unwrap().file_list().unwrap().clone();
    let name = files.last().unwrap().path.rsplit('/').next().unwrap().to_string();
    let all = a.review().unwrap().file_rows().len();
    press(&mut a, "/");
    press(&mut a, &name);
    let r = a.review().unwrap();
    assert!(r.current_file().unwrap().path.ends_with(&name), "selection follows the filter");
    assert!(r.file_rows().len() < all);
    a.on_key(code(KeyCode::Enter));
    assert!(screen(&mut a, 140, 40).contains(&format!("/{name}")));
    a.on_key(code(KeyCode::Esc));
    let r = a.review().unwrap();
    assert!(r.filter.is_empty() && r.file_rows().len() == all);
}

#[test]
fn a_narrow_screen_still_shows_the_selected_file_name() {
    let mut a = app(Some(1201));
    wait(&mut a, loaded);
    let s = screen(&mut a, 90, 30);
    let name = a.review().unwrap().current_file().unwrap().path.rsplit('/').next().unwrap().to_string();
    assert!(s.contains(&name), "{s}");
}
