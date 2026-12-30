//! Drives the real board UI headless with egui_kittest: simulated pointer
//! events, real layout and hit testing, no window.

use crate::session;
use crate::{App, board};
use eframe::egui;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use relay_store::Store;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

fn app_with_goals(goals: &[&str]) -> (App, i64) {
    let store = Store::in_memory().unwrap();
    let p = store.add_project("p").unwrap();
    let r = store.add_route(p, "/tmp").unwrap();
    let sid = store.add_session(r, "s", None).unwrap();
    let mut app = App::new(store);
    app.selected = Some(sid);
    for g in goals {
        let _ = app.board(sid).add_goal(g);
    }
    (app, sid)
}

fn harness(app: App) -> Harness<'static, App> {
    let mut h = Harness::builder()
        .with_size(egui::vec2(360.0, 800.0))
        .with_context_setup(crate::theme::install)
        .build_ui_state(
            |ui, app: &mut App| {
                app.drain_events();
                board::show(app, ui);
            },
            app,
        );
    h.run();
    h
}

fn queue(h: &mut Harness<'_, App>, sid: i64) -> Vec<String> {
    h.state_mut()
        .board(sid)
        .goals()
        .iter()
        .map(|g| g.text.clone())
        .collect()
}

/// Presses on a card's text, moves in steps (egui needs movement past its drag
/// threshold), and releases at `to`.
fn drag(h: &mut Harness<'_, App>, from: egui::Pos2, to: egui::Pos2) {
    h.hover_at(from);
    h.run();
    h.drag_at(from);
    h.run();
    for i in 1..=8 {
        h.hover_at(from.lerp(to, i as f32 / 8.0));
        h.run();
    }
    h.drop_at(to);
    h.run();
}

#[test]
fn dragging_the_last_card_to_the_top_reorders_the_queue() {
    let (app, sid) = app_with_goals(&["alpha goal", "beta goal", "gamma goal"]);
    let mut h = harness(app);
    h.run();
    let gamma = h.get_by_label("gamma goal").rect().center();
    let alpha = h.get_by_label("alpha goal").rect();
    drag(&mut h, gamma, egui::pos2(gamma.x, alpha.top() - 2.0));
    assert_eq!(
        queue(&mut h, sid),
        ["gamma goal", "alpha goal", "beta goal"]
    );
    assert_eq!(h.state().board_state.dragging, None);
}

#[test]
fn dragging_down_lands_between_cards() {
    let (app, sid) = app_with_goals(&["alpha goal", "beta goal", "gamma goal"]);
    let mut h = harness(app);
    h.run();
    let alpha = h.get_by_label("alpha goal").rect().center();
    let gamma = h.get_by_label("gamma goal").rect();
    // Just above gamma's middle: between beta and gamma.
    drag(&mut h, alpha, egui::pos2(alpha.x, gamma.center().y - 4.0));
    assert_eq!(
        queue(&mut h, sid),
        ["beta goal", "alpha goal", "gamma goal"]
    );
}

#[test]
fn dropping_in_place_changes_nothing_and_buttons_still_click() {
    let (app, sid) = app_with_goals(&["alpha goal", "beta goal"]);
    let mut h = harness(app);
    h.run();
    let alpha = h.get_by_label("alpha goal").rect().center();
    drag(&mut h, alpha, alpha + egui::vec2(0.0, 6.0));
    assert_eq!(queue(&mut h, sid), ["alpha goal", "beta goal"]);
    // The ↓ button sits on the draggable card and must keep its click.
    h.get_by_label("↓").click();
    h.run();
    assert_eq!(queue(&mut h, sid), ["beta goal", "alpha goal"]);
}

#[test]
fn a_line_written_by_the_hook_becomes_a_card() {
    let (app, sid) = app_with_goals(&[]);
    let inbox = std::env::temp_dir().join(format!("relay-inbox-test-{}", std::process::id()));
    let _ = std::fs::remove_file(&inbox);
    let tx = app.tx.clone();
    let mut h = harness(app);
    let stop = Arc::new(AtomicBool::new(false));
    // Same reader relay starts per session; the uuid has no transcript.
    session::spawn_tailer(
        session::Tail {
            session_id: sid,
            uuid: "no-such-uuid".into(),
            inbox: inbox.clone(),
            pid: 0,
        },
        tx,
        h.ctx.clone(),
        stop.clone(),
    );
    // Exactly what `relay hook` appends for `>> write the README`.
    std::fs::write(&inbox, "write the README\n").unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while queue(&mut h, sid).is_empty() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(50));
        // The stacked goal starts running, and its spinner never settles.
        h.step();
    }
    stop.store(true, Ordering::Relaxed);
    let _ = std::fs::remove_file(&inbox);
    assert_eq!(queue(&mut h, sid), ["write the README"]);
    h.step();
    h.get_by_label("write the README");
    // A goal stacked from Claude's prompt turns auto-pass on by itself.
    assert!(h.state_mut().board(sid).autorun);
}

#[test]
fn the_dragged_card_follows_the_pointer() {
    let (app, _) = app_with_goals(&["alpha goal", "beta goal", "gamma goal"]);
    let mut h = harness(app);
    let start = h.get_by_label("alpha goal").rect().center();
    h.hover_at(start);
    h.run();
    h.drag_at(start);
    h.run();
    for dy in [60.0, 120.0, 180.0] {
        let p = start + egui::vec2(0.0, dy);
        h.hover_at(p);
        h.run();
        let ghost = h.get_by_label("Moving").rect();
        assert!(
            (ghost.center().y - p.y).abs() < 40.0,
            "ghost at {ghost:?}, pointer at {p:?}"
        );
    }
    h.drop_at(start);
    h.run();
    assert!(h.query_by_label("Moving").is_none());
}

#[test]
fn dropping_a_card_on_the_trash_deletes_it_with_undo() {
    let (app, sid) = app_with_goals(&["alpha goal", "beta goal"]);
    let mut h = harness(app);
    let beta = h.get_by_label("beta goal").rect().center();
    // The bin shows only while a card is dragged.
    assert!(h.query_by_label("Drop here to delete").is_none());
    drag(&mut h, beta, egui::pos2(180.0, 762.0));
    assert_eq!(queue(&mut h, sid), ["alpha goal"]);
    assert!(h.state().board_state.undo.is_some());
}

#[test]
fn a_leg_from_claudes_prompt_says_so() {
    let (mut app, sid) = app_with_goals(&["typed in relay"]);
    let _ = app.board(sid).add_goal("typed in claude");
    let id = app.board(sid).goals()[1].id;
    app.board(sid).mark_stacked(id);
    let mut h = harness(app);
    h.run();
    let stacked = "from Claude's prompt · sends as /goal";
    assert_eq!(h.query_all_by_label(stacked).count(), 1);
    assert_eq!(h.query_all_by_label("sends as /goal").count(), 1);
}

#[test]
fn a_card_says_how_it_goes_and_can_switch() {
    let (app, sid) = app_with_goals(&["does it build?", "write the notes"]);
    let mut h = harness(app);
    h.run();
    assert_eq!(h.query_all_by_label("sends as a prompt").count(), 1);
    let id = h.state_mut().board(sid).goals()[1].id;
    crate::board::run_action(h.state_mut(), sid, board::CardAction::AsPrompt(id, true));
    h.run();
    assert_eq!(h.query_all_by_label("sends as a prompt").count(), 2);
    let stored = h.state().store.goals(sid).unwrap();
    assert_eq!(stored[1].as_prompt, Some(true), "the choice is saved");
}

