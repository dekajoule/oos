// SPDX-License-Identifier: GPL-2.0-or-later
//! Docking and view state: the fixes of the OOS-plus audit, batch 1 (PR #8; the Studio tests are not taken). The
//! measurement card docks with either bottom bar (Display > Bottom bar, #1174).
use super::workspace::Action;
use super::*;

fn fresh() -> Ui {
    super::testkit::fresh(true, 4)
}

fn shot(u: &mut Ui, name: &str) -> Canvas {
    let mut cv = Canvas::new(W, H);
    u.render(&mut cv);
    for _ in 0..6 {
        u.step(0.05);
    }
    u.render(&mut cv);
    if let Some(dir) = std::env::var_os("OOS_SHOTS") {
        std::fs::write(std::path::Path::new(&dir).join(format!("{name}.png")), crate::store::png_of(&cv)).unwrap();
    }
    cv
}

fn many_measurements(u: &mut Ui) {
    let kinds = [Meas::Freq, Meas::Vpp, Meas::Vrms, Meas::Rise, Meas::Vmax, Meas::Vmin, Meas::Period];
    u.m.meas = kinds.iter().flat_map(|&k| [(k, WaveId::Ch(0)), (k, WaveId::Ch(1))]).collect();
}

#[test]
fn every_dock_choice_docks_the_card_again_also_the_one_already_selected() {
    let mut u = fresh();
    u.results.on = true;
    u.relayout();
    for dock in [StripDock::Under, StripDock::Right] {
        u.m.strip_dock = dock;
        u.workspace_action(Action::MeasureFloat);
        assert!(u.results_docked().is_none(), "floated");
        u.select_option(Item::StripDock, dock.label());
        u.relayout();
        assert_eq!(u.results_docked(), Some(dock), "{dock:?}: tapping the current segment docks it");
    }
}

#[test]
fn a_placement_choice_places_a_floated_eye() {
    for place in ["Full", "Side", "Under"] {
        let mut u = fresh();
        u.m.view = AView::Eye;
        u.workspace.eye_float = Some(Rect::new(360, 100, 620, 360));
        u.select_option(Item::EyePlace, place);
        assert!(u.workspace.eye_float.is_none(), "{place}: no longer floating");
    }
    // stepping the value through the menu does the same
    let mut u = fresh();
    u.m.view = AView::Eye;
    u.workspace.eye_float = Some(Rect::new(360, 100, 620, 360));
    u.adjust(Item::EyePlace, 1);
    assert!(u.workspace.eye_float.is_none());
}

#[test]
fn a_card_under_the_plot_pages_many_rows_at_once() {
    for dock in [StripDock::Under, StripDock::Above] {
        let mut u = fresh();
        many_measurements(&mut u);
        u.results.on = true;
        u.workspace_action(Action::MeasureDock(dock));
        u.relayout();
        assert!(u.results_page_size() >= 6, "{dock:?}: {} rows per page", u.results_page_size());
        assert!(u.results_band_h() <= 170, "{dock:?}: the band stays small");
        let (head, body) = u.results_rects().unwrap();
        assert!(head.x >= 0 && head.right() <= W && body.bottom() <= H, "{dock:?} on screen");
        shot(&mut u, &format!("b1-stats-{dock:?}"));
    }
}

/// A long press on (x, y) and a tap on the row `label` of the context menu it opens, as a finger does it.
fn hold_and_choose(u: &mut Ui, (x, y): (i32, i32), label: &str) {
    u.handle(Ev::Touch { id: 0, phase: Phase::Down, x, y });
    u.now += 0.7;
    u.workspace_hold_tick();
    u.handle(Ev::Touch { id: 0, phase: Phase::Up, x, y });
    let (x, y) = super::fix_tests::row_xy(u, label);
    u.handle(Ev::Touch { id: 0, phase: Phase::Down, x, y });
    u.handle(Ev::Touch { id: 0, phase: Phase::Up, x, y });
}

/// The header of the measurement card, where a finger holds or drags it.
fn card_header(u: &Ui) -> (i32, i32) {
    let (head, _) = u.results_rects().expect("the card is shown");
    (head.x + 60, head.y + 12)
}

