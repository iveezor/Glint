//! A hidden, isolated demo scene exercises Windows Composition without
//! registering hotkeys, touching the taskbar or reading actual device data.
use super::*;

#[test]
#[ignore = "requires a Windows 11 desktop with Windows Composition"]
fn round_trip() -> Result<()> {
    unsafe {
        RoInitialize(RO_INIT_SINGLETHREADED)?;
        let _queue = CreateDispatcherQueueController(DispatcherQueueOptions {
            dwSize: size_of::<DispatcherQueueOptions>() as _,
            threadType: DQTYPE_THREAD_CURRENT,
            apartmentType: DQTAT_COM_STA,
        })?;
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP,
            w!("STATIC"),
            w!("Glint compositor test"),
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            None,
            None,
        )?;
        let result = exercise(hwnd);
        DestroyWindow(hwnd)?;
        result
    }
}

unsafe fn exercise(hwnd: HWND) -> Result<()> {
    let mut state = State::new(true, true);
    let screen = Screen::fit(
        RECT {
            left: 0,
            top: 0,
            right: 1800,
            bottom: 1125,
        },
        1125,
        120,
        false,
    );
    let mut view = View::new(hwnd, &state, screen)?;
    let idle = view.layout;
    assert_eq!(
        view.hit(idle.desk.x + 16., idle.desk.y + 17.),
        Action::Show(Mode::Workspace)
    );
    assert_eq!(view.hit(idle.desk.x + 57., idle.desk.y + 17.), Action::Desk);
    for motion in [true, false] {
        view.scene.motion = motion;
        state.motion = motion;
        for mode in [Mode::Day, Mode::Home, Mode::Day] {
            state.mode = mode;
            view.transition(&state)?;
            assert!(view.media.holding_panel());
            state.mode = Mode::Bar;
            view.transition(&state)?;
            view.settle();
            assert!(!view.media.holding_panel());
            assert_eq!(view.layout, idle);
        }
        for (bay, owner, anchor) in [
            (Bay::Status, Owner::Widgets, idle.tools()),
            (Bay::Status, Owner::Controls, idle.quick()),
            (Bay::Clock, Owner::Calendar, idle.clock()),
            (Bay::Activity, Owner::Activity, idle.cpu),
        ] {
            view.open_fly(&state, owner, anchor)?;
            assert!(view.pill(bay).holding_panel());
            let f = view.fly.as_mut().unwrap();
            assert_eq!(
                f.layer.bounds.y + f.layer.bounds.h,
                idle.media.y + idle.media.h
            );
            if owner == Owner::Widgets {
                for tab in 0..6 {
                    state.widgets.tab = tab;
                    f.draw(&view.scene, &state)?;
                    let cards: Vec<_> = f
                        .hits
                        .iter()
                        .filter_map(|(_, a)| {
                            if let Action::Widget(i) = a {
                                Some(*i)
                            } else {
                                None
                            }
                        })
                        .collect();
                    assert_eq!(cards, (tab * 4..tab * 4 + 4).collect::<Vec<_>>());
                }
            }
            if owner == Owner::Controls {
                for page in [
                    QuickPage::Wifi,
                    QuickPage::Bluetooth,
                    QuickPage::Sound,
                    QuickPage::Main,
                ] {
                    state.quick.page = page;
                    f.draw(&view.scene, &state)?;
                    assert!(!f.hits.is_empty());
                }
                f.redraw_meter(&view.scene, &state, audio::Channel::Output)?;
            }
            view.pop_down(true)?;
            assert!(!view.pill(bay).holding_panel());
            assert_eq!(view.layout, idle);
            view.finish_fly();
        }
        state.mode = Mode::Day;
        view.transition(&state)?;
        let song = std::mem::take(&mut state.song);
        view.draw(&state)?;
        assert!(view
            .hits
            .iter()
            .all(|(_, a)| !matches!(a, Action::Media(_) | Action::Activity)));
        assert!(view.hits.iter().any(|h| h.1 == Action::Workspace));
        state.song = song;
        view.draw(&state)?;
        assert_eq!(
            view.hits
                .iter()
                .filter(|h| matches!(h.1, Action::Media(_)))
                .count(),
            3
        );
        let original = state.song.clone();
        for alert in [true, false] {
            state.toast = alert.then(|| notifications::Notice::timer(false));
            for (playing, art, len) in [(true, true, 290), (false, true, 290), (true, false, 0)] {
                state.song = original.clone();
                state.song.playing = playing;
                state.song.len = len;
                if !art {
                    state.song.backdrop = Default::default();
                    state.song.art = Default::default();
                    state.song.title =
                        "Live radio · a long title with Unicode and far too many words".to_string();
                    state.song.artist.clear();
                }
                view.draw(&state)?;
                let card = ui::player_card(alert);
                let title = ui::player_title(alert);
                let panel = view.layout.main;
                for action in [-1, 0, 1].map(Action::Media) {
                    let a = view.hits.iter().find(|(_, act)| *act == action).unwrap().0;
                    assert!(
                        a.x >= title.x + title.w
                            && a.x + a.w <= card.x + card.w
                            && a.y >= card.y
                            && a.y + a.h <= card.y + card.h
                    );
                    assert_eq!(
                        view.hit(panel.x + a.x + a.w / 2., panel.y + a.y + a.h / 2.),
                        action
                    );
                }
                let rows = view.hits.iter().filter(|(_, a)| {
                    matches!(a, Action::Focus(_) | Action::Workspace | Action::FocusEntry)
                });
                for (r, _) in rows {
                    assert!(r.y > card.y + card.h && r.y + r.h < 430.);
                }
            }
        }
        state.song = original;
        view.draw(&state)?;
        state.mode = Mode::Workspace;
        view.transition(&state)?;
        assert!(view.media.holding_panel());
        assert!(view
            .hits
            .iter()
            .any(|h| h.1 == Action::Desktop(Tool::TaskView)));
        state.wins = (0..13)
            .map(|i| shell::Window {
                hwnd: HWND::default(),
                pid: i + 1,
                name: format!("Terminal – workspace {i}"),
                exe: "windowsterminal".into(),
                path: String::new(),
            })
            .collect();
        state.groups[0].wins = (0..13).collect();
        let mut seen = Vec::new();
        for page in 0..workspace::pages(state.wins.len()) {
            state.page = page;
            view.draw(&state)?;
            for (r, act) in &view.hits {
                if let Action::Run(Target::Window(i)) = act {
                    let panel = view.layout.main;
                    assert_eq!(view.hit(panel.x + r.x + 8., panel.y + r.y + 8.), *act);
                    seen.push(*i);
                }
            }
        }
        assert_eq!(seen, (0..13).collect::<Vec<_>>());
        state.groups[0].wins.clear();
        state.wins.clear();
        state.page = 0;
        view.select_workspace(Action::Workspace)?;
        state.mode = Mode::Home;
        view.transition(&state)?;
        state.mode = Mode::Bar;
        view.transition(&state)?;
        view.settle();
        assert_eq!(view.layout, idle);
        state.focus(focus::SESSION);
        view.scene.paint(&view.media, |c| ui::media(c, &state))?;
        view.focus_mask(focus::CENTER)?;
        HIT.with_borrow(|z| assert_eq!(z.1.len(), 1));
        assert_eq!(
            view.hit(idle.media.x + 195., idle.media.y + 20.),
            Action::Soundscape
        );
        for mask in [3, 6, 10, 18, 34] {
            view.focus_mask(mask)?;
            HIT.with_borrow(|z| assert_eq!(z.1.len(), 2));
        }
        view.focus_mask(focus::ALL)?;
        HIT.with_borrow(|z| assert_eq!(z.1.len(), 6));
        state.focus(focus::SESSION);
        view.scene.paint(&view.media, |c| ui::media(c, &state))?;
    }
    Ok(())
}