/// Waits for a terminal's program to print `text`.
fn await_screen(h: &Harness<'_, crate::term::Terminal>, text: &str) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !h.state().screen_text().contains(text) {
        assert!(
            std::time::Instant::now() < deadline,
            "no {text:?} in {:?}",
            h.state().screen_text()
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// Renders a drag held over the trash to `target/drag-trash.png`.
#[test]
#[ignore = "renders with wgpu; run by hand"]
fn render_drag_over_trash() {
    let (app, _) = app_with_goals(&["Fix the footer links", "Write the changelog"]);
    let mut h = harness(app);
    let start = h.get_by_label("Write the changelog").rect().center();
    h.hover_at(start);
    h.run();
    h.drag_at(start);
    h.run();
    for i in 1..=10 {
        h.hover_at(start.lerp(egui::pos2(150.0, 760.0), i as f32 / 10.0));
        h.run();
    }
    h.render()
        .expect("render")
        .save("../target/drag-trash.png")
        .unwrap();
    h.hover_at(egui::pos2(180.0, 500.0));
    h.run();
    h.render()
        .expect("render")
        .save("../target/drag-trash-idle.png")
        .unwrap();
}

/// Renders a frame in the middle of a drag to `target/drag-midway.png`, for a
/// person to look at. Needs a GPU or a software Vulkan driver.
#[test]
#[ignore = "renders with wgpu; run by hand"]
fn render_drag_midway() {
    let (app, _) = app_with_goals(&[
        "Add drag and drop to reorder queued cards",
        "Write the README section about the design system",
        "Run cargo clippy and fix every warning in the app crate",
    ]);
    let mut h = harness(app);
    let start = h
        .get_by_label("Add drag and drop to reorder queued cards")
        .rect()
        .center();
    h.hover_at(start);
    h.run();
    h.drag_at(start);
    h.run();
    for i in 1..=10 {
        h.hover_at(start + egui::vec2(10.0, 13.0 * i as f32));
        h.run();
    }
    let image = h.render().expect("render");
    image.save("../target/drag-midway.png").unwrap();
}

/// End to end with a real Claude: relay opens the session (bundled plugin,
/// inbox env), `>> text` is typed into its terminal exactly as keys would be,
/// and the goal must show up on the board. Needs `claude`, a trusted folder in
/// RELAY_E2E_DIR and RELAY_BIN pointing at a built `relay`.
#[test]
#[ignore = "launches a real Claude session; run by hand"]
fn typing_stack_prefix_in_a_real_session_adds_a_card() {
    let dir = std::env::var("RELAY_E2E_DIR").expect("RELAY_E2E_DIR");
    let store = Store::in_memory().unwrap();
    let p = store.add_project("p").unwrap();
    let r = store.add_route(p, &dir).unwrap();
    let uuid = uuid::Uuid::new_v4().to_string();
    let sid = store.add_session(r, "s", Some(&uuid)).unwrap();
    let app = App::new(store);
    let mut h = harness(app);
    let ctx = h.ctx.clone();
    h.state_mut().open_session(&ctx, sid);
    assert!(h.state().is_live(sid), "terminal did not start");
    let wait =
        |h: &mut Harness<'_, App>, secs: u64, done: &dyn Fn(&mut Harness<'_, App>) -> bool| {
            let end = std::time::Instant::now() + std::time::Duration::from_secs(secs);
            while !done(h) && std::time::Instant::now() < end {
                std::thread::sleep(std::time::Duration::from_millis(200));
                h.run();
            }
            done(h)
        };
    // Let Claude draw its prompt.
    wait(&mut h, 12, &|_| false);
    let w = h.state().live[&sid].terminal.writer();
    w.write(b">> e2e stacked goal");
    std::thread::sleep(std::time::Duration::from_millis(150));
    w.write(b"\r");
    let ok = wait(&mut h, 20, &|h| queue(h, sid) == ["e2e stacked goal"]);
    let transcript = session::find_transcript(&uuid)
        .and_then(|p| std::fs::read_to_string(p).ok())
        .unwrap_or_default();
    h.state_mut().close_session(sid);
    assert!(ok, "board: {:?}", queue(&mut h, sid));
    // Claude logs the block as a system notice; only a user entry means the
    // prompt reached it.
    let reached = transcript
        .lines()
        .filter(|l| l.contains("e2e stacked goal"))
        .any(|l| l.contains(r#""type":"user""#));
    assert!(!reached, "prompt reached Claude");
}

#[test]
fn typed_stack_prefix_reaches_the_terminal_program() {
    use crate::term::{Launch, Terminal};
    let out = std::env::temp_dir().join(format!("relay-term-test-{}", std::process::id()));
    let _ = std::fs::remove_file(&out);
    let launch = Launch {
        cwd: std::env::temp_dir(),
        program: Some((
            "sh".into(),
            vec![
                "-c".into(),
                format!("stty raw -echo; printf ready; cat > {}", out.display()),
            ],
        )),
        env: Default::default(),
    };
    let ctx = egui::Context::default();
    let term = Terminal::spawn(&ctx, launch, 99).unwrap();
    let mut h = Harness::builder()
        .with_size(egui::vec2(400.0, 300.0))
        .with_context_setup(crate::theme::install)
        .build_ui_state(
            |ui, t: &mut Terminal| {
                let r = t.show(ui);
                r.request_focus();
            },
            term,
        );
    h.run();
    await_screen(&h, "ready");
    h.event(egui::Event::Text(">> prueba".into()));
    h.run();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    let mut got = String::new();
    while std::time::Instant::now() < deadline {
        got = std::fs::read_to_string(&out).unwrap_or_default();
        if got.contains("prueba") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let _ = std::fs::remove_file(&out);
    assert_eq!(got, ">> prueba");
}

/// End to end with a real Claude: while it works a turn, a plain message typed
/// in its input lands on the board instead of Claude's own queue.
#[test]
#[ignore = "launches a real Claude session; run by hand"]
fn typing_while_claude_is_busy_stacks_the_message() {
    let dir = std::env::var("RELAY_E2E_DIR").expect("RELAY_E2E_DIR");
    let store = Store::in_memory().unwrap();
    let p = store.add_project("p").unwrap();
    let r = store.add_route(p, &dir).unwrap();
    let uuid = uuid::Uuid::new_v4().to_string();
    let sid = store.add_session(r, "s", Some(&uuid)).unwrap();
    let mut h = harness(App::new(store));
    let ctx = h.ctx.clone();
    h.state_mut().open_session(&ctx, sid);
    let wait =
        |h: &mut Harness<'_, App>, secs: u64, done: &dyn Fn(&mut Harness<'_, App>) -> bool| {
            let end = std::time::Instant::now() + std::time::Duration::from_secs(secs);
            while !done(h) && std::time::Instant::now() < end {
                std::thread::sleep(std::time::Duration::from_millis(200));
                h.run();
            }
            done(h)
        };
    wait(&mut h, 12, &|_| false);
    let type_line = |h: &mut Harness<'_, App>, text: &str| {
        let w = h.state().live[&sid].terminal.writer();
        w.write(text.as_bytes());
        std::thread::sleep(std::time::Duration::from_millis(150));
        w.write(b"\r");
    };
    type_line(
        &mut h,
        "Run this bash command in the foreground and wait: sleep 25",
    );
    assert!(
        wait(&mut h, 30, &|h| h.state_mut().board(sid).is_busy()),
        "relay never saw Claude busy"
    );
    std::thread::sleep(std::time::Duration::from_secs(2));
    type_line(&mut h, "quick follow up");
    let ok = wait(&mut h, 15, &|h| queue(h, sid) == ["quick follow up"]);
    let board = queue(&mut h, sid);
    h.state_mut().close_session(sid);
    assert!(ok, "board: {board:?}");
}

/// End to end with a real Claude: a message typed right after a prompt, before
/// the transcript shows the turn, still stacks; once the turn is over, a
/// message reaches Claude again.
#[test]
#[ignore = "launches a real Claude session; run by hand"]
fn typing_right_after_a_prompt_stacks_and_idle_passes() {
    let dir = std::env::var("RELAY_E2E_DIR").expect("RELAY_E2E_DIR");
    let store = Store::in_memory().unwrap();
    let p = store.add_project("p").unwrap();
    let r = store.add_route(p, &dir).unwrap();
    let uuid = uuid::Uuid::new_v4().to_string();
    let sid = store.add_session(r, "s", Some(&uuid)).unwrap();
    let mut h = harness(App::new(store));
    let ctx = h.ctx.clone();
    h.state_mut().open_session(&ctx, sid);
    let wait =
        |h: &mut Harness<'_, App>, secs: u64, done: &dyn Fn(&mut Harness<'_, App>) -> bool| {
            let end = std::time::Instant::now() + std::time::Duration::from_secs(secs);
            while !done(h) && std::time::Instant::now() < end {
                std::thread::sleep(std::time::Duration::from_millis(200));
                h.run();
            }
            done(h)
        };
    wait(&mut h, 12, &|_| false);
    let type_line = |h: &mut Harness<'_, App>, text: &str| {
        let w = h.state().live[&sid].terminal.writer();
        w.write(text.as_bytes());
        std::thread::sleep(std::time::Duration::from_millis(150));
        w.write(b"\r");
    };
    type_line(&mut h, "Reply with just the word ready.");
    std::thread::sleep(std::time::Duration::from_millis(500));
    type_line(&mut h, "right after");
    assert!(
        wait(&mut h, 10, &|h| queue(h, sid) == ["right after"]),
        "board: {:?}",
        queue(&mut h, sid)
    );
    // Turn over and flag cleared, then a plain message goes to Claude.
    let flag = crate::hook::busy_flag(&crate::session::inbox_path(sid));
    assert!(
        wait(&mut h, 40, &|h| !h.state_mut().board(sid).is_busy()
            && !flag.exists()),
        "busy flag never cleared"
    );
    type_line(&mut h, "Reply with just the word second.");
    let transcript = session::find_transcript(&uuid).unwrap();
    let reached = wait(&mut h, 20, &|_| {
        std::fs::read_to_string(&transcript)
            .unwrap_or_default()
            .lines()
            .any(|l| l.contains(r#""type":"user""#) && l.contains("word second"))
    });
    let board = queue(&mut h, sid);
    h.state_mut().close_session(sid);
    assert!(
        reached,
        "idle message did not reach Claude; board: {board:?}"
    );
    assert_eq!(board, ["right after"]);
}

/// End to end with a real Claude: Pass now of a prompt longer than the 1024
/// bytes a macOS terminal hands over at once reaches a busy Claude, once.
#[test]
#[ignore = "launches a real Claude session; run by hand"]
fn passing_a_long_leg_while_busy_reaches_claude_once() {
    let dir = std::env::var("RELAY_E2E_DIR").expect("RELAY_E2E_DIR");
    let store = Store::in_memory().unwrap();
    let p = store.add_project("p").unwrap();
    let r = store.add_route(p, &dir).unwrap();
    let uuid = uuid::Uuid::new_v4().to_string();
    let sid = store.add_session(r, "s", Some(&uuid)).unwrap();
    let mut h = harness(App::new(store));
    let ctx = h.ctx.clone();
    h.state_mut().open_session(&ctx, sid);
    let wait =
        |h: &mut Harness<'_, App>, secs: u64, done: &dyn Fn(&mut Harness<'_, App>) -> bool| {
            let end = std::time::Instant::now() + std::time::Duration::from_secs(secs);
            while !done(h) && std::time::Instant::now() < end {
                std::thread::sleep(std::time::Duration::from_millis(200));
                // Claude keeps drawing: `run` would wait for it to settle.
                h.step();
            }
            done(h)
        };
    wait(&mut h, 12, &|_| false);
    let w = h.state().live[&sid].terminal.writer();
    w.write(b"Run this bash command in the foreground and wait: sleep 25");
    std::thread::sleep(std::time::Duration::from_millis(150));
    w.write(b"\r");
    assert!(
        wait(&mut h, 30, &|h| h.state_mut().board(sid).is_busy()),
        "relay never saw Claude busy: {}",
        h.state().live[&sid].terminal.screen_text()
    );
    wait(&mut h, 4, &|_| false);
    let leg = format!("Reply with just ok. {}", "relleno sin sentido ".repeat(70));
    let id = {
        let board = h.state_mut().board(sid);
        board.add_goal(&leg);
        board.goals().last().unwrap().id
    };
    crate::board::run_action(h.state_mut(), sid, crate::board::CardAction::SendNow(id));
    // Past every retry of the Enter, which must not send it again.
    wait(&mut h, 20, &|_| false);
    let board = h.state_mut().board(sid).goals().to_vec();
    let is_done = |g: &relay_core::engine::Goal| g.status == relay_core::engine::GoalStatus::Done;
    let screen = h.state().live[&sid].terminal.screen_text();
    let transcript = std::fs::read_to_string(session::find_transcript(&uuid).unwrap()).unwrap();
    let sent = transcript
        .lines()
        .filter(|l| l.contains(r#""operation":"enqueue""#) && l.contains("Reply with just ok."))
        .count();
    h.state_mut().close_session(sid);
    assert!(board.iter().all(is_done), "{board:#?}\n{screen}");
    assert_eq!(sent, 1, "Claude got it {sent} times");
}

#[test]
fn dragging_over_terminal_text_and_copying_puts_it_on_the_clipboard() {
    use crate::term::{Launch, Terminal};
    let launch = Launch {
        cwd: std::env::temp_dir(),
        program: Some((
            "sh".into(),
            vec!["-c".into(), "printf 'hello world'; sleep 10".into()],
        )),
        env: Default::default(),
    };
    let term = Terminal::spawn(&egui::Context::default(), launch, 97).unwrap();
    let mut h = Harness::builder()
        .with_size(egui::vec2(400.0, 300.0))
        .with_context_setup(crate::theme::install)
        .build_ui_state(
            |ui, t: &mut Terminal| {
                t.show(ui);
            },
            term,
        );
    await_screen(&h, "world");
    h.run();
    // The grid starts at the top-left; cells are monospace at 14 px.
    let cell_w = h
        .ctx
        .fonts_mut(|f| f.glyph_width(&egui::FontId::monospace(14.0), 'M'));
    let (x0, y) = (8.0, 16.0);
    let from = egui::pos2(x0 + 1.0, y);
    let to = egui::pos2(x0 + cell_w * 5.0 - 1.0, y);
    drag_plain(&mut h, from, to);
    h.event(egui::Event::Copy);
    // One frame: `run` would step on and keep only the last frame's output.
    h.step();
    let copied: Vec<String> = h
        .output()
        .platform_output
        .commands
        .iter()
        .filter_map(|c| match c {
            egui::OutputCommand::CopyText(t) => Some(t.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(copied, ["hello"]);
}

#[test]
fn ctrl_shift_c_copies_the_selection_like_a_linux_terminal() {
    use crate::term::{Launch, Terminal};
    let launch = Launch {
        cwd: std::env::temp_dir(),
        program: Some((
            "sh".into(),
            vec!["-c".into(), "printf 'hello world'; sleep 10".into()],
        )),
        env: Default::default(),
    };
    let term = Terminal::spawn(&egui::Context::default(), launch, 97).unwrap();
    let mut h = Harness::builder()
        .with_size(egui::vec2(400.0, 300.0))
        .with_context_setup(crate::theme::install)
        .build_ui_state(
            |ui, t: &mut Terminal| {
                t.show(ui);
            },
            term,
        );
    await_screen(&h, "world");
    h.run();
    // The grid starts at the top-left; cells are monospace at 14 px.
    let cell_w = h
        .ctx
        .fonts_mut(|f| f.glyph_width(&egui::FontId::monospace(14.0), 'M'));
    let (x0, y) = (8.0, 16.0);
    let from = egui::pos2(x0 + 1.0, y);
    let to = egui::pos2(x0 + cell_w * 5.0 - 1.0, y);
    drag_plain(&mut h, from, to);
    h.event(egui::Event::Key {
        key: egui::Key::C,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
    });
    // One frame: `run` would step on and keep only the last frame's output.
    h.step();
    let copied: Vec<String> = h
        .output()
        .platform_output
        .commands
        .iter()
        .filter_map(|c| match c {
            egui::OutputCommand::CopyText(t) => Some(t.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(copied, ["hello"]);
}

#[test]
fn ctrl_shift_v_asks_the_window_to_paste() {
    use crate::term::{Launch, Terminal};
    let launch = Launch {
        cwd: std::env::temp_dir(),
        program: Some((
            "sh".into(),
            vec!["-c".into(), "printf 'hello world'; sleep 10".into()],
        )),
        env: Default::default(),
    };
    let term = Terminal::spawn(&egui::Context::default(), launch, 97).unwrap();
    let mut h = Harness::builder()
        .with_size(egui::vec2(400.0, 300.0))
        .with_context_setup(crate::theme::install)
        .build_ui_state(
            |ui, t: &mut Terminal| {
                t.show(ui);
            },
            term,
        );
    await_screen(&h, "world");
    h.run();
    // The grid starts at the top-left; cells are monospace at 14 px.
    let cell_w = h
        .ctx
        .fonts_mut(|f| f.glyph_width(&egui::FontId::monospace(14.0), 'M'));
    let (x0, y) = (8.0, 16.0);
    let from = egui::pos2(x0 + 1.0, y);
    let to = egui::pos2(x0 + cell_w * 5.0 - 1.0, y);
    drag_plain(&mut h, from, to);
    h.event(egui::Event::Key {
        key: egui::Key::V,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
    });
    // One frame: `run` would step on and keep only the last frame's output.
    h.step();
    let asked = h
        .output()
        .viewport_output
        .values()
        .any(|v| v.commands.contains(&egui::ViewportCommand::RequestPaste));
    assert!(asked, "Ctrl+Shift+V requests the clipboard");
}

/// Claude Code keeps repainting lines below the text being selected.
#[test]
fn a_selection_survives_claude_redrawing_its_status_line() {
    use crate::term::{Launch, Terminal};
    let launch = Launch {
        cwd: std::env::temp_dir(),
        program: Some((
            "sh".into(),
            vec!["-c".into(), "printf 'hello world'; i=0; while [ $i -lt 400 ]; do i=$((i+1)); printf '\\033[6;1H\\033[2K* working %s\\033[1;1H' $i; sleep 0.02; done".into()],
        )),
        env: Default::default(),
    };
    let term = Terminal::spawn(&egui::Context::default(), launch, 97).unwrap();
    let mut h = Harness::builder()
        .with_size(egui::vec2(400.0, 300.0))
        .with_context_setup(crate::theme::install)
        .build_ui_state(
            |ui, t: &mut Terminal| {
                t.show(ui);
            },
            term,
        );
    await_screen(&h, "world");
    h.run();
    // The grid starts at the top-left; cells are monospace at 14 px.
    let cell_w = h
        .ctx
        .fonts_mut(|f| f.glyph_width(&egui::FontId::monospace(14.0), 'M'));
    let (x0, y) = (8.0, 16.0);
    let from = egui::pos2(x0 + 1.0, y);
    let to = egui::pos2(x0 + cell_w * 5.0 - 1.0, y);
    drag_plain(&mut h, from, to);
    // Claude repaints its spinner and status lines while the user reaches for Ctrl+C.
    for _ in 0..10 {
        std::thread::sleep(std::time::Duration::from_millis(30));
        h.step();
    }
    h.event(egui::Event::Copy);
    // One frame: `run` would step on and keep only the last frame's output.
    h.step();
    let copied: Vec<String> = h
        .output()
        .platform_output
        .commands
        .iter()
        .filter_map(|c| match c {
            egui::OutputCommand::CopyText(t) => Some(t.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(copied, ["hello"]);
}

fn drag_plain<S>(h: &mut Harness<'_, S>, from: egui::Pos2, to: egui::Pos2) {
    h.hover_at(from);
    h.run();
    h.drag_at(from);
    h.run();
    for i in 1..=6 {
        h.hover_at(from.lerp(to, i as f32 / 6.0));
        h.run();
    }
    h.event(egui::Event::PointerButton {
        pos: to,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::NONE,
    });
    h.run();
}

/// Renders the relay track and the top bar with every leg state, for a look
/// at the design without a window.
#[test]
#[ignore = "writes screenshots to target/; run by hand"]
fn render_track_states() {
    use relay_core::engine::{Engine, Goal, GoalStatus};
    let (mut app, sid) = app_with_goals(&[]);
    let goal = |id, text: &str, status, summary: Option<&str>| Goal {
        id,
        text: text.into(),
        status,
        summary: summary.map(Into::into),
        reason: None,
        ..Goal::default()
    };
    *app.board(sid) = Engine::new(vec![
        goal(
            1,
            "Rename stax to Relay",
            GoalStatus::Done,
            Some("Crates, env vars and data dir renamed; old database migrated."),
        ),
        goal(2, "Remove the composer", GoalStatus::Done, None),
        goal(
            3,
            "Add drag and drop to reorder queued cards",
            GoalStatus::Doing,
            None,
        ),
        goal(
            4,
            "Run cargo clippy and fix every warning in the app crate",
            GoalStatus::Queued,
            None,
        ),
        goal(
            5,
            "Write the README section about the plugin hook",
            GoalStatus::Queued,
            None,
        ),
        Goal {
            checkpoint: true,
            ..goal(7, "Stop here for review", GoalStatus::Queued, None)
        },
        Goal {
            // A leg Relay paused because Claude could only wait on the user.
            reason: Some(format!(
                "{}. No adapter is connected, so no real car test ran.",
                relay_core::engine::STALLED
            )),
            ..goal(
                6,
                "Cut a release build and smoke-test it",
                GoalStatus::Queued,
                None,
            )
        },
    ]);
    {
        let b = app.board(sid);
        let g = &mut b.goals().to_vec();
        g.rotate_left(1);
        g[0].tokens = Some(38_400);
        g[0].started_at = Some(1000);
        g[0].finished_at = Some(1000 + 260);
        g[0].files = vec!["/src/main.rs".into(), "/README.md".into()];
        *b = Engine::new(g.clone());
    }
    // A fresh engine puts a running goal back in the queue; start it again.
    let _ = app.board(sid).send_goal_now(3);
    {
        use relay_core::transcript::TranscriptEvent as E;
        let b = app.board(sid);
        b.on_event(E::Usage {
            message_id: "m".into(),
            output: 12_000,
            context: 145_000,
        });
        b.on_event(E::ToolStart {
            id: "t".into(),
            name: "Edit".into(),
            detail: Some("/app/src/board.rs".into()),
        });
        b.on_event(E::GoalStatus {
            met: false,
            condition: "x".into(),
            reason: Some("Cards still cannot be dropped above the first one".into()),
        });
    }
    // The running leg shows a spinner, which never settles: step a fixed count.
    let mut h = Harness::builder()
        .with_size(egui::vec2(360.0, 800.0))
        .with_context_setup(crate::theme::install)
        .build_ui_state(|ui, app: &mut App| board::show(app, ui), app);
    h.run_steps(5);
    h.render()
        .expect("render")
        .save("../target/track.png")
        .unwrap();

    let (mut app, sid) = app_with_goals(&["a", "b"]);
    let _ = app.board(sid);
    let mut bar = Harness::builder()
        .with_size(egui::vec2(1100.0, 48.0))
        .with_context_setup(crate::theme::install)
        .build_ui_state(|ui, app: &mut App| app.top_bar(ui), app);
    bar.run();
    bar.render()
        .expect("render")
        .save("../target/topbar.png")
        .unwrap();
}

/// Renders a terminal showing a powerline prompt, Nerd Font icons, text
/// styles and the ANSI palette, for a look at the rendering without a window.
#[test]
#[ignore = "writes a screenshot to target/; run by hand"]
fn render_terminal_styles() {
    use crate::term::{Launch, Terminal};
    let script = concat!(
        "printf '\\033[48;2;255;106;61m\\033[38;2;18;20;24m \\uf07c ~/relay \\033[0m",
        "\\033[38;2;255;106;61m\\033[48;2;79;181;122m\\ue0b0\\033[38;2;18;20;24m \\ue725 main \\033[0m",
        "\\033[38;2;79;181;122m\\ue0b0\\033[0m \\ue0b6\\033[7m round \\033[0m\\ue0b4\\n\\n';",
        "printf '\\033[1mbold\\033[0m \\033[3mitalic\\033[0m \\033[4munderline\\033[0m ",
        "\\033[9mstrike\\033[0m \\033[2mdim\\033[0m see https://example.com\\n\\n';",
        "for i in 0 1 2 3 4 5 6 7; do printf \"\\033[3${i}m colour$i \"; done; printf '\\n';",
        "for i in 0 1 2 3 4 5 6 7; do printf \"\\033[9${i}m bright$i \"; done; printf '\\033[0m\\n';",
        "sleep 5"
    );
    let launch = Launch {
        cwd: std::env::temp_dir(),
        program: Some(("bash".into(), vec!["-c".into(), script.into()])),
        env: Default::default(),
    };
    let ctx = egui::Context::default();
    let term = Terminal::spawn(&ctx, launch, 98).unwrap();
    let mut h = Harness::builder()
        .with_size(egui::vec2(760.0, 200.0))
        .with_context_setup(crate::theme::install)
        .build_ui_state(
            |ui, (t, focus): &mut (Terminal, bool)| {
                let r = t.show(ui);
                // Focus once, as the app does, so the find bar can take it.
                if std::mem::take(focus) {
                    r.request_focus();
                }
            },
            (term, true),
        );
    h.run();
    std::thread::sleep(std::time::Duration::from_millis(600));
    h.run();
    h.render()
        .expect("render")
        .save("../target/terminal.png")
        .unwrap();
    // Find bar: Ctrl+Shift+F, a query, Enter highlights the match.
    h.key_press_modifiers(
        egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
        egui::Key::F,
    );
    h.run();
    h.event(egui::Event::Text("colour3".into()));
    h.run();
    h.key_press(egui::Key::Enter);
    h.run();
    h.render()
        .expect("render")
        .save("../target/terminal-search.png")
        .unwrap();
}

/// The user reported typing a project name did nothing. The dialog must take
/// typed text, fill the name from the folder, and create project, folder and
/// a first session.
#[test]
fn new_project_dialog_creates_project_folder_and_session() {
    let store = Store::in_memory().unwrap();
    let app = App::new(store);
    let mut h = Harness::builder()
        .with_size(egui::vec2(900.0, 600.0))
        .with_context_setup(crate::theme::install)
        .build_ui_state(
            |ui, app: &mut App| {
                crate::resume::take_found(app, ui.ctx());
                crate::sidebar::show(app, ui);
            },
            app,
        );
    h.run();
    h.get_by_label("New project").click();
    h.run();
    let dir = std::env::temp_dir().join(format!("relay-newproj-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // The folder field has focus as soon as the dialog opens.
    h.event(egui::Event::Text(dir.to_string_lossy().into_owned()));
    h.run();
    let expected = dir.file_name().unwrap().to_string_lossy().into_owned();
    if std::env::var_os("RELAY_RENDER").is_some() {
        h.render()
            .expect("render")
            .save("../target/new-project.png")
            .unwrap();
    }
    h.get_by_label("Create project").click();
    h.run();
    // A thread looks for earlier conversations of the folder first.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !h.state().ui_state.looking.is_empty() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
        h.step();
    }
    let projects = h.state().store.projects().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(projects.len(), 1);
    assert_eq!(projects[0].name, expected);
    let routes = h.state().store.routes(projects[0].id).unwrap();
    assert_eq!(routes[0].path, dir.to_string_lossy());
    assert_eq!(h.state().store.sessions(routes[0].id).unwrap().len(), 1);
}

/// Renders the whole window, wide and narrow, with two running shells and a
/// relay of legs, for a look at the full layout without a real window.
#[test]
#[ignore = "starts the login shell and writes screenshots to target/; run by hand"]
fn render_full_window() {
    use relay_core::engine::{Engine, Goal, GoalStatus};
    let db = std::env::temp_dir().join(format!("relay-render-{}.db", std::process::id()));
    let _ = std::fs::remove_file(&db);
    let (s1, s2) = {
        let store = Store::open(&db).unwrap();
        let p = store.add_project("relay").unwrap();
        let r = store
            .add_route(p, &std::env::temp_dir().to_string_lossy())
            .unwrap();
        let s1 = store.add_session(r, "shell", None).unwrap();
        let s2 = store.add_session(r, "logs", None).unwrap();
        let p2 = store.add_project("rust-anything").unwrap();
        let r2 = store.add_route(p2, "/usr").unwrap();
        store.add_session(r2, "claude 1", Some("x")).unwrap();
        (s1, s2)
    };
    let goal = |id, text: &str, status| Goal {
        id,
        text: text.into(),
        status,
        summary: None,
        reason: None,
        ..Goal::default()
    };
    for (w, ht, file) in [
        (1440.0, 900.0, "window-wide"),
        (900.0, 640.0, "window-narrow"),
        (700.0, 500.0, "window-tight"),
        (640.0, 420.0, "window-tiny"),
        (1440.0, 900.0, "window-light"),
        (1440.0, 900.0, "window-split"),
    ] {
        let path = db.clone();
        let mut h = Harness::builder()
            .with_size(egui::vec2(w, ht))
            .with_context_setup(crate::theme::install)
            .build_eframe(move |_| App::new(Store::open(&path).unwrap()));
        let ctx = h.ctx.clone();
        crate::theme::set_light(&ctx, file == "window-light");
        let app = h.state_mut();
        *app.board(s1) = Engine::new(vec![
            goal(1, "Rename stax to Relay", GoalStatus::Done),
            goal(
                2,
                "Add drag and drop to reorder queued cards",
                GoalStatus::Queued,
            ),
            goal(
                3,
                "Run cargo clippy and fix every warning",
                GoalStatus::Queued,
            ),
        ]);
        app.open_session(&ctx, s2);
        app.open_session(&ctx, s1);
        if file == "window-split" {
            app.split = Some(s2);
        }
        let _ = app.board(s1).send_goal_now(2);
        h.run_steps(3);
        std::thread::sleep(std::time::Duration::from_millis(1500));
        h.run_steps(3);
        h.render()
            .expect("render")
            .save(format!("../target/{file}.png"))
            .unwrap();
    }
    let _ = std::fs::remove_file(&db);
}

#[test]
fn double_clicking_a_queued_goal_edits_its_text() {
    let (app, sid) = app_with_goals(&["first", "second"]);
    let mut h = Harness::builder()
        .with_size(egui::vec2(360.0, 800.0))
        .with_step_dt(0.05)
        .with_context_setup(crate::theme::install)
        .build_ui_state(|ui, app: &mut App| board::show(app, ui), app);
    h.run();
    let at = h.get_by_label("second").rect().center();
    h.hover_at(at);
    h.run();
    for _ in 0..2 {
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
        }
        h.step();
    }
    h.run();
    assert!(
        h.state().board_state.editing.is_some(),
        "double click did not open the editor"
    );
    h.key_press(egui::Key::End);
    h.event(egui::Event::Text(" goal".into()));
    h.run();
    h.key_press(egui::Key::Enter);
    h.run();
    assert_eq!(queue(&mut h, sid), ["first", "second goal"]);
}

#[test]
fn reopen_relaunches_only_the_session_you_were_in() {
    let store = Store::in_memory().unwrap();
    let p = store.add_project("p").unwrap();
    let r = store
        .add_route(p, &std::env::temp_dir().to_string_lossy())
        .unwrap();
    let a = store.add_session(r, "shell", None).unwrap();
    let b = store.add_session(r, "shell", None).unwrap();
    store
        .set_setting(super::OPEN_SESSIONS, &format!("{a},{b}"))
        .unwrap();
    store
        .set_setting(super::LAST_SESSION, &b.to_string())
        .unwrap();
    let ctx = egui::Context::default();
    let mut app = App::new(store);
    app.reopen(&ctx);
    assert!(!app.is_live(b), "off by default: nothing launches");
    app.store.set_setting(super::REOPEN, "1").unwrap();
    app.reopen(&ctx);
    assert!(app.is_live(b), "the session you were in comes back");
    assert!(!app.is_live(a), "the others wait for a click");
    app.close_session(b);
}

#[test]
fn a_deleted_leg_comes_back_with_undo() {
    let (mut app, sid) = app_with_goals(&["keep me", "delete me"]);
    let goal = app.board(sid).goals()[1].clone();
    app.board(sid).delete(goal.id);
    app.board_state.undo = Some(board::Undo {
        session_id: sid,
        goal,
        index: 1,
        at: std::time::Instant::now(),
        milestone: None,
    });
    let mut h = harness(app);
    h.get_by_label("Undo").click();
    h.run();
    assert_eq!(queue(&mut h, sid), ["keep me", "delete me"]);
    assert!(h.state().board_state.undo.is_none());
}

#[test]
fn needs_you_shows_until_claude_moves_on() {
    use relay_core::transcript::TranscriptEvent as E;
    let (mut app, sid) = app_with_goals(&[]);
    let send = |app: &App, event| {
        app.tx
            .send(session::SessionEvent {
                session_id: sid,
                event,
            })
            .unwrap();
    };
    send(
        &app,
        session::Incoming::NeedsYou("Claude needs your permission to use Bash".into()),
    );
    app.drain_events();
    assert_eq!(
        app.needs_you.get(&sid).map(String::as_str),
        Some("Claude needs your permission to use Bash")
    );
    send(
        &app,
        session::Incoming::Transcript(E::ToolEnd { id: "t".into() }),
    );
    app.drain_events();
    assert!(app.needs_you.is_empty());
}

#[test]
fn a_checkpoint_in_the_queue_is_shown_and_removable() {
    let (mut app, sid) = app_with_goals(&["a"]);
    app.board(sid).add_checkpoint();
    let mut h = harness(app);
    h.get_by_label("‖ Stop here for review");
    h.get_by_label("✕").click();
    h.run();
    assert_eq!(queue(&mut h, sid), ["a"]);
}

fn window(app: App, size: egui::Vec2) -> Harness<'static, App> {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(crate::theme::install)
        .build_ui_state(
            |ui, app: &mut App| {
                board::show(app, ui);
                crate::palette::show(app, ui.ctx());
                crate::intro::show(app, ui.ctx());
            },
            app,
        );
    h.run();
    h
}

#[test]
fn the_palette_finds_past_legs_and_runs_templates() {
    let (mut app, sid) = app_with_goals(&[]);
    app.store
        .set_setting(crate::palette::TEMPLATES, "run the tests and fix them")
        .unwrap();
    crate::palette::open(&mut app);
    let mut h = window(app, egui::vec2(700.0, 700.0));
    h.get_by_role(egui::accesskit::Role::TextInput)
        .type_text("tests");
    h.run();
    h.get_by_label("Template: run the tests and fix them")
        .click();
    h.run();
    assert_eq!(queue(&mut h, sid), ["run the tests and fix them"]);
    assert!(!h.state().palette.open);
    // The leg is now history the palette can find.
    let goals = h.state_mut().board(sid).goals().to_vec();
    h.state_mut().store.save_goals(sid, &goals).unwrap();
    crate::palette::open(h.state_mut());
    h.run();
    h.get_by_role(egui::accesskit::Role::TextInput)
        .type_text("fix them");
    h.run();
    // The queued card on the board, and the palette's search result.
    assert_eq!(h.get_all_by_label("run the tests and fix them").count(), 2);
}

#[test]
fn add_legs_turns_a_pasted_list_into_legs() {
    let (mut app, sid) = app_with_goals(&[]);
    app.palette.add_legs = Some("- write docs\n- cut release".into());
    let mut h = window(app, egui::vec2(700.0, 700.0));
    h.get_by_label("Adds 2 legs.");
    h.get_by_label("Add to queue").click();
    h.run();
    assert_eq!(queue(&mut h, sid), ["write docs", "cut release"]);
    assert!(h.state().palette.add_legs.is_none());
}

#[test]
#[ignore = "writes screenshots to target/; run by hand"]
fn render_palette_and_overview() {
    let (mut app, sid) = app_with_goals(&["Run cargo clippy and fix every warning"]);
    app.store
        .set_setting(
            crate::palette::TEMPLATES,
            "Commit and push\nRun the tests and fix them",
        )
        .unwrap();
    crate::palette::open(&mut app);
    let mut h = window(app, egui::vec2(900.0, 640.0));
    h.run();
    h.render()
        .expect("render")
        .save("../target/palette.png")
        .unwrap();

    let (mut app, _) = app_with_goals(&[]);
    app.palette.add_legs = Some("- Write the README section\n- Cut a release build".into());
    let mut h = window(app, egui::vec2(900.0, 640.0));
    h.run();
    h.render()
        .expect("render")
        .save("../target/add-legs.png")
        .unwrap();

    let (mut app, _) = app_with_goals(&["a", "b"]);
    let r = app.store.add_route(1, "/tmp/other").unwrap();
    let other = app.store.add_session(r, "claude 2", Some("x")).unwrap();
    let _ = app.board(other).add_goal("Fix the login redirect");
    app.needs_you
        .insert(other, "Claude needs your permission to use Bash".into());
    let _ = sid;
    let mut h = Harness::builder()
        .with_size(egui::vec2(1000.0, 400.0))
        .with_context_setup(crate::theme::install)
        .build_ui_state(|ui, app: &mut App| crate::overview::show(app, ui), app);
    h.run();
    h.render()
        .expect("render")
        .save("../target/overview.png")
        .unwrap();
}

#[test]
#[ignore = "writes screenshots to target/; run by hand"]
fn render_session_dialogs() {
    let (mut app, sid) = app_with_goals(&[]);
    app.ui_state.settings = Some((sid, crate::sidebar::ClaudeOptions::default()));
    let mut h = Harness::builder()
        .with_size(egui::vec2(700.0, 560.0))
        .with_context_setup(crate::theme::install)
        .build_ui_state(|ui, app: &mut App| crate::sidebar::show(app, ui), app);
    h.run();
    h.render()
        .expect("render")
        .save("../target/settings.png")
        .unwrap();
}

/// Drains events until the milestone leaves "checking" (the gate runs a real
/// command on a worker thread).
fn wait_gate(app: &mut App, m: i64) -> relay_store::Milestone {
    let start = std::time::Instant::now();
    loop {
        app.drain_events();
        let ms = app.store.milestone(m).unwrap().unwrap();
        if ms.state != relay_store::MsState::Checking {
            return ms;
        }
        assert!(
            start.elapsed() < std::time::Duration::from_secs(20),
            "gate never answered"
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

#[test]
fn finishing_a_milestone_runs_its_gate_without_holding_the_queue() {
    use relay_core::transcript::TranscriptEvent as E;
    use relay_store::MsState;
    let (mut app, sid) = app_with_goals(&["build the parser", "unrelated next leg"]);
    let m = app.store.add_milestone(1, "Core").unwrap();
    app.store
        .set_milestone_gate(m, Some("echo boom; false"))
        .unwrap();
    let first = app.board(sid).goals()[0].id;
    app.store.assign_leg(sid, first, Some(m)).unwrap();
    let actions = app.board(sid).set_autorun(true);
    app.apply(sid, actions);
    let met = E::GoalStatus {
        met: true,
        condition: "build the parser".into(),
        reason: Some("done".into()),
    };
    let _ = app.on_transcript(sid, met);
    let actions = app.on_transcript(sid, E::TurnEnd);
    app.apply(sid, actions);
    // The next leg took the baton while the gate runs.
    assert_eq!(
        app.board(sid).doing().map(|g| g.text.as_str()),
        Some("unrelated next leg")
    );
    let ms = wait_gate(&mut app, m);
    assert_eq!((ms.state, ms.fixes), (MsState::Fixing, 1));
    assert!(ms.note.unwrap().contains("boom"));
    let fix = app.board(sid).goals().last().unwrap().clone();
    assert!(
        fix.text
            .starts_with("Run `echo boom; false` and fix what fails the \"Core\" milestone check")
    );
    assert_eq!(app.store.leg_milestone(sid, fix.id).unwrap(), Some(m));

    // A passing check closes it and resets the fix count.
    app.store.set_milestone_gate(m, Some("true")).unwrap();
    app.start_gate(m, sid);
    let ms = wait_gate(&mut app, m);
    assert_eq!((ms.state, ms.fixes), (MsState::Passed, 0));
}

/// Runs the first leg, and forgets the board as a new start of Relay does.
fn cut_short(app: &mut App, sid: i64) {
    let _ = app.board(sid).set_autorun(true);
    app.persist(sid);
    app.boards.clear();
    assert!(app.board(sid).goals()[0].is_interrupted());
}

#[test]
fn a_leg_claude_finished_after_relay_closed_is_not_sent_again() {
    use relay_core::engine::{GOAL_PROOF, GoalStatus};
    let (mut app, sid) = app_with_goals(&["build the parser", "next"]);
    cut_short(&mut app, sid);
    let transcript = std::env::temp_dir().join(format!("relay-cut-{}", std::process::id()));
    let line = |v: serde_json::Value| v.to_string() + "\n";
    let at = |secs: i64| {
        let t = jiff::Timestamp::now() + jiff::SignedDuration::from_secs(secs);
        t.to_string()
    };
    let verdict = |secs: i64| {
        line(
            serde_json::json!({"type": "attachment", "timestamp": at(secs), "attachment": {
            "type": "goal_status", "met": true, "reason": "done",
            "condition": format!("build the parser{GOAL_PROOF}")}}),
        )
    };
    // A verdict from before this try is about an earlier one.
    let prompt = line(
        serde_json::json!({"type": "user", "timestamp": at(1), "message": {
        "role": "user", "content": "build the parser"}}),
    );
    std::fs::write(&transcript, verdict(-3600) + &prompt).unwrap();
    app.settle_interrupted(sid, &transcript);
    assert!(app.board(sid).goals()[0].is_interrupted());

    std::fs::write(&transcript, verdict(-3600) + &prompt + &verdict(5)).unwrap();
    app.settle_interrupted(sid, &transcript);
    let kept = app.store.goals(sid).unwrap();
    assert_eq!(kept[0].status, GoalStatus::Done);
    let _ = std::fs::remove_file(&transcript);
}

#[test]
fn a_leg_cut_short_asks_what_to_do_and_its_milestone_goes_on() {
    use relay_core::engine::GoalStatus;
    let (mut app, sid) = app_with_goals(&["build the parser", "next"]);
    let m = app.store.add_milestone(1, "Core").unwrap();
    app.store.set_milestone_gate(m, Some("true")).unwrap();
    let id = app.board(sid).goals()[0].id;
    app.persist(sid);
    app.store.assign_leg(sid, id, Some(m)).unwrap();
    cut_short(&mut app, sid);
    let mut h = harness(app);
    h.run();
    // Not running here, so it cannot be sent; it can be marked.
    assert!(h.query_by_label("Send again").is_some());
    h.get_by_label("Mark done").click();
    h.run_steps(3);
    let app = h.state_mut();
    assert_eq!(app.board(sid).goals()[0].status, GoalStatus::Done);
    assert_eq!(wait_gate(app, m).state, relay_store::MsState::Passed);
}

/// Writes a program that a test runs. Another process writes it: a file that
/// this one held open could be inherited by whatever another test starts at
/// that moment, and Linux does not run a file open for writing.
pub(crate) fn write_script(path: &std::path::Path, script: &str) {
    let text = path.with_extension("txt");
    std::fs::write(&text, script).unwrap();
    let done = std::process::Command::new("install")
        .args(["-m", "755"])
        .args([&text, path])
        .status();
    assert!(done.unwrap().success(), "{}", path.display());
}

/// The evaluator only reads what Claude says; hk ran the tests.
#[test]
fn a_leg_that_ends_on_red_stops_the_queue_once() {
    use relay_core::transcript::TranscriptEvent as E;
    let dir = std::env::temp_dir().join(format!("relay-red-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let hk = dir.join("hk");
    let answers = |verdict: &str, tree: u32| {
        let v = serde_json::json!({"hk_verdict": 1, "verdict": verdict, "tests": null,
            "commands": ["npm test"], "text": "", "tree": tree.to_string()});
        write_script(&hk, &format!("#!/bin/sh\necho '{v}'\n"));
    };
    crate::milestones::TEST_HK.set(Some(hk.clone()));
    let (mut app, sid) = app_with_goals(&["a", "b", "c", "d"]);
    app.store.set_claude_id(sid, "conversation-1").unwrap();
    let _ = app.board(sid).set_autorun(true);
    let met = |app: &mut App, leg: &str| {
        let verdict = E::GoalStatus {
            met: true,
            condition: leg.into(),
            reason: Some("Claude said so".into()),
        };
        assert!(app.on_transcript(sid, verdict).is_empty());
    };
    // hk sent Claude back, and Claude fixed it: the turn did not end on red.
    answers("failed", 1);
    met(&mut app, "a");
    let _ = app.on_transcript(sid, E::StopBlocked);
    assert!(app.on_transcript(sid, E::TurnEnd).is_empty());
    assert!(app.board(sid).autorun);
    answers("passed", 2);
    assert_eq!(app.on_transcript(sid, E::TurnEnd).len(), 1);

    answers("failed", 3);
    met(&mut app, "b");
    assert!(app.on_transcript(sid, E::TurnEnd).is_empty());
    let why = app.board(sid).goals()[1].reason.clone().unwrap();
    assert_eq!(why, "Met, but `npm test` fails. Claude said so");
    // The user goes on anyway, and a leg that touches nothing is not stopped.
    assert_eq!(app.board(sid).set_autorun(true).len(), 1);
    met(&mut app, "c");
    assert_eq!(app.on_transcript(sid, E::TurnEnd).len(), 1);
    answers("passed", 4);
    met(&mut app, "d");
    let _ = app.on_transcript(sid, E::TurnEnd);
    assert!(app.board(sid).autorun);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_queue_goes_on_without_the_leg_cut_short() {
    for elsewhere in [false, true] {
        let (mut app, sid) = app_with_goals(&["build the parser", "next"]);
        cut_short(&mut app, sid);
        let _ = app.board(sid).set_autorun(true);
        assert!(app.board(sid).doing().is_none());
        let id = app.board(sid).goals()[0].id;
        let route = app.store.add_route(1, "/tmp/other").unwrap();
        let other = app.store.add_session(route, "other", None).unwrap();
        let gone = match elsewhere {
            true => board::CardAction::MoveTo(id, other),
            false => board::CardAction::Delete(id),
        };
        board::run_action(&mut app, sid, gone);
        let doing = app.board(sid).doing().map(|g| g.text.clone());
        assert_eq!(doing.as_deref(), Some("next"));
    }
}

#[test]
fn a_leg_finished_during_a_check_gets_checked_too() {
    use relay_store::MsState;
    let (mut app, sid) = app_with_goals(&[]);
    let m = app.store.add_milestone(1, "Core").unwrap();
    let count = std::env::temp_dir().join(format!("relay-recheck-{}", std::process::id()));
    let _ = std::fs::remove_file(&count);
    let gate = format!("echo x >> {}", count.display());
    app.store.set_milestone_gate(m, Some(&gate)).unwrap();
    app.start_gate(m, sid);
    app.start_gate(m, sid);
    let ms = wait_gate(&mut app, m);
    assert_eq!(ms.state, MsState::Passed);
    assert_eq!(std::fs::read_to_string(&count).unwrap(), "x\nx\n");
    let _ = std::fs::remove_file(&count);
}

#[test]
fn a_build_does_not_pass_a_milestone_without_tests() {
    use relay_store::MsState;
    let dir = std::env::temp_dir().join(format!("relay-build-gate-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("package.json"), r#"{"scripts":{"build":"true"}}"#).unwrap();
    let m = relay_store::Milestone {
        id: 1,
        project_id: 1,
        name: "Core".into(),
        gate: None,
        state: MsState::Open,
        fixes: 0,
        note: None,
    };
    use relay_core::milestones::Gate;
    assert_eq!(
        crate::milestones::gate_command(&m, &dir),
        ("npm run build".to_string(), Gate::Build)
    );
    // The same command, chosen by the user, is theirs to trust.
    let m = relay_store::Milestone {
        gate: Some("npm run build".into()),
        ..m
    };
    assert_eq!(crate::milestones::gate_command(&m, &dir).1, Gate::Own);
    let _ = std::fs::remove_dir_all(&dir);

    let (mut app, sid) = app_with_goals(&[]);
    let id = app.store.add_milestone(1, "Core").unwrap();
    app.on_gate(
        sid,
        crate::milestones::GateResult {
            milestone: id,
            moved: false,
            check: "npm run build".into(),
            out: relay_core::milestones::outcome(Some(0), Gate::Build, ""),
        },
    );
    let ms = app.store.milestone(id).unwrap().unwrap();
    assert_eq!(ms.state, MsState::Unverified);
}

#[test]
fn a_gate_stops_adding_fixes_after_the_limit() {
    use relay_store::MsState;
    let (mut app, sid) = app_with_goals(&[]);
    let m = app.store.add_milestone(1, "Core").unwrap();
    app.store.set_milestone_gate(m, Some("false")).unwrap();
    app.store
        .set_milestone_state(m, MsState::Fixing, relay_core::milestones::MAX_FIXES, None)
        .unwrap();
    app.start_gate(m, sid);
    let ms = wait_gate(&mut app, m);
    assert_eq!(ms.state, MsState::NeedsYou);
    assert!(app.board(sid).goals().is_empty());
}

#[test]
fn a_command_that_cannot_start_leaves_the_milestone_unchecked() {
    let (mut app, sid) = app_with_goals(&[]);
    let m = app.store.add_milestone(1, "Core").unwrap();
    // The route is /tmp; a missing folder makes the spawn itself fail.
    let r = app.store.add_route(1, "/nonexistent/relay-test").unwrap();
    let other = app.store.add_session(r, "x", None).unwrap();
    app.store.set_milestone_gate(m, Some("true")).unwrap();
    app.start_gate(m, other);
    let ms = wait_gate(&mut app, m);
    assert_eq!(ms.state, relay_store::MsState::Unverified);
    assert!(app.board(sid).goals().is_empty() && app.board(other).goals().is_empty());
}

fn ms_window(app: App, size: egui::Vec2) -> Harness<'static, App> {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(crate::theme::install)
        .build_ui_state(
            |ui, app: &mut App| {
                egui::Frame::new()
                    .fill(crate::theme::CANVAS())
                    .inner_margin(16)
                    .show(ui, |ui| crate::milestones::show(app, ui));
            },
            app,
        );
    h.run();
    h
}

#[test]
#[ignore = "writes PNGs for a visual check"]
fn render_milestones() {
    use relay_store::MsState;
    // The repository root: a Rust project, so the Rust path and rules show.
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap();
    let rust_app = |goals: &[&str]| {
        let store = Store::in_memory().unwrap();
        let p = store.add_project("relay").unwrap();
        let r = store.add_route(p, &root.to_string_lossy()).unwrap();
        let sid = store.add_session(r, "claude 1", None).unwrap();
        let mut app = App::new(store);
        app.selected = Some(sid);
        for g in goals {
            let _ = app.board(sid).add_goal(g);
        }
        app.milestones_view.open = true;
        (app, sid)
    };
    let (app, _) = rust_app(&[]);
    let mut h = ms_window(app, egui::vec2(1000.0, 520.0));
    h.run();
    h.render()
        .expect("render")
        .save("../target/milestones-empty.png")
        .unwrap();

    let (mut app, sid) = rust_app(&[
        "Parse the config file",
        "Add the CLI flags",
        "Write the README section",
        "Tag v0.1.0",
    ]);
    let ids: Vec<i64> = app.board(sid).goals().iter().map(|g| g.id).collect();
    let names = ["Spec", "Core", "Tests", "Docs", "Release"];
    let ms: Vec<i64> = names
        .iter()
        .map(|n| app.store.add_milestone(1, n).unwrap())
        .collect();
    let set = |app: &mut App, i: usize, st, fixes, note: &str| {
        app.store
            .set_milestone_state(ms[i], st, fixes, Some(note))
            .unwrap();
    };
    set(
        &mut app,
        0,
        MsState::Passed,
        0,
        "cargo test --workspace passed",
    );
    set(
        &mut app,
        1,
        MsState::NeedsYou,
        2,
        "test config::parses_empty ... FAILED",
    );
    set(&mut app, 2, MsState::Checking, 0, "cargo test --workspace");
    set(
        &mut app,
        3,
        MsState::Unverified,
        0,
        "could not start `mdbook test`: No such file or directory",
    );
    app.store
        .set_milestone_gate(ms[3], Some("mdbook test"))
        .unwrap();
    for (i, m) in [(0, 1), (1, 1), (2, 2), (3, 4)] {
        app.store.assign_leg(sid, ids[i], Some(ms[m])).unwrap();
    }
    app.persist(sid);
    let mut h = ms_window(app, egui::vec2(1000.0, 760.0));
    h.run();
    h.render()
        .expect("render")
        .save("../target/milestones.png")
        .unwrap();

    let (mut app, sid) =
        rust_app(&["Parse the config file with a much longer leg text that cannot fit"]);
    let m = app.store.add_milestone(1, "Core").unwrap();
    let id = app.board(sid).goals()[0].id;
    app.store.assign_leg(sid, id, Some(m)).unwrap();
    app.persist(sid);
    let mut h = ms_window(app, egui::vec2(420.0, 520.0));
    h.run();
    h.render()
        .expect("render")
        .save("../target/milestones-narrow.png")
        .unwrap();
}

#[test]
#[ignore = "writes PNGs for a visual check"]
fn render_intro() {
    for step in 0..2 {
        let (mut app, _) = app_with_goals(&[]);
        crate::intro::open(&mut app);
        let mut h = window(app, egui::vec2(900.0, 560.0));
        for _ in 0..step {
            h.get_by_label("Next").click();
            h.run();
        }
        h.render()
            .expect("render")
            .save(format!("../target/intro-{step}.png"))
            .unwrap();
    }
}

#[test]
fn a_stacked_prompt_offers_send_now() {
    let (mut app, sid) = app_with_goals(&["running leg"]);
    let actions = app.board(sid).set_autorun(true);
    app.apply(sid, actions);
    app.tx
        .send(session::SessionEvent {
            session_id: sid,
            event: session::Incoming::Stacked("also fix the footer".into()),
        })
        .unwrap();
    // The running card's spinner keeps repainting, so step instead of run.
    let mut h = Harness::builder()
        .with_size(egui::vec2(360.0, 800.0))
        .with_context_setup(crate::theme::install)
        .build_ui_state(
            |ui, app: &mut App| {
                app.drain_events();
                board::show(app, ui);
            },
            app,
        );
    h.run_steps(3);
    h.get_by_label("Added to the queue");
    // The notice comes above the card, which offers the same.
    let first = h.get_all_by_label("Pass now").next();
    first.expect("the notice offers it").click();
    h.run_steps(3);
    // The prompt joins the running turn; the running leg keeps its goal.
    let doing = h.state_mut().board(sid).doing().map(|g| g.text.clone());
    assert_eq!(doing.as_deref(), Some("running leg"));
    // Done only once the transcript shows Claude took the prompt.
    use relay_core::engine::GoalStatus::{Done, Queued};
    let status = |h: &mut Harness<'_, App>| {
        let g = h.state_mut().board(sid).goals()[1].clone();
        (g.text, g.status, g.stacked)
    };
    assert_eq!(status(&mut h), ("also fix the footer".into(), Queued, true));
    let prompt = relay_core::transcript::TranscriptEvent::UserPrompt("also fix the footer".into());
    h.state()
        .tx
        .send(session::SessionEvent {
            session_id: sid,
            event: session::Incoming::Transcript(prompt),
        })
        .unwrap();
    h.run_steps(2);
    assert_eq!(status(&mut h), ("also fix the footer".into(), Done, true));
    assert!(h.query_by_label("Added to the queue").is_none());
}

#[test]
fn a_project_is_renamed_in_place_and_esc_keeps_the_old_name() {
    let (app, _) = app_with_goals(&[]);
    let mut h = Harness::builder()
        .with_size(egui::vec2(320.0, 600.0))
        .with_context_setup(crate::theme::install)
        .build_ui_state(|ui, app: &mut App| crate::sidebar::show(app, ui), app);
    h.run();
    let pid = h.state().store.projects().unwrap()[0].id;
    h.state_mut().ui_state.renaming = Some((pid, "Landing".into()));
    h.run();
    // The editor takes the row in place of the name.
    assert!(h.query_by_label("Double-click to rename").is_none());
    h.key_press(egui::Key::Enter);
    h.run();
    assert_eq!(h.state().store.projects().unwrap()[0].name, "Landing");
    h.state_mut().ui_state.renaming = Some((pid, "Nope".into()));
    h.run();
    h.key_press(egui::Key::Escape);
    h.run();
    assert_eq!(h.state().store.projects().unwrap()[0].name, "Landing");
    assert!(h.state().ui_state.renaming.is_none());
}

/// A terminal showing a URL, under a harness, and where its 7th cell is.
fn terminal_with_link() -> (Harness<'static, crate::term::Terminal>, egui::Pos2) {
    use crate::term::{Launch, Terminal};
    let launch = Launch {
        cwd: std::env::temp_dir(),
        program: Some((
            "sh".into(),
            vec![
                "-c".into(),
                "printf 'see https://example.com/x here'; sleep 10".into(),
            ],
        )),
        env: Default::default(),
    };
    let term = Terminal::spawn(&egui::Context::default(), launch, 96).unwrap();
    let mut h = Harness::builder()
        .with_size(egui::vec2(420.0, 240.0))
        .with_context_setup(crate::theme::install)
        .build_ui_state(
            |ui, t: &mut Terminal| {
                t.show(ui);
            },
            term,
        );
    await_screen(&h, "here");
    h.run();
    let cell_w = h
        .ctx
        .fonts_mut(|f| f.glyph_width(&egui::FontId::monospace(14.0), 'M'));
    (h, egui::pos2(8.0 + cell_w * 6.5, 16.0))
}

fn click_plain<S>(h: &mut Harness<'_, S>, at: egui::Pos2) {
    h.hover_at(at);
    h.run();
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        });
    }
    h.run();
}

#[test]
fn clicking_a_link_offers_to_open_or_copy_it() {
    let (mut h, on_link) = terminal_with_link();
    click_plain(&mut h, on_link);
    h.get_by_label("Open in browser");
    h.get_by_label("Copy link").click();
    h.step();
    let copied = h
        .output()
        .platform_output
        .commands
        .iter()
        .any(|c| matches!(c, egui::OutputCommand::CopyText(t) if t == "https://example.com/x"));
    assert!(copied, "Copy link copies the URL");
    h.run();
    assert!(
        h.query_by_label("Open in browser").is_none(),
        "the menu closes"
    );

    click_plain(&mut h, on_link);
    h.get_by_label("Open in browser");
    h.key_press(egui::Key::Escape);
    h.run();
    assert!(
        h.query_by_label("Open in browser").is_none(),
        "Esc closes it"
    );
}

/// Renders the link menu to `target/link-menu.png`.
#[test]
#[ignore = "renders with wgpu; run by hand"]
fn render_link_menu() {
    let (mut h, on_link) = terminal_with_link();
    h.hover_at(on_link);
    h.run();
    h.render()
        .expect("render")
        .save("../target/link-hover.png")
        .unwrap();
    click_plain(&mut h, on_link);
    h.render()
        .expect("render")
        .save("../target/link-menu.png")
        .unwrap();
}

/// Renders a long pasted leg (cut, then shown whole) and the send-mode tags
/// to `target/long-card*.png`.
#[test]
#[ignore = "renders with wgpu; run by hand"]
fn render_long_card() {
    let long = "Revisa toda la pagina web de punta a punta: el header, el footer, \
        los formularios de contacto y de suscripcion, la pagina de precios con sus \
        tres planes, el checkout completo con tarjeta y transferencia, los correos \
        que se envian despues de comprar, y deja una lista de todo lo que falle con \
        capturas y pasos para reproducirlo, ordenada de lo mas grave a lo menos";
    let (app, _) = app_with_goals(&["does it build?", long, "write the notes"]);
    let mut h = harness(app);
    h.render()
        .expect("render")
        .save("../target/long-card.png")
        .unwrap();
    h.get_by_label_contains("Show all").click();
    h.run();
    h.render()
        .expect("render")
        .save("../target/long-card-open.png")
        .unwrap();
}

/// Frames a window with starting shells may need to settle: each piece a shell
/// prints asks for another one, whenever it comes.
const SHELL_STEPS: u64 = 200;

/// Three projects with one shell each, in the order zeta, beta, alpha.
fn three_projects() -> (App, [i64; 3]) {
    let store = Store::in_memory().unwrap();
    let dir = std::env::temp_dir().to_string_lossy().into_owned();
    let ids = ["zeta", "beta", "alpha"].map(|name| {
        let p = store.add_project(name).unwrap();
        let r = store.add_route(p, &dir).unwrap();
        store.add_session(r, "shell", None).unwrap()
    });
    (App::new(store), ids)
}

/// The project names from top to bottom, as drawn.
fn shown_projects(h: &Harness<'_, App>) -> Vec<&'static str> {
    let mut rows = ["zeta", "beta", "alpha"].map(|n| (h.get_by_label(n).rect().top(), n));
    rows.sort_by(|a, b| a.0.total_cmp(&b.0));
    rows.map(|(_, n)| n).to_vec()
}

#[test]
fn projects_with_a_running_session_go_first_by_name() {
    let (app, [zeta, beta, _]) = three_projects();
    let mut h = picker_window(app);
    assert_eq!(shown_projects(&h), ["zeta", "beta", "alpha"], "saved order");
    let ctx = h.ctx.clone();
    h.state_mut().open_session(&ctx, beta);
    h.run();
    assert_eq!(shown_projects(&h), ["beta", "zeta", "alpha"]);
    h.state_mut().open_session(&ctx, zeta);
    h.run();
    assert_eq!(shown_projects(&h), ["beta", "zeta", "alpha"], "by name");
    h.state_mut().close_session(beta);
    h.run();
    assert_eq!(shown_projects(&h), ["zeta", "beta", "alpha"]);
    h.state_mut().close_session(zeta);
    h.run();
    assert_eq!(
        shown_projects(&h),
        ["zeta", "beta", "alpha"],
        "back as saved"
    );
}

/// Gives a session one leg finished `days` ago.
fn used(app: &mut App, sid: i64, days: i64) {
    use relay_core::engine::{Goal, GoalStatus, now_secs};
    let leg = Goal {
        id: 1,
        text: "old leg".into(),
        status: GoalStatus::Done,
        finished_at: Some(now_secs() - days * 24 * 3600),
        ..Goal::default()
    };
    app.store.save_goals(sid, &[leg]).unwrap();
}

#[test]
fn projects_nobody_used_for_days_fold_until_asked_for() {
    let (mut app, [zeta, beta, _]) = three_projects();
    used(&mut app, zeta, 10);
    used(&mut app, beta, 10);
    let mut h = picker_window(app);
    assert!(h.query_by_label("zeta").is_none() && h.query_by_label("beta").is_none());
    h.get_by_label("alpha");
    h.get_by_label("Inactive · 2").click();
    h.run();
    assert_eq!(shown_projects(&h), ["alpha", "zeta", "beta"]);
    h.get_by_label("Inactive · 2").click();
    h.run();
    assert!(h.query_by_label("zeta").is_none());
    // A search finds a folded one.
    h.state_mut().ui_state.filter = "zet".into();
    h.run();
    h.get_by_label("zeta");
    h.state_mut().ui_state.filter.clear();
    // Turned off, everything is where it was.
    h.state_mut()
        .store
        .set_setting("quiet_after_days", "0")
        .unwrap();
    h.run();
    assert_eq!(shown_projects(&h), ["zeta", "beta", "alpha"]);
}

#[test]
fn a_session_in_use_or_with_work_left_never_folds() {
    let (mut app, [zeta, beta, alpha]) = three_projects();
    used(&mut app, zeta, 10);
    used(&mut app, beta, 2);
    let folded = |app: &mut App| {
        let mut ids: Vec<i64> = crate::quiet::sessions(app).into_iter().collect();
        ids.sort_unstable();
        ids
    };
    // Two days is recent, and a session never used is new.
    assert_eq!(folded(&mut app), [zeta]);
    app.selected = Some(zeta);
    assert!(folded(&mut app).is_empty(), "on screen");
    app.selected = None;
    let _ = app.board(zeta).add_goal("still to do");
    assert!(folded(&mut app).is_empty(), "with a queued leg");
    let id = app.board(zeta).goals().last().unwrap().id;
    app.board(zeta).delete(id);
    assert_eq!(folded(&mut app), [zeta]);
    crate::quiet::touch(&mut app, zeta);
    assert!(folded(&mut app).is_empty(), "just used");
    used(&mut app, alpha, 30);
    app.boards.clear();
    assert_eq!(folded(&mut app), [alpha]);
}

/// Opens the menu of the first project's session row and clicks an item.
fn pick_in_session_menu(h: &mut Harness<'_, App>, item: &str) {
    let row = h.query_all_by_label_contains("shell: ").next().unwrap();
    row.click_secondary();
    h.run();
    h.get_by_label(item).click();
    h.run();
}

#[test]
fn a_session_moved_to_inactive_stays_there_until_brought_back() {
    let (mut app, [zeta, _, _]) = three_projects();
    // Folding on its own is off, and work is left: neither matters by hand.
    app.store.set_setting("quiet_after_days", "0").unwrap();
    let _ = app.board(zeta).add_goal("still to do");
    app.persist(zeta);
    let mut h = picker_window(app);
    pick_in_session_menu(&mut h, "Move to Inactive");
    assert!(h.query_by_label("zeta").is_none());
    h.get_by_label("beta");
    // It is kept: another start reads the same, with the leg still there.
    h.state_mut().boards.clear();
    h.get_by_label("Inactive · 1").click();
    h.run();
    assert_eq!(shown_projects(&h), ["beta", "alpha", "zeta"]);
    assert_eq!(h.state_mut().board(zeta).goals().len(), 1);
    let row = h.query_all_by_label_contains("shell: ").last().unwrap();
    row.click_secondary();
    h.run();
    h.get_by_label("Move out of Inactive").click();
    h.run();
    assert_eq!(shown_projects(&h), ["zeta", "beta", "alpha"]);
    assert!(h.query_by_label("Inactive · 1").is_none());
}

#[test]
fn moving_an_open_session_to_inactive_stops_it_and_opening_brings_it_back() {
    let (app, [zeta, _, _]) = three_projects();
    let mut h = picker_window(app);
    let ctx = h.ctx.clone();
    h.state_mut().open_session(&ctx, zeta);
    h.run();
    pick_in_session_menu(&mut h, "Stop and move to Inactive");
    let app = h.state_mut();
    assert!(!app.is_live(zeta) && app.selected.is_none());
    assert_eq!(app.store.setting(crate::LAST_SESSION).unwrap(), None);
    assert!(crate::quiet::sessions(app).contains(&zeta));
    app.open_session(&ctx, zeta);
    assert!(app.is_live(zeta) && !crate::quiet::sessions(app).contains(&zeta));
    // Stopped again, it is a session just used: not set aside any more.
    app.close_session(zeta);
    app.selected = None;
    assert!(!crate::quiet::sessions(app).contains(&zeta));
}

#[test]
fn a_session_unused_for_days_can_be_brought_back_without_opening() {
    let (mut app, [zeta, _, _]) = three_projects();
    used(&mut app, zeta, 10);
    assert!(crate::quiet::sessions(&mut app).contains(&zeta));
    crate::quiet::bring_back(&mut app, zeta);
    assert!(!crate::quiet::sessions(&mut app).contains(&zeta) && !app.is_live(zeta));
}

#[test]
#[ignore = "renders with wgpu; run by hand"]
fn render_move_to_inactive() {
    let (app, _) = three_projects();
    let mut h = picker_window(app);
    let row = h.query_all_by_label_contains("shell: ").next().unwrap();
    row.click_secondary();
    h.run();
    let shot = |h: &mut Harness<'_, App>, name: &str| {
        let path = format!("../target/inactive-{name}.png");
        h.render().unwrap().save(path).unwrap();
    };
    shot(&mut h, "menu");
    h.get_by_label("Move to Inactive").click();
    h.run();
    shot(&mut h, "folded");
    h.get_by_label("Inactive · 1").click();
    h.run();
    h.query_all_by_label_contains("shell: ")
        .last()
        .unwrap()
        .click_secondary();
    h.run();
    shot(&mut h, "back");
}

#[test]
#[ignore = "renders with wgpu; run by hand"]
fn render_chat_quiet() {
    let (mut store, a) = busy_day();
    for (name, legs) in [("mcp-migration", 4), ("innovation", 9), ("improves", 2)] {
        let p = store.add_project(name).unwrap();
        let r = store.add_route(p, "/tmp").unwrap();
        let sid = store.add_session(r, "claude 1", Some(name)).unwrap();
        let old = relay_core::engine::now_secs() - legs * 24 * 3600;
        let leg = relay_core::engine::Goal {
            id: 1,
            status: relay_core::engine::GoalStatus::Done,
            finished_at: Some(old),
            ..Default::default()
        };
        store.save_goals(sid, &[leg]).unwrap();
    }
    let mut app = App::new(store);
    app.selected = Some(a);
    let mut h = big_window(app);
    h.render()
        .unwrap()
        .save("../target/chat-q-folded.png")
        .unwrap();
    h.get_by_label("Inactive · 2").click();
    h.run();
    h.render()
        .unwrap()
        .save("../target/chat-q-open.png")
        .unwrap();
}

#[test]
fn moving_a_resting_project_leaves_the_active_ones_where_they_were_saved() {
    let (app, [_, beta, _]) = three_projects();
    let mut h = picker_window(app);
    let ctx = h.ctx.clone();
    h.state_mut().open_session(&ctx, beta);
    h.run();
    // Shown: beta (active), zeta, alpha. Move alpha above zeta.
    let alpha = h.get_by_label("alpha").rect().center();
    h.hover_at(alpha);
    h.run();
    let menu = h
        .get_all_by_label("⋯")
        .map(|n| n.rect().center())
        .min_by(|a, b| (a.y - alpha.y).abs().total_cmp(&(b.y - alpha.y).abs()))
        .unwrap();
    click_plain(&mut h, menu);
    h.get_by_label("Move up").click();
    h.run();
    assert_eq!(shown_projects(&h), ["beta", "alpha", "zeta"]);
    h.state_mut().close_session(beta);
    let saved = h.state().store.projects().unwrap();
    let saved: Vec<_> = saved.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(saved, ["alpha", "beta", "zeta"]);
}

#[test]
fn a_double_click_launches_only_the_session_under_it() {
    let (app, [zeta, beta, alpha]) = three_projects();
    let mut h = Harness::builder()
        .with_max_steps(SHELL_STEPS)
        .with_size(egui::vec2(280.0, 520.0))
        .with_step_dt(0.05)
        .with_context_setup(crate::theme::install)
        .build_ui_state(|ui, app: &mut App| crate::sidebar::show(app, ui), app);
    h.run();
    // The session row sits right under its project's name.
    let row = h.get_by_label("beta").rect().center() + egui::vec2(20.0, 26.0);
    h.hover_at(row);
    h.run();
    for _ in 0..2 {
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton {
                pos: row,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
        }
        h.step();
    }
    h.run();
    assert!(h.state().is_live(beta), "the click launches it");
    assert!(
        !h.state().is_live(zeta),
        "the row that took its place stays off"
    );
    assert!(!h.state().is_live(alpha));
    h.state_mut().close_session(beta);
}

/// Renders the sidebar with a finished queue and one in progress to
/// `target/sidebar-status.png`.
#[test]
#[ignore = "renders with wgpu; run by hand"]
fn render_sidebar_status() {
    use relay_core::engine::{Goal, GoalStatus};
    let mut store = Store::in_memory().unwrap();
    let p = store.add_project("relay").unwrap();
    let r = store.add_route(p, "/tmp").unwrap();
    let done = store.add_session(r, "claude 1", None).unwrap();
    let busy = store.add_session(r, "claude 2", None).unwrap();
    let goal = |id, status| Goal {
        id,
        text: format!("leg {id}"),
        status,
        ..Goal::default()
    };
    let all_done: Vec<Goal> = (1..=3).map(|i| goal(i, GoalStatus::Done)).collect();
    store.save_goals(done, &all_done).unwrap();
    let half = [goal(1, GoalStatus::Done), goal(2, GoalStatus::Queued)];
    store.save_goals(busy, &half).unwrap();
    let app = App::new(store);
    let mut h = Harness::builder()
        .with_size(egui::vec2(280.0, 260.0))
        .with_context_setup(crate::theme::install)
        .build_ui_state(|ui, app: &mut App| crate::sidebar::show(app, ui), app);
    h.run();
    h.render()
        .expect("render")
        .save("../target/sidebar-status.png")
        .unwrap();
}

fn picker_window(app: App) -> Harness<'static, App> {
    let mut h = Harness::builder()
        .with_max_steps(SHELL_STEPS)
        .with_size(egui::vec2(700.0, 520.0))
        .with_context_setup(crate::theme::install)
        .build_ui_state(|ui, app: &mut App| crate::sidebar::show(app, ui), app);
    h.run();
    h
}

#[test]
fn earlier_conversations_are_added_only_when_picked() {
    let (mut app, sid) = app_with_goals(&[]);
    let route = app.store.session(sid).unwrap().unwrap().route_id;
    app.ui_state.past = Some(crate::resume::Picker::sample(route));
    let mut h = picker_window(app);
    let before = h.state().store.sessions(route).unwrap().len();
    h.key_press(egui::Key::Enter);
    h.run();
    assert!(
        h.state().ui_state.past.is_some(),
        "Enter does not answer it"
    );
    h.get_by_label("Fix the sensor readings").click();
    h.run();
    h.get_by_label("Add conversation").click();
    h.run();
    let sessions = h.state().store.sessions(route).unwrap();
    assert_eq!(sessions.len(), before + 1, "only the picked one");
    let added = sessions.last().unwrap();
    assert_eq!(added.claude_id.as_deref(), Some("u2"));
    assert!(
        !h.state().is_live(added.id),
        "nothing launches until clicked"
    );
    assert!(h.state().ui_state.past.is_none());
}

/// Renders the earlier-conversations picker to `target/picker.png`.
#[test]
#[ignore = "renders with wgpu; run by hand"]
fn render_picker() {
    let (mut app, sid) = app_with_goals(&[]);
    let route = app.store.session(sid).unwrap().unwrap().route_id;
    app.ui_state.past = Some(crate::resume::Picker::sample(route));
    let mut h = picker_window(app);
    h.get_by_label("Weekly deliveries").click();
    h.run();
    h.render()
        .expect("render")
        .save("../target/picker.png")
        .unwrap();
}

#[test]
fn a_long_finished_leg_keeps_the_legs_panel_on_screen() {
    use relay_core::engine::{Goal, GoalStatus};
    let mut store = Store::in_memory().unwrap();
    let p = store.add_project("p").unwrap();
    let r = store.add_route(p, "/tmp").unwrap();
    let sid = store.add_session(r, "s", None).unwrap();
    let long = "revisa todo el sitio ".repeat(30);
    let done = Goal {
        id: 1,
        text: long,
        status: GoalStatus::Done,
        ..Goal::default()
    };
    store.save_goals(sid, &[done]).unwrap();
    store
        .set_setting(crate::LAST_SESSION, &sid.to_string())
        .unwrap();
    let app = App::new(store);
    let mut h = Harness::builder()
        .with_size(egui::vec2(1400.0, 700.0))
        .build_eframe(|cc| {
            crate::theme::install(&cc.egui_ctx);
            app
        });
    h.run();
    // The panel's checkbox must sit inside the window, right of the terminal
    // (an overflowing card used to push the panel off and under it).
    // The terminal area must end where the legs panel starts: its centered
    // button shows where egui thinks that area is.
    let auto = h.get_by_label("Auto-pass").rect();
    let launch = h.get_by_label("Launch session").rect();
    let terminal_right = 2.0 * launch.center().x - 230.0;
    assert!(
        terminal_right < auto.left(),
        "the terminal area runs under the legs panel: {launch:?} vs {auto:?}"
    );
}

/// A store with a busy day: two sessions in one folder that edited the same
/// file, five finished legs, and enough sessions for the sidebar filter.
fn busy_day() -> (Store, i64) {
    use relay_core::engine::{Goal, GoalStatus, now_secs};
    let mut store = Store::in_memory().unwrap();
    let p = store.add_project("relay").unwrap();
    let r = store.add_route(p, "/tmp").unwrap();
    let a = store.add_session(r, "backend", Some("u-a")).unwrap();
    let b = store.add_session(r, "frontend", Some("u-b")).unwrap();
    let q = store.add_project("notes").unwrap();
    let r2 = store.add_route(q, "/home").unwrap();
    for n in ["notes", "reviews", "mail", "docs"] {
        store.add_session(r2, n, Some(n)).unwrap();
    }
    let now = now_secs();
    let done = |id: i64, text: &str, files: &[&str]| Goal {
        id,
        text: text.into(),
        status: GoalStatus::Done,
        started_at: Some(now - 3600 + id * 300),
        finished_at: Some(now - 3000 + id * 300),
        files: files.iter().map(|f| f.to_string()).collect(),
        summary: Some("Done and tested.".into()),
        ..Goal::default()
    };
    let legs: Vec<Goal> = (1..=5)
        .map(|i| {
            done(
                i,
                &format!("leg number {i} of the day"),
                &["/tmp/src/api.rs", "/tmp/src/db.rs"],
            )
        })
        .chain([Goal {
            id: 6,
            text: "add the login endpoint".into(),
            status: GoalStatus::Queued,
            ..Goal::default()
        }])
        .collect();
    store.save_goals(a, &legs).unwrap();
    store
        .save_goals(
            b,
            &[done(
                1,
                "wire the login form",
                &["/tmp/src/api.rs", "/tmp/web/login.tsx"],
            )],
        )
        .unwrap();
    store
        .set_setting(crate::LAST_SESSION, &a.to_string())
        .unwrap();
    (store, a)
}

fn big_window(app: App) -> Harness<'static, App> {
    let mut h = Harness::builder()
        .with_size(egui::vec2(1400.0, 800.0))
        .build_eframe(|cc| {
            crate::theme::install(&cc.egui_ctx);
            app
        });
    h.run();
    h
}

#[test]
#[ignore = "renders with wgpu; run by hand"]
fn render_new_improvements() {
    let (store, a) = busy_day();
    let mut app = App::new(store);
    app.selected = Some(a);
    let mut h = big_window(app);
    h.render().unwrap().save("../target/busy-day.png").unwrap();

    h.state_mut().overview = true;
    h.run();
    h.render().unwrap().save("../target/heat.png").unwrap();
    h.state_mut().overview = false;

    let plan = serde_json::json!({"goal": "Migrate the API to Axum", "milestones": [
        {"name": "Spec of current behavior", "legs": ["every endpoint has a recorded request and response"]},
        {"name": "Port 1:1", "gate": "cargo test --workspace", "legs": ["each endpoint answers the recorded requests the same", "errors keep their status codes"]},
        {"name": "Load tests", "legs": ["p95 under 50 ms at 200 rps"]}
    ]});
    h.state_mut()
        .plans
        .add(crate::plan::parse(a, &plan).unwrap());
    h.run();
    h.render().unwrap().save("../target/plan.png").unwrap();
    h.state_mut()
        .plans
        .add(crate::plan::parse(a, &plan).unwrap());
    h.state_mut().plans.review();
    h.run();
    h.render().unwrap().save("../target/plans.png").unwrap();
    while h.state_mut().plans.take(0).is_some() {}

    let rep = h.state_mut().build_report(0);
    h.state_mut().shift_report = Some(rep);
    h.run();
    h.render().unwrap().save("../target/shift.png").unwrap();
}

#[test]
fn a_plan_is_queued_only_after_approval() {
    let (store, a) = busy_day();
    let mut app = App::new(store);
    let before = app.board(a).goals().len();
    let plan = serde_json::json!({"milestones": [{"name": "Spec", "legs": ["x one", "x two"]}]});
    let mut d = crate::plan::parse(a, &plan).unwrap();
    assert_eq!(app.board(a).goals().len(), before, "a draft queues nothing");
    d.steps[0].legs[1].1 = false;
    app.approve_plan(&d);
    let goals = app.board(a).goals();
    assert_eq!(goals.len(), before + 1, "only the kept leg is queued");
    assert_eq!(goals.last().unwrap().text, "x one");
}

/// Clicking outside the dialog used to throw the plan away.
#[test]
fn a_plan_closed_unapproved_comes_back_from_the_top_bar() {
    let (store, a) = busy_day();
    let mut app = App::new(store);
    app.selected = Some(a);
    let before = app.board(a).goals().len();
    let plan = |goal: &str| {
        let v = serde_json::json!({"goal": goal, "milestones": [{"name": "Spec", "legs": [goal]}]});
        crate::plan::parse(a, &v).unwrap()
    };
    app.plans.add(plan("first plan"));
    let mut h = big_window(app);
    let outside = egui::pos2(5.0, 795.0);
    for pressed in [true, false] {
        h.event(egui::Event::PointerMoved(outside));
        h.event(egui::Event::PointerButton {
            pos: outside,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        });
    }
    h.run();
    assert!(h.query_by_label("Claude proposes a plan").is_none());
    assert_eq!(h.state().plans.len(), 1, "closing keeps the plan");
    h.get_by_label("Review plan").click();
    h.run();
    h.get_by_label("Later").click();
    h.run();

    // A second plan opens itself; with two, the button lists both.
    h.state_mut().plans.add(plan("second plan"));
    h.run();
    h.get_by_label("Later").click();
    h.run();
    h.get_by_label("Review 2 plans").click();
    h.run();
    h.get_by_label("first plan");
    h.get_by_label("second plan");
    h.get_all_by_label("Review").nth(1).unwrap().click();
    h.run();
    h.get_by_label("Approve and queue 1 legs").click();
    h.run();
    let goals = h.state_mut().board(a).goals().to_vec();
    assert_eq!(goals.len(), before + 1);
    assert_eq!(goals.last().unwrap().text, "second plan");
    h.get_by_label("Plans waiting for you");
    assert_eq!(h.state().plans.len(), 1, "the other plan still waits");
}

#[test]
fn sessions_sharing_a_file_are_flagged() {
    let (store, a) = busy_day();
    let mut app = App::new(store);
    let goals = app.board(a).goals().to_vec();
    let shared = crate::board::overlaps(&mut app, a, &goals);
    assert_eq!(shared.len(), 1);
    assert!(shared[0].0.ends_with("api.rs"));
}

#[test]
fn a_hand_off_reaches_the_other_session_as_a_prompt() {
    let (store, a) = busy_day();
    let mut app = App::new(store);
    let b = a + 1;
    crate::board::run_action(&mut app, a, crate::board::CardAction::HandOff(5, b));
    let last = app.board(b).goals().last().unwrap().clone();
    assert!(
        last.text.contains("leg number 5 of the day"),
        "{}",
        last.text
    );
    assert!(last.text.contains("Done and tested."));
    assert!(last.sends_as_prompt());
}

#[test]
fn undoing_a_leg_resets_its_folder_and_queues_it_again() {
    use relay_core::engine::{Goal, GoalStatus};
    let dir = std::env::temp_dir().join(format!("relay-undo-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let git = |args: &[&str]| {
        assert!(
            std::process::Command::new("git")
                .arg("-C")
                .arg(&dir)
                .args(args)
                .status()
                .unwrap()
                .success()
        );
    };
    git(&["init", "-q"]);
    std::fs::write(dir.join("a.txt"), "before").unwrap();
    git(&["add", "."]);
    git(&[
        "-c",
        "user.email=t@e",
        "-c",
        "user.name=t",
        "commit",
        "-qm",
        "one",
    ]);
    let mut store = Store::in_memory().unwrap();
    let p = store.add_project("p").unwrap();
    let r = store.add_route(p, dir.to_str().unwrap()).unwrap();
    let sid = store.add_session(r, "s", None).unwrap();
    let leg = Goal {
        id: 1,
        text: "change a".into(),
        status: GoalStatus::Done,
        ..Goal::default()
    };
    store.save_goals(sid, &[leg]).unwrap();
    let snap = crate::rewind::snapshot(&dir).unwrap();
    store
        .set_setting(&crate::rewind::key(sid, 1), &snap.to_text())
        .unwrap();
    std::fs::write(dir.join("a.txt"), "after").unwrap();
    let mut app = App::new(store);
    crate::board::run_action(&mut app, sid, crate::board::CardAction::Rewind(1));
    assert_eq!(app.error, None);
    assert_eq!(
        std::fs::read_to_string(dir.join("a.txt")).unwrap(),
        "before"
    );
    let queued = app
        .board(sid)
        .goals()
        .iter()
        .filter(|g| g.status == GoalStatus::Queued)
        .count();
    assert_eq!(queued, 1, "the leg is queued again");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_notify_toggle_is_saved() {
    let (store, _) = busy_day();
    let app = App::new(store);
    let mut h = big_window(app);
    assert!(!h.state().notify_needs_only());
    h.get_by_label("Settings").click();
    h.run();
    h.get_by_label("Notify only when Claude needs you").click();
    h.run();
    assert!(h.state().notify_needs_only());
}

#[test]
fn ctrl_shift_k_focuses_the_sidebar_filter() {
    let store = Store::in_memory().unwrap();
    let p = store.add_project("p").unwrap();
    let r = store.add_route(p, "/tmp").unwrap();
    store.add_session(r, "s", None).unwrap();
    let mut h = big_window(App::new(store));
    let inputs = |h: &Harness<'_, App>| {
        h.query_all_by_role(egui::accesskit::Role::TextInput)
            .count()
    };
    assert_eq!(inputs(&h), 0, "no filter with one session");
    h.key_press_modifiers(
        egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
        egui::Key::K,
    );
    h.run();
    assert_eq!(inputs(&h), 1);
    assert!(h.get_by_role(egui::accesskit::Role::TextInput).is_focused());
}

/// Renders the update button in the top bar and the update row in the
/// sidebar menu while a newer release waits.
#[test]
#[ignore = "writes a screenshot to target/; run by hand"]
fn render_update_available() {
    let db = std::env::temp_dir().join(format!("relay-update-{}.db", std::process::id()));
    let _ = std::fs::remove_file(&db);
    let sid = {
        let store = Store::open(&db).unwrap();
        let p = store.add_project("relay").unwrap();
        let r = store
            .add_route(p, &std::env::temp_dir().to_string_lossy())
            .unwrap();
        store.add_session(r, "shell", None).unwrap()
    };
    let path = db.clone();
    let mut h = Harness::builder()
        .with_size(egui::vec2(1200.0, 520.0))
        .with_context_setup(crate::theme::install)
        .build_eframe(move |_| App::new(Store::open(&path).unwrap()));
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    app.open_session(&ctx, sid);
    app.update.set(crate::update::Status::Available {
        tag: "v0.2.2".into(),
        url: String::new(),
        size: 1,
        sha256: None,
    });
    h.run_steps(3);
    assert!(h.query_by_label("Update to v0.2.2").is_some());
    h.get_by_label("Settings").click();
    h.run_steps(3);
    assert!(h.query_by_label("Install v0.2.2").is_some());
    h.render()
        .expect("render")
        .save("../target/update-available.png")
        .unwrap();
    let _ = std::fs::remove_file(&db);
}

/// Hovering a project's name shows its "⋯", without clicking anything first.
#[test]
fn project_dots_show_on_hover() {
    let db = std::env::temp_dir().join(format!("relay-dots-{}.db", std::process::id()));
    let _ = std::fs::remove_file(&db);
    {
        let store = Store::open(&db).unwrap();
        let p = store.add_project("dotsproject").unwrap();
        let r = store.add_route(p, "/usr").unwrap();
        store.add_session(r, "shell", None).unwrap();
    }
    let path = db.clone();
    let mut h = Harness::builder()
        .with_size(egui::vec2(1300.0, 600.0))
        .with_context_setup(crate::theme::install)
        .build_eframe(move |_| App::new(Store::open(&path).unwrap()));
    h.run_steps(2);
    let before = h.query_all_by_label("⋯").count();
    h.get_by_label("dotsproject").hover();
    h.run_steps(3);
    let after = h.query_all_by_label("⋯").count();
    assert_eq!(after, before + 1, "hovering the project row shows its ⋯");
    // The empty right side of the row, where the ⋯ sits, shows it too.
    h.event(egui::Event::PointerMoved(egui::pos2(0.0, 590.0)));
    h.run_steps(3);
    assert_eq!(h.query_all_by_label("⋯").count(), before);
    let name = h.get_by_label("dotsproject").rect();
    h.event(egui::Event::PointerMoved(egui::pos2(
        name.right() + 90.0,
        name.center().y,
    )));
    h.run_steps(3);
    assert_eq!(
        h.query_all_by_label("⋯").count(),
        before + 1,
        "hovering the row's right side shows its ⋯"
    );
    let _ = std::fs::remove_file(&db);
}

/// A terminal printing 500 lines, for the scroll tests.
fn scrolled_terminal() -> egui_kittest::Harness<'static, crate::term::Terminal> {
    use crate::term::{Launch, Terminal};
    let launch = Launch {
        cwd: std::env::temp_dir(),
        program: Some(("sh".into(), vec!["-c".into(), "seq 1 500; sleep 30".into()])),
        env: Default::default(),
    };
    let ctx = egui::Context::default();
    let term = Terminal::spawn(&ctx, launch, 98).unwrap();
    let mut h = Harness::builder()
        .with_size(egui::vec2(400.0, 300.0))
        .with_context_setup(crate::theme::install)
        .build_ui_state(
            |ui, t: &mut Terminal| {
                t.show(ui);
            },
            term,
        );
    h.run_steps(2);
    await_screen(&h, "500");
    h.run_steps(2);
    h
}

/// A trackpad sends a fraction of a line per event (macOS): those add up
/// to a scroll instead of each rounding to nothing.
#[test]
fn small_trackpad_scrolls_add_up() {
    let mut h = scrolled_terminal();
    h.event(egui::Event::PointerMoved(egui::pos2(150.0, 150.0)));
    for _ in 0..30 {
        h.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, 3.0),
            modifiers: egui::Modifiers::NONE,
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Trackpad,
        });
        h.step();
    }
    h.run_steps(20);
    assert!(
        h.state().display_offset() >= 3,
        "offset {}",
        h.state().display_offset()
    );
}

/// Clicking the top of the scroll bar jumps to the oldest lines; the bottom
/// returns to the live screen.
#[test]
fn scrollbar_click_jumps() {
    let mut h = scrolled_terminal();
    // The harness Ui has an 8 px margin; the bar is the last 10 px inside it.
    let x = 400.0 - 8.0 - 5.0;
    h.event(egui::Event::PointerMoved(egui::pos2(x, 10.0)));
    h.step();
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton {
            pos: egui::pos2(x, 10.0),
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        });
        h.step();
    }
    h.run_steps(2);
    let top = h.state().display_offset();
    assert!(top > 400, "offset after clicking the top: {top}");
    let y = 300.0 - 10.0;
    h.event(egui::Event::PointerMoved(egui::pos2(x, y)));
    h.step();
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton {
            pos: egui::pos2(x, y),
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        });
        h.step();
    }
    h.run_steps(2);
    assert_eq!(h.state().display_offset(), 0);
}

/// Runs `setup` in a raw shell that records its input, scrolls the wheel
/// up over the terminal and returns what the program received.
fn wheel_input(setup: &str, tag: &str, back: i32) -> String {
    use crate::term::{Launch, Terminal};
    let out = std::env::temp_dir().join(format!("relay-wheel-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_file(&out);
    let script = format!(
        "stty raw -echo; {setup}; printf ready; cat > {}",
        out.display()
    );
    let launch = Launch {
        cwd: std::env::temp_dir(),
        program: Some(("sh".into(), vec!["-c".into(), script])),
        env: Default::default(),
    };
    let ctx = egui::Context::default();
    let term = Terminal::spawn(&ctx, launch, 97).unwrap();
    let mut h = Harness::builder()
        .with_size(egui::vec2(400.0, 300.0))
        .with_context_setup(crate::theme::install)
        .build_ui_state(
            |ui, t: &mut Terminal| {
                t.show(ui);
            },
            term,
        );
    h.run_steps(2);
    await_screen(&h, "ready");
    h.run_steps(2);
    h.state().scroll_back(back);
    h.run_steps(2);
    h.event(egui::Event::PointerMoved(egui::pos2(100.0, 100.0)));
    for _ in 0..10 {
        h.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, 20.0),
            modifiers: egui::Modifiers::NONE,
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Trackpad,
        });
        h.step();
    }
    h.run_steps(20);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    let mut got = String::new();
    while std::time::Instant::now() < deadline {
        got = std::fs::read_to_string(&out).unwrap_or_default();
        if !got.is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let _ = std::fs::remove_file(&out);
    got
}

/// A full-screen program that asked for the mouse (Claude Code's fullscreen
/// view) gets wheel events, not arrow keys it would read as prompt history.
#[test]
fn wheel_reaches_a_mouse_aware_program() {
    let got = wheel_input("printf '\\033[?1049h\\033[?1000h\\033[?1006h'", "mouse", 0);
    assert!(got.starts_with("\x1b[<64;"), "got {got:?}");
    assert!(!got.contains("\x1b[A"), "no arrow keys: {got:?}");
}

/// A view left scrolled back through history does not keep the wheel from
/// an open /btw panel: the wheel still goes to Claude.
#[test]
fn wheel_scrolls_the_btw_panel_from_a_view_scrolled_back() {
    let got = wheel_input(
        "seq 1 200 | tr '\\n' ' ' | fold -w 30 | sed 's/$/\\r/'; printf 'esc to go back\\r\\n'",
        "btw-back",
        5,
    );
    assert!(got.starts_with("\x1b[<64;"), "got {got:?}");
}

/// Claude Code's /btw panel never asks for the mouse, yet scrolls its answer
/// on SGR wheel events: with the panel on screen the wheel goes to Claude,
/// not to Relay's scrollback.
#[test]
fn wheel_scrolls_the_btw_panel() {
    let got = wheel_input("printf 'Ask a side question\\r\\n'", "btw", 0);
    assert!(got.starts_with("\x1b[<64;"), "got {got:?}");
    assert!(!got.contains("\x1b[A"), "no arrow keys: {got:?}");
}

/// Sessions run Claude Code's classic renderer, whose output reaches the
/// scrollback, even over a saved `/tui fullscreen`; only a renderer variable
/// in Relay's own environment is kept.
#[test]
fn claude_starts_classic_unless_a_variable_says_otherwise() {
    use crate::classic_renderer;
    assert_eq!(
        classic_renderer(|_| false),
        Some(("CLAUDE_CODE_NO_FLICKER", "0"))
    );
    assert_eq!(classic_renderer(|k| k == "CLAUDE_CODE_NO_FLICKER"), None);
    assert_eq!(
        classic_renderer(|k| k == "CLAUDE_CODE_DISABLE_ALTERNATE_SCREEN"),
        None
    );
}

/// The Projects ⋯ settings menu stays open while it is used, so "Check for
/// updates" and then "Install" take two clicks, not a reopen in between.
#[test]
fn settings_menu_stays_open_on_clicks_inside() {
    let db = std::env::temp_dir().join(format!("relay-menu-{}.db", std::process::id()));
    let _ = std::fs::remove_file(&db);
    {
        let store = Store::open(&db).unwrap();
        store.add_project("menuproject").unwrap();
    }
    let path = db.clone();
    let mut h = Harness::builder()
        .with_size(egui::vec2(1300.0, 600.0))
        .with_context_setup(crate::theme::install)
        .build_eframe(move |_| App::new(Store::open(&path).unwrap()));
    h.run_steps(2);
    h.get_by_label("Settings").click();
    h.run_steps(3);
    h.get_by_label("Check for updates daily").click();
    h.run_steps(3);
    assert!(
        h.query_by_label("Check for updates daily").is_some(),
        "the menu closed after a click inside it"
    );
    h.get_by_label("menuproject").click();
    h.run_steps(3);
    assert!(
        h.query_by_label("Check for updates daily").is_none(),
        "a click outside closes it"
    );
    let _ = std::fs::remove_file(&db);
}

/// A queued card sent with Pass now shows that it is on its way, with no
/// button to send it a second time.
#[test]
fn a_passed_card_shows_sent_instead_of_pass_now() {
    let (mut app, sid) = app_with_goals(&["running leg", "second leg"]);
    let actions = app.board(sid).set_autorun(true);
    app.apply(sid, actions);
    let second = app.board(sid).goals()[1].id;
    let mut h = Harness::builder()
        .with_size(egui::vec2(360.0, 800.0))
        .with_context_setup(crate::theme::install)
        .build_ui_state(
            |ui, app: &mut App| {
                board::show(app, ui);
            },
            app,
        );
    h.run_steps(3);
    let _ = h.state_mut().board(sid).send_goal_now(second);
    h.run_steps(3);
    assert!(
        h.query_by_label("Sent · waiting for Claude to take it")
            .is_some()
    );
    assert!(h.query_by_label("Pass now").is_none());
}

/// Renders the sidebar scrolled to its end to `target/sidebar-end.png`, to
/// see the room under the last session.
#[test]
#[ignore = "renders with wgpu; run by hand"]
fn render_sidebar_scrolled_to_end() {
    let db = std::env::temp_dir().join(format!("relay-end-{}.db", std::process::id()));
    let _ = std::fs::remove_file(&db);
    {
        let store = Store::open(&db).unwrap();
        for n in 0..12 {
            let p = store.add_project(&format!("project-{n}")).unwrap();
            let r = store.add_route(p, "/usr").unwrap();
            store.add_session(r, "shell", None).unwrap();
        }
    }
    let path = db.clone();
    let mut h = Harness::builder()
        .with_size(egui::vec2(1300.0, 500.0))
        .with_context_setup(crate::theme::install)
        .wgpu()
        .build_eframe(move |_| App::new(Store::open(&path).unwrap()));
    h.run_steps(2);
    h.event(egui::Event::PointerMoved(egui::pos2(120.0, 300.0)));
    for _ in 0..40 {
        h.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, -200.0),
            modifiers: egui::Modifiers::NONE,
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Trackpad,
        });
        h.step();
    }
    h.run_steps(10);
    h.render()
        .expect("render")
        .save("../target/sidebar-end.png")
        .unwrap();
    let _ = std::fs::remove_file(&db);
}

/// With a real Claude Code: ask a long /btw question, then the wheel over
/// the terminal must scroll the panel's answer.
#[test]
#[ignore = "runs a real claude session; run by hand"]
fn wheel_scrolls_a_real_btw_panel() {
    use crate::term::{Launch, Terminal};
    let dir = std::env::var("RELAY_BTW_DIR").map_or_else(|_| std::env::temp_dir(), Into::into);
    let mut env = std::collections::HashMap::new();
    env.insert("CLAUDE_CODE_NO_FLICKER".to_string(), "0".to_string());
    let launch = Launch {
        cwd: dir,
        program: Some(("claude".into(), vec![])),
        env,
    };
    let ctx = egui::Context::default();
    let term = Terminal::spawn(&ctx, launch, 98).unwrap();
    let mut h = Harness::builder()
        .with_size(egui::vec2(1000.0, 600.0))
        .with_context_setup(crate::theme::install)
        .build_ui_state(
            |ui, t: &mut Terminal| {
                t.show(ui);
            },
            term,
        );
    let wait_for = |h: &mut Harness<'_, Terminal>, what: &str, secs: u64| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(secs);
        while std::time::Instant::now() < deadline {
            h.run_steps(2);
            if h.state().screen_text().contains(what) {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(300));
        }
        false
    };
    assert!(wait_for(&mut h, "❯", 30), "{}", h.state().screen_text());
    h.state()
        .write(b"/btw list 60 numbered one-line facts about the sea, nothing else");
    std::thread::sleep(std::time::Duration::from_millis(500));
    h.state().write(b"\r");
    assert!(
        wait_for(&mut h, " more", 120),
        "{}",
        h.state().screen_text()
    );
    std::thread::sleep(std::time::Duration::from_secs(2));
    h.run_steps(3);
    let before = h.state().screen_text();
    eprintln!("BEFORE\n{before}");
    h.event(egui::Event::PointerMoved(egui::pos2(300.0, 300.0)));
    for _ in 0..10 {
        h.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, -40.0),
            modifiers: egui::Modifiers::NONE,
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Trackpad,
        });
        h.step();
    }
    std::thread::sleep(std::time::Duration::from_secs(1));
    h.run_steps(5);
    let after = h.state().screen_text();
    eprintln!("AFTER\n{after}");
    h.state().write(b"\x1b");
    assert_ne!(before, after, "the wheel scrolled the /btw answer");
}