#[test]
fn the_long_press_menus_close_the_measurement_card_they_opened() {
    // #1174: the card could be floated from the long-press menu but not closed from it
    for compact in [false, true] {
        let mut u = super::testkit::fresh(compact, 4);
        let plot = u.plot.grid;
        let free = (plot.x + plot.w / 3, plot.bottom() - 120);
        hold_and_choose(&mut u, free, "Float measurements");
        assert!(u.results_rects().is_some() && u.results_docked().is_none(), "compact {compact}: floating");
        let header = card_header(&u);
        let counted = |u: &Ui| u.results.rows.first().map_or(0, |row| row.n);
        let before = counted(&u);
        hold_and_choose(&mut u, header, "Close measurements");
        assert!(!u.results.on && u.results_rects().is_none(), "compact {compact}: the card menu closes it");
        assert!(u.workspace.popup.is_none());
        // closing hides the card: the statistics are neither cleared nor left behind while it is closed
        for _ in 0..4 {
            u.step(0.05);
        }
        assert!(counted(&u) > before, "compact {compact}: the statistics count on behind a closed card");
        // the plot's menu offers to close a card that is shown, docked or floating, and to float one that is not
        u.workspace_action(Action::MeasureDock(StripDock::Right));
        u.relayout();
        let plot = u.plot.grid;
        u.context_menu(plot.x + plot.w / 3, plot.bottom() - 120);
        let rows: Vec<String> = u.workspace.popup.take().unwrap().rows.into_iter().map(|(label, _)| label).collect();
        assert!(rows.contains(&"Close measurements".into()) && !rows.contains(&"Float measurements".into()));
        hold_and_choose(&mut u, (plot.x + plot.w / 3, plot.bottom() - 120), "Close measurements");
        assert!(!u.results.on, "compact {compact}: the plot menu closes a docked card");
        u.relayout();
        // the strip keeps the dock the card had (one dock state), without the card's column
        let mut strip = super::testkit::fresh(compact, 4);
        strip.m.strip_dock = StripDock::Right;
        strip.relayout();
        assert_eq!(u.plot.grid, strip.plot.grid, "compact {compact}: the plot takes the room of the card back");
    }
}

#[test]
fn every_dock_of_the_card_menu_and_of_a_drag_takes_the_card_out_of_the_plot_in_both_layouts() {
    let labels = [
        (StripDock::Right, "Dock right"),
        (StripDock::Under, "Dock below"),
        (StripDock::Left, "Dock left"),
        (StripDock::Above, "Dock above"),
    ];
    for compact in [false, true] {
        for (dock, label) in labels {
            let mut u = super::testkit::fresh(compact, 4);
            let full = u.plot.grid;
            u.workspace_action(Action::MeasureFloat);
            let header = card_header(&u);
            hold_and_choose(&mut u, header, label);
            u.relayout();
            assert_eq!(u.results_docked(), Some(dock), "compact {compact}: {label}");
            let docked = u.plot.grid;
            assert_ne!(docked, full, "compact {compact}: {label} makes room for the card");
            // a drag of the header into the dock's target ends in the same place
            let mut u = super::testkit::fresh(compact, 4);
            u.workspace_action(Action::MeasureFloat);
            let (x, y) = card_header(&u);
            let (left, width) = u.plot_span();
            let target = match dock {
                StripDock::Right => (left + width - 30, (u.plot_top() + u.plot_bottom()) / 2),
                StripDock::Left => (left + 30, (u.plot_top() + u.plot_bottom()) / 2),
                StripDock::Under => (left + width / 2, u.plot_bottom() - 20),
                StripDock::Above => (left + width / 2, u.plot_top() + 10),
            };
            u.handle(Ev::Touch { id: 0, phase: Phase::Down, x, y });
            u.handle(Ev::Touch { id: 0, phase: Phase::Move, x: target.0, y: target.1 });
            u.handle(Ev::Touch { id: 0, phase: Phase::Up, x: target.0, y: target.1 });
            u.relayout();
            assert_eq!(u.results_docked(), Some(dock), "compact {compact}: drag to {dock:?}");
            assert_eq!(u.plot.grid, docked, "compact {compact}: {dock:?} by menu and by drag");
        }
    }
}

#[test]
fn a_card_dragged_out_of_a_band_stays_under_the_finger() {
    for dock in [StripDock::Under, StripDock::Above] {
        let mut u = fresh();
        many_measurements(&mut u);
        u.m.meas.truncate(4);
        u.workspace_action(Action::MeasureDock(dock));
        u.relayout();
        let (head, _) = u.results_rects().unwrap();
        assert!(head.w > u.lay().results_w, "{dock:?}: the band is wider than a floating card");
        // hold the header near the right end of the band and pull it into the plot
        let (x, y) = (head.right() - 40, head.y + 12);
        let (to_x, to_y) = (x - 150, u.plot_top() + 60);
        u.handle(Ev::Touch { id: 0, phase: Phase::Down, x, y });
        u.handle(Ev::Touch { id: 0, phase: Phase::Move, x: to_x, y: to_y });
        let (head, _) = u.results_rects().unwrap();
        assert!(head.contains(to_x, to_y), "{dock:?}: the finger at {to_x},{to_y} left the card {head:?}");
        u.handle(Ev::Touch { id: 0, phase: Phase::Up, x: to_x, y: to_y });
        assert!(u.results_docked().is_none(), "{dock:?}: dropped in the plot, it floats");
    }
}

#[test]
fn a_floating_card_held_at_the_right_end_of_its_title_moves_with_the_finger_without_a_jump() {
    let mut u = fresh();
    u.workspace_action(Action::MeasureFloat);
    let (head, _) = u.results_rects().unwrap();
    let (x, y) = (head.right() - 4, head.y + 12);
    let (dx, dy) = (-120, 80);
    u.handle(Ev::Touch { id: 0, phase: Phase::Down, x, y });
    u.handle(Ev::Touch { id: 0, phase: Phase::Move, x: x + dx, y: y + dy });
    let (moved, _) = u.results_rects().unwrap();
    assert_eq!((moved.x, moved.y), (head.x + dx, head.y + dy), "the card moved by more than the finger");
    u.handle(Ev::Touch { id: 0, phase: Phase::Up, x: x + dx, y: y + dy });
}
