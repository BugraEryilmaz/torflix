//! The picture over the seek bar.

use std::cell::RefCell;
use std::time::Duration;

use gpui::{Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext, point};
use torflix_player::{NoPicture, Picture};

use super::{fake_session, open, open_store, snapshot, torrent_origin};
use crate::sources::Origin;
use crate::ui::home::Shell;
use crate::ui::poster::Poster;

thread_local! {
    /// The seconds a picture was taken of, in turn.
    static TAKEN: RefCell<Vec<f64>> = const { RefCell::new(Vec::new()) };
}

fn taken() -> Vec<f64> {
    TAKEN.with(RefCell::take)
}

/// A session of an hour whose second half has not arrived.
fn playing(shell: &Entity<Shell>, cx: &mut VisualTestContext) {
    snapshot(shell, cx, 1., 10., 3600.);
    shell.update(cx, |s, _| {
        s.session.as_mut().unwrap().switcher.origin = Some(torrent_origin('a'));
        s.take_picture = |ask| {
            TAKEN.with(|t| t.borrow_mut().push(ask.at));
            match &ask.origin {
                Origin::File(_) => Err(NoPicture::Ever("only sound".into())),
                _ if ask.at > 1800. => Err(NoPicture::Now("not here yet".into())),
                _ => Ok(Picture {
                    width: 400,
                    height: 160,
                    bgra: vec![255; 400 * 160 * 4],
                }),
            }
        };
    });
    cx.run_until_parked();
}

fn point_at(cx: &mut VisualTestContext, fraction: f32) {
    let seek = cx.debug_bounds("seek").expect("the seek bar shows");
    let at = point(seek.left() + seek.size.width * fraction, seek.center().y);
    cx.simulate_mouse_move(at, None, Modifiers::default());
    cx.run_until_parked();
}

#[gpui::test]
fn the_seek_bar_shows_the_picture_under_the_pointer(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 50);
    let _sent = fake_session(&shell, cx);
    playing(&shell, cx);
    assert!(cx.debug_bounds("seek-tip").is_none());
    assert_eq!(taken(), [0.; 0], "nothing before anybody looks");

    point_at(cx, 0.25);
    let bar = cx.debug_bounds("seek").unwrap();
    let picture = cx.debug_bounds("seek-picture").expect("a picture");
    assert_eq!(
        (
            f32::from(picture.size.width),
            f32::from(picture.size.height)
        ),
        (200., 80.)
    );
    let middle = bar.left() + bar.size.width * 0.25;
    assert!((picture.center().x - middle).abs() < gpui::px(1.));
    assert!(picture.bottom() < bar.top());
    let first = taken();
    assert_eq!(first.len(), 1);
    assert!((first[0] - 900.).abs() < 4., "{first:?}");

    // Frames drawn while a picture is being taken do not ask for it again.
    shell.update(cx, |s, cx| {
        for _ in 0..3 {
            s.preview(1200., 3600., cx);
        }
    });
    cx.run_until_parked();
    assert_eq!(taken().len(), 1);

    // At the ends it stays within the bar.
    point_at(cx, 0.);
    let picture = cx.debug_bounds("seek-picture").unwrap();
    assert!((picture.left() - bar.left()).abs() < gpui::px(1.));
    // One that was looked at before is not taken again.
    taken();
    point_at(cx, 0.25);
    assert!(cx.debug_bounds("seek-picture").is_some());
    assert_eq!(taken(), [0.; 0]);

    // Dragging shows where it would seek to.
    let from = cx.debug_bounds("seek").unwrap().center();
    let at = point(middle, from.y);
    cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::default());
    let to = point(bar.left() + bar.size.width * 0.4, from.y);
    cx.simulate_mouse_move(to, Some(MouseButton::Left), Modifiers::default());
    cx.run_until_parked();
    let dragged = taken();
    assert!((dragged[0] - 1440.).abs() < 4., "{dragged:?}");
    let picture = cx.debug_bounds("seek-picture").unwrap();
    assert!((picture.center().x - to.x).abs() < gpui::px(1.));
    cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::default());

    // The pointer leaves the bar, and the picture goes.
    cx.simulate_mouse_move(
        point(from.x, bar.top() - gpui::px(60.)),
        None,
        Modifiers::default(),
    );
    cx.run_until_parked();
    assert!(cx.debug_bounds("seek-picture").is_none());
    assert!(cx.debug_bounds("seek-tip").is_none());
}

/// A title that gets artwork, or another, shows it without a wait: matching
/// it to the catalog does that to a card on screen.
#[gpui::test]
fn new_artwork_shows_at_once(cx: &mut TestAppContext) {
    let (shell, cx) = open_store(cx, super::journey::ada_store(false).0, 0, Some("Ada"));
    shell.update(cx, |s, cx| {
        let mut get = |artwork| s.posters.get(7, artwork, 20, 30, cx);
        assert!(matches!(get(None), Poster::Missing));
        assert!(matches!(get(Some("/a.jpg")), Poster::Pending));
    });
}

#[gpui::test]
fn a_part_that_has_not_arrived_shows_its_time(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 50);
    let _sent = fake_session(&shell, cx);
    playing(&shell, cx);
    point_at(cx, 0.2);
    assert!(cx.debug_bounds("seek-picture").is_some());
    point_at(cx, 0.9);
    let tip = cx.debug_bounds("seek-tip").expect("the time");
    assert!(cx.debug_bounds("seek-picture").is_none(), "not another's");
    assert!(tip.size.height < gpui::px(40.));
    assert_eq!(taken().len(), 2);

    // It is not asked for with every frame, only again after a while.
    snapshot(&shell, cx, 2., 11., 3600.);
    cx.run_until_parked();
    assert_eq!(taken(), [0.; 0]);
    cx.executor().advance_clock(Duration::from_secs(6));
    shell.update(cx, |s, _| {
        s.take_picture = |ask| {
            TAKEN.with(|t| t.borrow_mut().push(ask.at));
            Ok(Picture {
                width: 90,
                height: 160,
                bgra: vec![255; 90 * 160 * 4],
            })
        };
    });
    snapshot(&shell, cx, 3., 12., 3600.);
    cx.run_until_parked();
    assert_eq!(taken().len(), 1);
    // An upright video is no taller than a wide one could be.
    let picture = cx.debug_bounds("seek-picture").expect("it came");
    assert_eq!(f32::from(picture.size.height), 150.);
}

#[gpui::test]
fn another_source_has_its_own_pictures(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 50);
    let _sent = fake_session(&shell, cx);
    playing(&shell, cx);
    point_at(cx, 0.2);
    assert_eq!(taken().len(), 1);
    let plays = |origin, cx: &mut VisualTestContext| {
        shell.update(cx, |s, cx| {
            s.session.as_mut().unwrap().switcher.origin = Some(origin);
            cx.notify();
        });
        cx.run_until_parked();
    };
    plays(torrent_origin('b'), cx);
    assert_eq!(taken().len(), 1, "taken from the new source");
    assert!(cx.debug_bounds("seek-picture").is_some());

    // A file without any is asked once, wherever the pointer goes.
    plays(Origin::File("song.mkv".into()), cx);
    point_at(cx, 0.3);
    point_at(cx, 0.4);
    assert_eq!(taken().len(), 1);
    assert!(cx.debug_bounds("seek-picture").is_none());
    assert!(cx.debug_bounds("seek-tip").is_some());
}