/// A long queue thins the leg strip instead of running it over the wordmark:
/// every widget of the bar stays right of where the wordmark ends.
#[test]
fn many_legs_do_not_overlap_the_wordmark() {
    let names: Vec<String> = (0..39).map(|i| format!("leg {i}")).collect();
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    for width in [1100.0, 1900.0] {
        let (mut app, sid) = app_with_goals(&refs);
        let _ = app.board(sid);
        let mut bar = Harness::builder()
            .with_size(egui::vec2(width, 48.0))
            .with_context_setup(crate::theme::install)
            .build_ui_state(|ui, app: &mut App| app.top_bar(ui), app);
        bar.run();
        let wordmark = bar.get_by_label("Relay").rect().right();
        let view = bar.get_by_label("Milestones").rect().left();
        assert!(
            view > wordmark,
            "at {width}px Milestones starts at {view}, wordmark ends at {wordmark}"
        );
        let leg = bar.get_by_label("0 of 39 done").rect().left();
        assert!(leg > view, "the leg label sits right of the view buttons");
        if width > 1500.0 {
            bar.render()
                .expect("render")
                .save("../target/topbar-many.png")
                .unwrap();
        }
    }
}

#[test]
fn a_board_that_cannot_be_read_is_never_saved_over() {
    let db = std::env::temp_dir().join(format!("relay-unread-{}.db", std::process::id()));
    let _ = std::fs::remove_file(&db);
    let mut store = Store::open(&db).unwrap();
    let p = store.add_project("p").unwrap();
    let r = store.add_route(p, "/tmp").unwrap();
    let sid = store.add_session(r, "s", None).unwrap();
    let leg = relay_core::engine::Goal {
        id: 1,
        text: "precious".into(),
        ..Default::default()
    };
    store.save_goals(sid, &[leg]).unwrap();
    let other = rusqlite::Connection::open(&db).unwrap();
    other
        .execute_batch("ALTER TABLE goals RENAME TO goals_away")
        .unwrap();
    let mut app = App::new(store);
    assert!(app.board(sid).goals().is_empty());
    assert!(app.error.is_some(), "the user is told");
    let actions = app.board(sid).add_goal("typed meanwhile");
    // Writing works again before reading was tried again.
    other
        .execute_batch("ALTER TABLE goals_away RENAME TO goals")
        .unwrap();
    app.apply(sid, actions);
    let stored = app.store.goals(sid).unwrap();
    let texts: Vec<&str> = stored.iter().map(|g| g.text.as_str()).collect();
    assert_eq!(texts, ["precious", "typed meanwhile"]);
    let _ = std::fs::remove_file(&db);
}

#[test]
fn a_leg_restarted_later_is_undone_to_its_last_start() {
    let (mut app, sid) = app_with_goals(&["a"]);
    let id = app.board(sid).goals()[0].id;
    let mut start = crate::rewind::Start::parse("abc").unwrap();
    start.started_at = Some(1);
    app.store
        .set_setting(&crate::rewind::key(sid, id), &start.to_text())
        .unwrap();
    // This leg started at another time: the record is not its own.
    app.rewind_leg(sid, id);
    assert!(app.error.unwrap().contains("No starting point"));
}

#[test]
fn only_one_relay_uses_a_data_folder() {
    let dir = std::env::temp_dir().join(format!("relay-lock-{}", std::process::id()));
    let first = crate::lock_instance(&dir).unwrap();
    assert!(first.is_some());
    assert!(crate::lock_instance(&dir).unwrap_err().contains("already"));
    drop(first);
    // A program another test starts holds a copy of the lock until its exec.
    let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while crate::lock_instance(&dir).is_err() {
        assert!(std::time::Instant::now() < end, "the lock was not let go");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn taking_stock_is_on_until_turned_off_for_every_session() {
    use relay_core::engine::TAKE_STOCK_AFTER;
    let (mut app, sid) = app_with_goals(&["a"]);
    assert_eq!(app.board(sid).take_stock_after, Some(TAKE_STOCK_AFTER));
    app.set_take_stock(false);
    assert_eq!(app.board(sid).take_stock_after, None);
    // A session opened later follows the setting too.
    let other = app.store.add_session(1, "other", None).unwrap();
    assert_eq!(app.board(other).take_stock_after, None);
    app.set_take_stock(true);
    assert_eq!(app.board(other).take_stock_after, Some(TAKE_STOCK_AFTER));
}

#[test]
fn a_leg_you_interrupted_offers_to_go_again() {
    use relay_core::transcript::TranscriptEvent as E;
    let (mut app, sid) = app_with_goals(&["build the shed", "paint it"]);
    let b = app.board(sid);
    b.set_autorun(true);
    b.on_event(E::Interrupted);
    b.on_event(E::UserPrompt("how far are we?".into()));
    b.on_event(E::StopBlocked);
    b.on_event(E::GoalStatus {
        met: false,
        condition: "build the shed".into(),
        reason: Some("no roof yet".into()),
    });
    b.on_event(E::TurnEnd);
    let h = harness(app);
    h.get_by_label_contains("Stopped: you interrupted it. no roof yet");
    h.get_by_label("Send again");
    h.get_by_label("Mark done");
}

#[test]
fn a_weekly_limit_waits_until_its_day() {
    use relay_core::transcript::parse_reset;
    let now = jiff::civil::date(2026, 10, 4).at(15, 0, 0, 0);
    let wait = |msg: &str, now| crate::minutes_to(parse_reset(msg).unwrap(), now);
    assert_eq!(wait("resets Oct 6, 3pm", now), Some(2 * 1440 + 1));
    assert_eq!(wait("resets 4pm", now), Some(61));
    // Just past, and across the new year.
    assert_eq!(wait("resets Oct 4, 2:30pm", now), Some(1));
    let eve = jiff::civil::date(2026, 12, 31).at(23, 0, 0, 0);
    assert_eq!(wait("resets Jan 1, 1am", eve), Some(121));
}

#[test]
fn a_draft_stays_with_its_own_session() {
    let (mut app, a) = app_with_goals(&["leg of a"]);
    let b = app.store.add_session(1, "b", None).unwrap();
    app.board(b).add_goal("leg of b");
    let id = app.board(a).goals()[0].id;
    assert_eq!(
        id,
        app.board(b).goals()[0].id,
        "each session counts its own"
    );
    app.selected = Some(a);
    let mut h = harness(app);
    h.state_mut().board_state.editing = Some((id, "draft of a".into()));
    h.state_mut().selected = Some(b);
    h.run();
    assert!(h.state().board_state.editing.is_none());
    assert_eq!(queue(&mut h, b), ["leg of b"]);
}

#[test]
fn shift_enter_adds_a_line_to_a_leg_and_enter_saves_it() {
    let (app, sid) = app_with_goals(&["fix"]);
    let mut h = harness(app);
    let id = h.state_mut().board(sid).goals()[0].id;
    h.state_mut().board_state.editing = Some((id, "fix".into()));
    h.run();
    h.key_press(egui::Key::End);
    h.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::Enter);
    h.run();
    assert!(h.state().board_state.editing.is_some(), "still editing");
    h.event(egui::Event::Text("it".into()));
    h.run();
    h.key_press(egui::Key::Enter);
    h.run();
    assert_eq!(queue(&mut h, sid), ["fix it"]);
}

#[test]
fn cards_off_screen_keep_their_room_and_come_back() {
    let texts: Vec<String> = (0..60)
        .map(|n| match n % 3 {
            0 => format!("card {n}"),
            1 => format!("card {n} {}", "with a text that wraps ".repeat(5)),
            _ => format!("card {n} is this a question?"),
        })
        .collect();
    let (app, sid) = app_with_goals(&texts.iter().map(String::as_str).collect::<Vec<_>>());
    let mut h = harness(app);
    let at = h.get_by_label("card 0").rect().center();
    // The first frames lay every card out, to learn their room.
    h.run();
    assert!(h.query_by_label("card 57").is_none(), "laid out off screen");
    let next = h.get_by_label("card 3").rect();
    h.hover_at(at);
    let wheel = |h: &mut Harness<'_, App>, y: f32| {
        h.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, y),
            modifiers: egui::Modifiers::NONE,
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Trackpad,
        });
        // The scroll glides for some frames.
        h.run_steps(20);
    };
    // The ids of the cards below stay, and with them their open menus.
    use egui_kittest::kittest::NodeT as _;
    let id = |h: &Harness<'_, App>| h.get_by_label("card 6").accesskit_node().id();
    let before = id(&h);
    wheel(&mut h, -700.0);
    assert!(h.query_by_label("card 0").is_none(), "laid out off screen");
    assert_eq!(id(&h), before);
    wheel(&mut h, -100_000.0);
    assert!(h.query_by_label("card 0").is_none(), "laid out off screen");
    let last = h.get_by_label("card 57").rect();
    assert!(last.bottom() < 800.0, "{last:?}");
    // One that grew while off screen gets its new room.
    let id = h.state_mut().board(sid).goals()[0].id;
    let longer = "card 0 grew ".repeat(30);
    h.state_mut().board(sid).edit(id, &longer);
    h.run();
    wheel(&mut h, 100_000.0);
    let moved = h.get_by_label("card 3").rect();
    assert!(moved.top() > next.top() + 20.0, "{moved:?} after {next:?}");
    h.state_mut().board(sid).edit(id, "card 0");
    h.run();
    assert_eq!(h.get_by_label("card 3").rect(), next);
}

/// How long a frame of a busy window takes, for a look at what the queries
/// and copies made in each one cost.
#[test]
#[ignore = "prints a measurement; run by hand in release"]
fn measure_a_frame() {
    for (legs, projects) in [(1, 1), (1, 10), (20, 10), (200, 1), (200, 10)] {
        let store = Store::in_memory().unwrap();
        for p in 0..projects {
            let project = store.add_project(&format!("project {p}")).unwrap();
            for r in 0..2 {
                let route = store.add_route(project, &format!("/tmp/{p}-{r}")).unwrap();
                for s in 0..5 {
                    store.add_session(route, &format!("s{s}"), None).unwrap();
                }
            }
        }
        let mut app = App::new(store);
        app.selected = Some(1);
        for n in 0..legs {
            app.board(1)
                .add_goal(&format!("leg number {n} of a long queue"));
        }
        let mut h = Harness::builder()
            .with_size(egui::vec2(1400.0, 900.0))
            .build_eframe(|cc| {
                crate::theme::install(&cc.egui_ctx);
                app
            });
        h.run_steps(5);
        let mut frames: Vec<_> = (0..200)
            .map(|_| {
                let start = std::time::Instant::now();
                h.step();
                start.elapsed()
            })
            .collect();
        frames.sort_unstable();
        println!(
            "{legs} legs, {projects} projects: {:?} per frame",
            frames[100]
        );
    }
}

#[test]
fn the_chat_opens_from_the_keyboard_and_keeps_its_conversation() {
    let (store, a) = busy_day();
    let log = r#"[{"who":"you","text":"what is left?"},{"who":"claude","text":"- **backend**: one leg"}]"#;
    store.set_setting("chat_log", log).unwrap();
    let mut app = App::new(store);
    app.selected = Some(a);
    app.overview = true;
    let mut h = big_window(app);
    let keys = egui::Modifiers::COMMAND | egui::Modifiers::SHIFT;
    h.key_press_modifiers(keys, egui::Key::J);
    h.run();
    assert!(h.state().chat.open && !h.state().overview);
    h.get_by_label("what is left?");
    // Starting over forgets it, on screen and in the database.
    h.get_by_label("New chat").click();
    h.run();
    assert!(h.query_by_label("what is left?").is_none());
    h.get_by_label("Summarize today by project");
    assert_eq!(h.state().store.setting("chat_log").unwrap(), None);
    h.get_by_label("Milestones").click();
    h.run();
    assert!(!h.state().chat.open && h.state().milestones_view.open);
}

#[test]
fn the_chat_sees_every_session_and_asks_only_open_ones() {
    let (store, a) = busy_day();
    let mut app = App::new(store);
    app.selected = Some(a);
    let v = crate::chat::sessions(&mut app);
    let list = v["sessions"].as_array().unwrap();
    assert_eq!(list.len(), 6);
    let first = &list[0];
    assert_eq!(first["session"], "relay / tmp / backend");
    assert_eq!(
        (&first["state"], &first["open"]),
        (&"Stopped".into(), &false.into())
    );
    assert_eq!(first["on_screen"], true);
    assert_eq!(first["queued_legs"][0], "add the login endpoint");
    assert_eq!(first["done_last_24h"].as_array().unwrap().len(), 5);
    let refused = crate::chat::ask(&mut app, a, "what is left?").unwrap_err();
    assert!(refused.contains("closed"), "{refused}");
    // Asking never leaves a leg behind.
    assert_eq!(app.board(a).goals().len(), 6);
}

#[test]
fn an_answer_is_copied_whole_and_a_text_to_paste_on_its_own() {
    let (store, a) = busy_day();
    let mut app = App::new(store);
    app.selected = Some(a);
    app.chat = crate::chat::ChatState::sample();
    let mut h = big_window(app);
    // The link shows its text, not its address.
    h.get_by_label("pipeline #17");
    let copied = |h: &mut Harness<'static, App>, nth: usize| {
        h.get_all_by_label("Copy").nth(nth).unwrap().click();
        h.step();
        let mut said = h.output().platform_output.commands.iter();
        said.find_map(|c| match c {
            egui::OutputCommand::CopyText(t) => Some(t.clone()),
            _ => None,
        })
    };
    // From top to bottom: the block inside the answer, then the answer.
    let block = copied(&mut h, 0).unwrap();
    assert!(block.starts_with("Merge feat/login"), "{block}");
    // The button says so from the next frame on.
    h.step();
    h.get_by_label("Copied");
    let whole = copied(&mut h, 0).unwrap();
    assert!(
        whole.contains("[PR #9](https://example.com/pull/9)"),
        "{whole}"
    );
    // A click on a link offers to copy its address.
    h.get_by_label("PR #9").click();
    h.run_steps(3);
    h.get_by_label("Copy link").click();
    h.step();
    let commands = &h.output().platform_output.commands;
    let address = egui::OutputCommand::CopyText("https://example.com/pull/9".into());
    assert!(commands.contains(&address), "{commands:?}");
}

#[test]
fn the_to_do_list_sits_beside_the_chat_and_keeps_what_was_done() {
    let (store, a) = busy_day();
    let mut app = App::new(store);
    app.selected = Some(a);
    let mut h = big_window(app);
    assert!(h.query_by_label("To do").is_none(), "only beside the chat");
    h.state_mut().chat = crate::chat::ChatState::sample();
    h.run();
    h.get_by_label("To do");
    let item = serde_json::json!({"text": "approve the pipeline", "session": a});
    crate::todos::add(h.state(), &item).unwrap();
    h.run();
    h.get_by_label("To do · 1");
    h.get_by_label("approve the pipeline");
    h.get_by_role(egui::accesskit::Role::CheckBox).click();
    h.run();
    assert!(h.query_by_label("approve the pipeline").is_none());
    h.get_by_label("History").click();
    h.run();
    h.get_by_label("Today");
    h.get_by_label("approve the pipeline");
    // Its session opens from there, and the legs panel comes back with it.
    h.get_by_label("relay / backend");
    h.get_by_label("Back to the list").click();
    h.run();
    h.get_by_label("To do");
}

/// The chat beside a list with one misspelled item.
fn one_todo() -> Harness<'static, App> {
    let (store, a) = busy_day();
    let mut app = App::new(store);
    app.selected = Some(a);
    app.chat = crate::chat::ChatState::sample();
    crate::todos::add(&app, &serde_json::json!({"text": "aprove it"})).unwrap();
    big_window(app)
}

fn todo_texts(h: &Harness<'_, App>) -> Vec<String> {
    let open = h.state().store.open_todos().unwrap();
    open.into_iter().map(|t| t.text).collect()
}

#[test]
fn a_click_on_a_to_do_edits_or_deletes_it() {
    let mut h = one_todo();
    let typed = |h: &mut Harness<'static, App>, add: &str| {
        let at = h.get_by_label_contains("prove it").rect().center();
        click_plain(h, at);
        h.event(egui::Event::Text(add.into()));
        h.run();
    };
    // The cursor starts at the end of the text.
    typed(&mut h, " today");
    h.get_by_label("Save").click();
    h.run();
    assert_eq!(todo_texts(&h), ["aprove it today"]);
    typed(&mut h, "!");
    h.key_press(egui::Key::Escape);
    h.run();
    assert_eq!(todo_texts(&h), ["aprove it today"], "Esc keeps it");
    typed(&mut h, "!");
    h.key_press(egui::Key::Enter);
    h.run();
    let text = todo_texts(&h).remove(0);
    assert!(text.contains('!') && !text.contains('\n'), "{text:?}");
    typed(&mut h, "");
    h.get_by_label("Delete").click();
    h.run();
    assert!(todo_texts(&h).is_empty());
}

#[test]
fn a_to_do_is_deleted_from_its_menu() {
    let mut h = one_todo();
    let row = h.get_by_label("aprove it").rect().center();
    let menu = h
        .get_all_by_label("⋯")
        .map(|n| n.rect().center())
        .filter(|c| c.x > row.x)
        .min_by(|a, b| (a.y - row.y).abs().total_cmp(&(b.y - row.y).abs()))
        .unwrap();
    click_plain(&mut h, menu);
    h.get_by_label("Delete").click();
    h.run();
    assert!(todo_texts(&h).is_empty());
}

#[test]
#[ignore = "renders with wgpu; run by hand"]
fn render_chat_todos() {
    let (store, a) = busy_day();
    let mut app = App::new(store);
    app.selected = Some(a);
    app.chat = crate::chat::ChatState::sample();
    let day = |n: i64| {
        let d = jiff::ZonedDateTime::now().date();
        d.checked_add(jiff::Span::new().days(n))
            .unwrap()
            .to_string()
    };
    for item in [
        serde_json::json!({"text": "Approve [pipeline #17](https://example.com/17) inside the deploy window", "session": a, "due": day(-1)}),
        serde_json::json!({"text": "Validate the production secret of returns-api", "due": day(0)}),
        serde_json::json!({"text": "Ask Marta for the payments go-ahead", "session": a, "due": day(5)}),
        serde_json::json!({"text": "Clean the old disk images"}),
        serde_json::json!({"text": "Release 1.12 of the web app"}),
    ] {
        crate::todos::add(&app, &item).unwrap();
    }
    crate::todos::set(&app, &serde_json::json!({"id": 5, "done": true})).unwrap();
    let mut h = big_window(app);
    h.render()
        .unwrap()
        .save("../target/chat-todos.png")
        .unwrap();
    h.get_by_label("Clean the old disk images").click();
    h.run();
    h.set_size(egui::vec2(760.0, 520.0));
    h.run();
    h.render()
        .unwrap()
        .save("../target/chat-todos-narrow.png")
        .unwrap();
    h.set_size(egui::vec2(1400.0, 800.0));
    h.run();
    h.get_by_label("History").click();
    h.run();
    h.render()
        .unwrap()
        .save("../target/chat-todos-done.png")
        .unwrap();
}

#[test]
#[ignore = "renders with wgpu; run by hand"]
fn render_chat() {
    let (store, a) = busy_day();
    let mut app = App::new(store);
    app.selected = Some(a);
    app.chat.open = true;
    let mut h = big_window(app);
    h.render()
        .unwrap()
        .save("../target/chat-empty.png")
        .unwrap();
    h.state_mut().chat = crate::chat::ChatState::sample();
    h.run();
    h.render().unwrap().save("../target/chat.png").unwrap();
    h.set_size(egui::vec2(700.0, 480.0));
    h.run();
    h.render()
        .unwrap()
        .save("../target/chat-narrow.png")
        .unwrap();
    h.set_size(egui::vec2(1400.0, 800.0));
    let ctx = h.ctx.clone();
    crate::theme::set_light(&ctx, true);
    h.run();
    h.render()
        .unwrap()
        .save("../target/chat-light.png")
        .unwrap();
    crate::theme::set_light(&ctx, false);
}

/// A queue of three whose first leg ended with `outcome`, one still waiting.
fn after_a_leg(outcome: relay_core::engine::Outcome, reason: Option<&str>) -> (App, i64) {
    use relay_core::engine::{Goal, GoalStatus};
    let (mut app, sid) = app_with_goals(&[]);
    let leg = |id, text: &str, status| Goal {
        id,
        text: text.into(),
        status,
        ..Goal::default()
    };
    let goals = vec![
        Goal {
            outcome: Some(outcome),
            reason: reason.map(str::to_string),
            ..leg(1, "The invoice total rounds the tax", GoalStatus::Done)
        },
        leg(2, "The export keeps empty rows", GoalStatus::Queued),
    ];
    *app.board(sid) = relay_core::engine::Engine::new(goals);
    (app, sid)
}

#[test]
fn a_leg_that_left_the_tests_failing_never_looks_finished_well() {
    use egui_kittest::kittest::NodeT;
    use relay_core::engine::Outcome;
    let (app, sid) = after_a_leg(Outcome::Red, Some("Met, but `make test` fails"));
    let mut h = harness(app);
    h.run();
    h.get_by_label("✖ Queue stopped: the tests fail");
    h.get_by_label("Tests fail");
    assert!(h.query_by_label("✔").is_none());
    // The session is closed here, so the buttons say what is missing.
    assert!(h.get_by_label("Send again").accesskit_node().is_disabled());
    board::run_action(h.state_mut(), sid, board::CardAction::GoOn);
    h.run_steps(3);
    assert!(
        h.query_by_label("✖ Queue stopped: the tests fail")
            .is_none()
    );
    h.get_by_label("Tests fail");
}

#[test]
fn only_a_checked_leg_gets_the_check_mark() {
    use relay_core::engine::{Outcome, PASSED_ALONG};
    for (outcome, reason, words, checked) in [
        (Outcome::Met, None, "Met", true),
        (
            Outcome::Sent,
            Some(PASSED_ALONG),
            "Sent, not checked",
            false,
        ),
        (Outcome::Sent, None, "Answered, not checked", false),
    ] {
        let (app, _) = after_a_leg(outcome, reason);
        let mut h = harness(app);
        h.run();
        h.get_by_label(words);
        assert_eq!(h.query_by_label("✔").is_some(), checked, "{words}");
    }
}

#[test]
fn the_next_leg_does_not_promise_to_go_while_auto_pass_is_off() {
    let (app, sid) = app_with_goals(&["alpha goal", "beta goal"]);
    let mut h = harness(app);
    h.run();
    h.get_by_label("Next · waits for you");
    let _ = h.state_mut().board(sid).set_autorun(true);
    h.run_steps(3);
    h.get_by_label("Next · goes when the running leg ends");
}

#[test]
fn every_button_of_a_card_is_tall_enough() {
    use egui_kittest::kittest::NodeT;
    let (app, _) = app_with_goals(&["alpha goal", "beta goal"]);
    let mut h = harness(app);
    h.run();
    let buttons: Vec<_> = h
        .query_all_by_role(egui::accesskit::Role::Button)
        .map(|b| (b.accesskit_node().label(), b.rect().height()))
        .collect();
    assert!(buttons.len() > 4);
    for (name, height) in buttons {
        assert!(
            height >= crate::theme::CONTROL_H,
            "{name:?} is {height} px high"
        );
    }
}

#[test]
fn a_session_row_has_a_name_and_a_menu_of_its_own() {
    let (store, _) = busy_day();
    let mut h = big_window(App::new(store));
    let row = h.get_by_role_and_label(
        egui::accesskit::Role::Button,
        "backend: Stopped · 5 of 6 legs done · click to launch",
    );
    let at = row.rect().center();
    h.hover_at(at);
    h.run();
    let menu = h
        .get_all_by_label("⋯")
        .map(|n| n.rect().center())
        .find(|c| (c.y - at.y).abs() < 4.0)
        .expect("the row shows its menu");
    click_plain(&mut h, menu);
    h.get_by_label("Delete session").click();
    h.run();
    h.get_by_label("Confirm delete");
    assert!(h.state().live.is_empty(), "the menu opens no session");
}

#[test]
fn the_first_run_offers_a_project_in_the_middle() {
    let mut h = big_window(App::new(Store::in_memory().unwrap()));
    h.get_by_label("Create your first project").click();
    h.run();
    h.get_by_label("Create project");
}

/// Every way the queue can be held, in both themes, plus the first run and the
/// session dialog, as `target/held-*.png`.
#[test]
#[ignore = "renders with wgpu; run by hand"]
fn render_held_queue() {
    use relay_core::engine::{Outcome, PASSED_ALONG};
    for light in [false, true] {
        let theme = if light { "light" } else { "dark" };
        let shot = |mut h: Harness<'static, App>, name: &str| {
            let ctx = h.ctx.clone();
            crate::theme::set_light(&ctx, light);
            h.run_steps(4);
            let file = format!("../target/held-{name}-{theme}.png");
            h.render().expect("render").save(file).unwrap();
        };
        for (name, outcome, reason) in [
            (
                "red",
                Outcome::Red,
                Some("Met, but `make test` fails. The total adds up"),
            ),
            ("sent", Outcome::Sent, Some(PASSED_ALONG)),
            ("met", Outcome::Met, Some("The total adds up")),
        ] {
            let (app, _) = after_a_leg(outcome, reason);
            shot(big_window(app), name);
        }
        let (mut app, sid) = app_with_goals(&[]);
        app.board(sid).add_checkpoint();
        let _ = app.board(sid).set_autorun(true);
        app.board(sid).add_goal("The export keeps empty rows");
        shot(big_window(app), "review");
        shot(
            big_window(App::new(Store::in_memory().unwrap())),
            "first-run",
        );
        let (store, a) = busy_day();
        let mut app = App::new(store);
        app.ui_state.settings = Some((a, crate::sidebar::ClaudeOptions::default()));
        shot(big_window(app), "session-settings");
        let h = big_window(App::new(busy_day().0));
        let row = h.get_by_label_contains("frontend:").rect().center();
        h.hover_at(row);
        // Last, so that the palette, shared by every test, ends dark again.
        let ctx = h.ctx.clone();
        shot(h, "row-hover");
        crate::theme::set_light(&ctx, false);
    }
}

#[test]
fn a_red_leg_sent_again_stays_in_its_milestone() {
    let (mut app, sid) = after_a_leg(relay_core::engine::Outcome::Red, None);
    app.persist(sid);
    let (project, _) = app.store.session_place(sid).unwrap().unwrap();
    let m = app.store.add_milestone(project, "Billing").unwrap();
    app.store.assign_leg(sid, 1, Some(m)).unwrap();
    board::run_action(&mut app, sid, board::CardAction::Again(1));
    let copy = app.board(sid).doing().expect("it goes first").id;
    assert_eq!(app.store.leg_milestone(sid, copy).unwrap(), Some(m));
}

#[test]
fn a_prompt_stacked_at_a_stop_does_not_set_the_queue_going() {
    use relay_core::engine::{Outcome, Stop};
    let stack = |app: &mut App, sid| {
        app.tx
            .send(session::SessionEvent {
                session_id: sid,
                event: session::Incoming::Stacked("also fix the footer".into()),
            })
            .unwrap();
        app.drain_events();
        let b = app.board(sid);
        assert_eq!(b.goals().last().unwrap().text, "also fix the footer");
        (b.autorun, b.stop())
    };
    let (mut app, sid) = after_a_leg(Outcome::Red, None);
    assert_eq!(stack(&mut app, sid), (false, Some(Stop::Red)));
    let (mut app, sid) = app_with_goals(&[]);
    app.board(sid).add_checkpoint();
    let _ = app.board(sid).set_autorun(true);
    assert_eq!(stack(&mut app, sid), (false, Some(Stop::Review)));
    // With nothing to decide, stacking still sets it going.
    let (mut app, sid) = app_with_goals(&[]);
    assert_eq!(stack(&mut app, sid), (true, None));
}

#[test]
fn the_shift_report_counts_a_stopped_queue_as_waiting() {
    let (mut app, sid) = after_a_leg(relay_core::engine::Outcome::Red, None);
    app.board(sid).add_goal("The next leg");
    let report = app.build_report(0);
    let why = report.sessions.iter().find_map(|s| s.needs_you.clone());
    assert_eq!(why.as_deref(), Some("the queue stopped: the tests fail"));
}

#[test]
fn tab_reaches_a_projects_menu() {
    let mut h = big_window(App::new(busy_day().0));
    let hidden = h.query_all_by_label("⋯").count();
    let name = {
        let app = h.state();
        app.store.projects().unwrap()[0].name.clone()
    };
    h.get_by_label(&name).focus();
    h.run();
    assert_eq!(h.query_all_by_label("⋯").count(), hidden + 1);
    h.key_press(egui::Key::Tab);
    h.run();
    h.key_press(egui::Key::Enter);
    h.run();
    h.get_by_label("New Claude session");
}

/// The queue and a menu in every theme on offer, as `target/theme-*.png`.
#[test]
#[ignore = "renders with wgpu; run by hand"]
fn render_themes() {
    for t in crate::themes::list(&Store::in_memory().unwrap()) {
        let (mut app, _) = after_a_leg(relay_core::engine::Outcome::Red, Some("Met, but it fails"));
        app.overview = t.key == "monokai";
        let mut h = big_window(app);
        let ctx = h.ctx.clone();
        h.state_mut().use_theme(&ctx, &t.key);
        h.run_steps(4);
        let settings = h.get_by_label("Settings").rect().center();
        click_plain(&mut h, settings);
        h.run_steps(3);
        h.get_by_label_contains("Theme").click();
        h.run_steps(4);
        h.get_by_label("Import a theme…");
        let file = format!("../target/theme-{}.png", t.key);
        h.render().expect("render").save(file).unwrap();
        crate::theme::set_light(&ctx, false);
    }
}
