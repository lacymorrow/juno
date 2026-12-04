//! # Can the pointer reach this element?
//!
//! Two questions a pointer click has to answer before it is sent, both read
//! from the target app's accessibility tree (rules ported from orca, see
//! `THIRD_PARTY_NOTICES.md`):
//!
//! 1. **Is it on screen?** A row below the fold has a frame, but nobody is
//!    there to click. The app is asked to scroll it into view once (one attempt,
//!    so a bad target cannot drag the person's view around), the frame is
//!    re-read until it stops moving, and the click goes where the element
//!    shows. An element bigger than its scroll area is clicked on the part
//!    that is visible; scrolling cannot make all of it fit.
//! 2. **Is something on top of it?** The app is asked what is topmost at the
//!    click point: the centre, then each quadrant. A sheet, popover or modal
//!    window of the same app covering every point blocks the click. Another
//!    app's window does not: the hit-test reads only the target app, and input
//!    is stamped with the window it is for.
//!
//! The decisions are pure functions over frames and ancestor chains, so they
//! are tested on recorded trees. The macOS calls at the bottom only read.

/// x, y, width, height in screen points.
pub type Frame = (f64, f64, f64, f64);

/// Sub-point rounding noise in a frame is not movement.
const TOLERANCE: f64 = 0.5;

/// Frame reads spent waiting for a scroll animation to stop.
pub const SETTLE_MAX_READS: usize = 40;
/// Pause between those reads.
pub const SETTLE_PAUSE_MS: u64 = 16;

// ── On screen? ──────────────────────────────────────────────────────────────

/// The part of `frame` inside `viewport`, if any of it is.
pub fn visible_part(frame: Frame, viewport: Frame) -> Option<Frame> {
    let left = frame.0.max(viewport.0);
    let top = frame.1.max(viewport.1);
    let right = (frame.0 + frame.2).min(viewport.0 + viewport.2);
    let bottom = (frame.1 + frame.3).min(viewport.1 + viewport.3);
    (right - left > TOLERANCE && bottom - top > TOLERANCE).then_some((
        left,
        top,
        right - left,
        bottom - top,
    ))
}

fn fully_inside(frame: Frame, viewport: Frame) -> bool {
    frame.0 >= viewport.0 - TOLERANCE
        && frame.1 >= viewport.1 - TOLERANCE
        && frame.0 + frame.2 <= viewport.0 + viewport.2 + TOLERANCE
        && frame.1 + frame.3 <= viewport.1 + viewport.3 + TOLERANCE
}

fn larger_than(frame: Frame, viewport: Frame) -> bool {
    frame.2 > viewport.2 + TOLERANCE || frame.3 > viewport.3 + TOLERANCE
}

/// Whether the app should be asked to scroll `frame` into `viewport`: it is
/// not all showing, and scrolling could help. An element larger than the
/// viewport that already shows somewhere is left alone, since no scroll position
/// shows all of it.
pub fn needs_scroll(frame: Frame, viewport: Frame) -> bool {
    if fully_inside(frame, viewport) {
        return false;
    }
    !(larger_than(frame, viewport) && visible_part(frame, viewport).is_some())
}

/// Where on screen the element can be clicked: all of it, or the part of it in
/// the viewport. `None` when none of it shows.
pub fn clickable_rect(frame: Frame, viewport: Option<Frame>) -> Option<Frame> {
    match viewport {
        Some(viewport) => visible_part(frame, viewport),
        None => Some(frame),
    }
}

/// The centre of `rect`, then the centre of each quadrant: the points tried,
/// in order, until one is not covered.
pub fn probe_points(rect: Frame) -> [(f64, f64); 5] {
    let (x, y, w, h) = rect;
    [
        (x + w / 2.0, y + h / 2.0),
        (x + w / 4.0, y + h / 4.0),
        (x + w * 0.75, y + h / 4.0),
        (x + w / 4.0, y + h * 0.75),
        (x + w * 0.75, y + h * 0.75),
    ]
}

/// Whether two reads of a frame are the same frame.
pub fn frames_settled(a: Frame, b: Frame) -> bool {
    (a.0 - b.0).abs() <= TOLERANCE
        && (a.1 - b.1).abs() <= TOLERANCE
        && (a.2 - b.2).abs() <= TOLERANCE
        && (a.3 - b.3).abs() <= TOLERANCE
}

/// Re-read a frame until two reads in a row agree, up to `max_reads`, and
/// return the last one. `None` when the element is gone. `pause` runs between
/// reads; a scroll animation moves the frame on every read until it ends, so
/// this ends as soon as it does, not after a fixed wait.
pub fn wait_until_settled(
    mut read: impl FnMut() -> Option<Frame>,
    max_reads: usize,
    mut pause: impl FnMut(),
) -> Option<Frame> {
    let mut previous = read()?;
    for _ in 1..max_reads {
        pause();
        let next = read()?;
        if frames_settled(previous, next) {
            return Some(next);
        }
        previous = next;
    }
    Some(previous)
}

// ── Covered? ────────────────────────────────────────────────────────────────

/// One element on the way from a node up to its window, as the cover check
/// reads it. `id` is shared by links that are the same element, so the target's
/// chain and the hit's chain can be compared.
#[derive(Debug, Clone, PartialEq)]
pub struct ChainLink {
    pub id: usize,
    pub role: String,
    pub subrole: Option<String>,
    pub modal: bool,
    pub name: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoverKind {
    Sheet,
    Popover,
    ModalWindow,
}

/// What is on top of a click point.
#[derive(Debug, Clone, PartialEq)]
pub struct Cover {
    pub kind: CoverKind,
    pub name: Option<String>,
}

impl Cover {
    /// `a sheet "Save As"`, for the line the model reads.
    pub fn describe(&self) -> String {
        let what = match self.kind {
            CoverKind::Sheet => "a sheet",
            CoverKind::Popover => "a popover",
            CoverKind::ModalWindow => "a modal window",
        };
        match self.name.as_deref().filter(|n| !n.trim().is_empty()) {
            Some(name) => format!("{what} \"{}\"", name.trim()),
            None => what.to_string(),
        }
    }
}

/// What covers the target at the point whose topmost element has ancestor chain
/// `hit` (the element first, its window last). `target` is the element's own
/// chain, in the same order.
///
/// Not covered: the topmost element is the target, is inside it (a label in a
/// button), or contains it (the row around a title, the scroll area, the
/// window): a container is not a cover. Covered only by a sheet, popover or
/// modal window of the app; any other overlap is left to the click, as before.
pub fn cover_of(target: &[ChainLink], hit: &[ChainLink]) -> Option<Cover> {
    let (target_self, hit_self) = (target.first()?, hit.first()?);
    if hit.iter().any(|link| link.id == target_self.id)
        || target.iter().any(|link| link.id == hit_self.id)
    {
        return None;
    }
    // Inside the target's own sheet or popover is not being covered by it.
    let in_target_surface = |link: &ChainLink| target.iter().any(|t| t.id == link.id);
    hit.iter().find_map(|link| {
        if in_target_surface(link) {
            return None;
        }
        let kind = match (link.role.as_str(), link.subrole.as_deref()) {
            ("AXSheet", _) => CoverKind::Sheet,
            ("AXPopover", _) => CoverKind::Popover,
            // Only a window that says it is modal. `AXDialog` is also what
            // inspectors and preferences panels report, and blocking on one of
            // those would stop a click that works today.
            ("AXWindow", _) if link.modal => CoverKind::ModalWindow,
            _ => return None,
        };
        // The surface's own title or none: borrowing the hit element's title
        // would name a button, not the sheet.
        Some(Cover {
            kind,
            name: link.name.clone(),
        })
    })
}

/// The first of `points` the topmost-element reads call clear, or the cover
/// found at the centre when every point is covered.
pub fn first_uncovered(
    points: &[(f64, f64); 5],
    mut cover_at: impl FnMut((f64, f64)) -> Option<Cover>,
) -> Result<(f64, f64), Cover> {
    let mut first_cover = None;
    for &point in points {
        match cover_at(point) {
            None => return Ok(point),
            Some(cover) => {
                first_cover.get_or_insert(cover);
            }
        }
    }
    // Every point was covered, so a cover was seen.
    first_cover.map_or(Ok(points[0]), Err)
}

// ── What the pointer click is told ──────────────────────────────────────────

/// Where a pointer click on an element may go.
#[derive(Debug, Clone, PartialEq)]
pub enum PointerTarget {
    /// Click here. `scrolled` when the app was asked to scroll first.
    Point { x: f64, y: f64, scrolled: bool },
    /// Something covers the element at every point tried: nothing is clicked.
    Covered(Cover),
    /// The element exists but none of it shows, and the app did not scroll it
    /// into view.
    OffScreen,
    /// The element is gone.
    Gone,
}

#[cfg(target_os = "macos")]
pub use macos_impl::pointer_target;

/// Without accessibility there is nothing to read, so nothing is clicked.
#[cfg(not(target_os = "macos"))]
pub fn pointer_target(_element: &crate::ax_elements::ElementRef, _pid: i32) -> PointerTarget {
    PointerTarget::Gone
}

#[cfg(target_os = "macos")]
mod macos_impl {
    use super::*;
    use crate::ax_elements::ElementRef;
    use accessibility::{AXAttribute, AXUIElement};
    use accessibility_sys::{
        kAXValueTypeCGPoint, kAXValueTypeCGSize, AXUIElementCopyElementAtPosition, AXValueGetValue,
        AXValueRef,
    };
    use core_foundation::base::{CFType, TCFType};
    use core_foundation::boolean::CFBoolean;
    use core_foundation::string::CFString;
    use core_foundation_sys::base::CFEqual;
    use core_graphics::geometry::{CGPoint, CGSize};
    use std::os::raw::c_void;

    /// The most ancestors read for one chain.
    const MAX_CHAIN: usize = 60;

    fn string_attr(element: &AXUIElement, name: &str) -> Option<String> {
        let attr = AXAttribute::<CFType>::new(&CFString::new(name));
        let value = element.attribute(&attr).ok()?;
        value.downcast::<CFString>().map(|s| s.to_string())
    }

    fn frame_of(element: &AXUIElement) -> Option<Frame> {
        let read = |name: &str, kind: u32, out: *mut c_void| -> bool {
            let attr = AXAttribute::<CFType>::new(&CFString::new(name));
            let Ok(value) = element.attribute(&attr) else {
                return false;
            };
            unsafe { AXValueGetValue(value.as_CFTypeRef() as AXValueRef, kind, out) }
        };
        let mut origin = CGPoint::new(0.0, 0.0);
        let mut size = CGSize::new(0.0, 0.0);
        let ok = read(
            "AXPosition",
            kAXValueTypeCGPoint,
            &mut origin as *mut CGPoint as *mut c_void,
        ) && read(
            "AXSize",
            kAXValueTypeCGSize,
            &mut size as *mut CGSize as *mut c_void,
        );
        (ok && size.width > 0.0 && size.height > 0.0).then_some((
            origin.x,
            origin.y,
            size.width,
            size.height,
        ))
    }

    /// The element's parent, with the short messaging timeout set on it: a
    /// timeout belongs to one element object, so every node the walks below
    /// reach needs its own.
    fn parent_of(element: &AXUIElement) -> Option<AXUIElement> {
        let parent: AXUIElement = element.attribute(&AXAttribute::parent()).ok()?;
        let _ = parent.set_messaging_timeout(1.0);
        Some(parent)
    }

    /// The frame of the nearest scroll area around the element, if any.
    ///
    /// Known limits, both accepted: only the nearest area counts, so an element
    /// clipped by an outer area (a web view inside a pane) reads as visible; and
    /// the area's frame includes its scroll bars and any sticky header, so an
    /// element under one reads as visible. The app's own `AXScrollToVisible`
    /// copes with nesting when it is asked.
    fn viewport_of(element: &AXUIElement) -> Option<Frame> {
        let mut current = parent_of(element)?;
        for _ in 0..MAX_CHAIN {
            if string_attr(&current, "AXRole").as_deref() == Some("AXScrollArea") {
                return frame_of(&current);
            }
            current = parent_of(&current)?;
        }
        None
    }

    fn same(a: &AXUIElement, b: &AXUIElement) -> bool {
        unsafe { CFEqual(a.as_CFTypeRef(), b.as_CFTypeRef()) != 0 }
    }

    /// An element and its ancestors, with ids shared with `known` wherever the
    /// same element appears in both.
    fn chain(
        element: &AXUIElement,
        known: &[(usize, AXUIElement)],
        next_id: &mut usize,
    ) -> (Vec<ChainLink>, Vec<(usize, AXUIElement)>) {
        let mut links = Vec::new();
        let mut elements = Vec::new();
        let mut current = Some(element.clone());
        while let Some(node) = current.take() {
            if links.len() >= MAX_CHAIN {
                break;
            }
            let id = known
                .iter()
                .find(|(_, other)| same(other, &node))
                .map(|(id, _)| *id)
                .unwrap_or_else(|| {
                    *next_id += 1;
                    *next_id
                });
            let modal = node
                .attribute(&AXAttribute::<CFType>::new(&CFString::new("AXModal")))
                .ok()
                .and_then(|v| v.downcast::<CFBoolean>())
                .is_some_and(bool::from);
            links.push(ChainLink {
                id,
                role: string_attr(&node, "AXRole").unwrap_or_default(),
                subrole: string_attr(&node, "AXSubrole"),
                modal,
                name: string_attr(&node, "AXTitle").filter(|t| !t.trim().is_empty()),
            });
            elements.push((id, node.clone()));
            current = parent_of(&node);
        }
        (links, elements)
    }

    /// What is topmost in app `pid` at a screen point.
    fn topmost_at(pid: i32, point: (f64, f64)) -> Option<AXUIElement> {
        let app = AXUIElement::application(pid);
        let _ = app.set_messaging_timeout(1.0);
        let mut found: accessibility_sys::AXUIElementRef = std::ptr::null_mut();
        let error = unsafe {
            AXUIElementCopyElementAtPosition(
                app.as_concrete_TypeRef(),
                point.0 as f32,
                point.1 as f32,
                &mut found,
            )
        };
        if error != 0 || found.is_null() {
            return None;
        }
        // Create Rule: the caller owns the returned reference.
        let hit = unsafe { AXUIElement::wrap_under_create_rule(found) };
        let _ = hit.set_messaging_timeout(1.0);
        Some(hit)
    }

    /// Ask the app to scroll the element into view, once. An app that does not
    /// offer the action is left as it was.
    fn scroll_to_visible(element: &AXUIElement) -> bool {
        element
            .perform_action(&CFString::new("AXScrollToVisible"))
            .is_ok()
    }

    /// Work out where a pointer click on `element` (an element of app `pid`) may
    /// go. Blocking: it reads another app's accessibility tree.
    pub fn pointer_target(element: &ElementRef, pid: i32) -> PointerTarget {
        let element = &element.0;
        // A hung app must not hold this thread through every read below.
        let _ = element.set_messaging_timeout(1.0);
        let Some(mut frame) = frame_of(element) else {
            return PointerTarget::Gone;
        };
        let viewport = viewport_of(element);
        // True only when the element actually moved: `AXScrollToVisible` can
        // return success and leave everything where it was.
        let mut scrolled = false;
        if viewport.is_some_and(|viewport| needs_scroll(frame, viewport))
            && scroll_to_visible(element)
        {
            let before = frame;
            match wait_until_settled(
                || frame_of(element),
                SETTLE_MAX_READS,
                || std::thread::sleep(std::time::Duration::from_millis(SETTLE_PAUSE_MS)),
            ) {
                Some(settled) => {
                    scrolled = !frames_settled(before, settled);
                    frame = settled;
                }
                None => return PointerTarget::Gone,
            }
        }
        // The scroll area itself may have moved with the layout; read it fresh.
        let viewport = if scrolled {
            viewport_of(element)
        } else {
            viewport
        };
        let Some(rect) = clickable_rect(frame, viewport) else {
            return PointerTarget::OffScreen;
        };

        let mut next_id = 0usize;
        let (target_chain, target_elements) = chain(element, &[], &mut next_id);
        let cover_at = |point: (f64, f64)| -> Option<Cover> {
            let hit = topmost_at(pid, point)?;
            let (hit_chain, _) = chain(&hit, &target_elements, &mut next_id);
            cover_of(&target_chain, &hit_chain)
        };
        match first_uncovered(&probe_points(rect), cover_at) {
            Ok((x, y)) => PointerTarget::Point { x, y, scrolled },
            Err(cover) => PointerTarget::Covered(cover),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(id: usize, role: &str) -> ChainLink {
        ChainLink {
            id,
            role: role.to_string(),
            subrole: None,
            modal: false,
            name: None,
        }
    }

    fn named(mut l: ChainLink, name: &str) -> ChainLink {
        l.name = Some(name.to_string());
        l
    }

    /// A window with a list, and the row we want: window(1) > scroll(2) > row(10).
    fn row_chain() -> Vec<ChainLink> {
        vec![
            named(link(10, "AXButton"), "Row 40"),
            link(2, "AXScrollArea"),
            link(1, "AXWindow"),
        ]
    }

    const LIST: Frame = (0.0, 100.0, 300.0, 400.0);

    // ── a lower row in a long list ──

    #[test]
    fn a_row_below_the_fold_is_scrolled_to_once() {
        let row = (0.0, 900.0, 300.0, 24.0);
        assert!(needs_scroll(row, LIST));
        // Not visible yet, so there is nowhere to click until it is.
        assert_eq!(clickable_rect(row, Some(LIST)), None);
    }

    #[test]
    fn a_row_in_view_is_not_scrolled() {
        let row = (0.0, 200.0, 300.0, 24.0);
        assert!(!needs_scroll(row, LIST));
        assert_eq!(clickable_rect(row, Some(LIST)), Some(row));
    }

    #[test]
    fn a_row_half_cut_off_is_scrolled_and_then_clicked_where_it_shows() {
        let cut = (0.0, 488.0, 300.0, 24.0);
        assert!(needs_scroll(cut, LIST));
        // After the scroll it is inside the viewport.
        let shown = (0.0, 470.0, 300.0, 24.0);
        assert!(!needs_scroll(shown, LIST));
        let rect = clickable_rect(cut, Some(LIST)).expect("part of it shows");
        assert_eq!(rect, (0.0, 488.0, 300.0, 12.0));
    }

    #[test]
    fn an_element_with_no_scroll_area_is_never_scrolled() {
        assert_eq!(
            clickable_rect((5.0, 5.0, 10.0, 10.0), None),
            Some((5.0, 5.0, 10.0, 10.0))
        );
    }

    // ── an element larger than its scroll area ──

    #[test]
    fn an_oversized_element_is_clicked_on_the_part_that_shows() {
        let tall = (0.0, 50.0, 300.0, 1000.0);
        assert!(!needs_scroll(tall, LIST));
        assert_eq!(
            clickable_rect(tall, Some(LIST)),
            Some((0.0, 100.0, 300.0, 400.0))
        );
        let [centre, ..] = probe_points(clickable_rect(tall, Some(LIST)).expect("shows"));
        assert_eq!(centre, (150.0, 300.0));
    }

    #[test]
    fn an_oversized_element_that_does_not_show_is_scrolled_to() {
        assert!(needs_scroll((0.0, 900.0, 300.0, 1000.0), LIST));
    }

    // ── waiting for the scroll to stop ──

    #[test]
    fn the_frame_is_reread_until_it_stops_moving() {
        let mut reads = vec![
            (0.0, 900.0, 10.0, 10.0),
            (0.0, 700.0, 10.0, 10.0),
            (0.0, 480.0, 10.0, 10.0),
            (0.0, 480.0, 10.0, 10.0),
            (0.0, 0.0, 10.0, 10.0), // never read
        ]
        .into_iter();
        let mut pauses = 0;
        let settled = wait_until_settled(|| reads.next(), 40, || pauses += 1);
        assert_eq!(settled, Some((0.0, 480.0, 10.0, 10.0)));
        assert_eq!(pauses, 3, "stopped at the first repeat, no fixed wait");
    }

    #[test]
    fn an_element_that_vanishes_mid_scroll_is_gone() {
        let mut reads = vec![Some((0.0, 900.0, 10.0, 10.0)), None].into_iter();
        assert_eq!(
            wait_until_settled(|| reads.next().flatten(), 40, || {}),
            None
        );
    }

    #[test]
    fn a_frame_that_never_settles_gives_up_with_the_last_read() {
        let mut y = 0.0;
        let last = wait_until_settled(
            || {
                y += 10.0;
                Some((0.0, y, 1.0, 1.0))
            },
            5,
            || {},
        );
        assert_eq!(last, Some((0.0, 50.0, 1.0, 1.0)));
    }

    // ── an element under a sheet ──

    fn sheet_hit() -> Vec<ChainLink> {
        vec![
            named(link(20, "AXButton"), "Cancel"),
            named(link(21, "AXSheet"), "Save As"),
            link(1, "AXWindow"),
        ]
    }

    #[test]
    fn a_sheet_over_the_element_covers_it() {
        let cover = cover_of(&row_chain(), &sheet_hit()).expect("covered");
        assert_eq!(cover.kind, CoverKind::Sheet);
        assert_eq!(cover.describe(), "a sheet \"Save As\"");
    }

    #[test]
    fn an_untitled_sheet_is_not_named_after_the_button_that_was_hit() {
        let hit = vec![
            named(link(20, "AXButton"), "Cancel"),
            link(21, "AXSheet"),
            link(1, "AXWindow"),
        ];
        let cover = cover_of(&row_chain(), &hit).expect("covered");
        assert_eq!(cover.name, None);
        assert_eq!(cover.describe(), "a sheet");
    }

    #[test]
    fn a_non_modal_dialog_window_does_not_block() {
        // An inspector or a preferences panel reports AXDialog without AXModal.
        let mut panel = link(70, "AXWindow");
        panel.subrole = Some("AXDialog".to_string());
        assert_eq!(cover_of(&row_chain(), &[link(71, "AXButton"), panel]), None);
    }

    #[test]
    fn a_popover_and_a_modal_window_cover_it_too() {
        let popover = vec![
            link(30, "AXStaticText"),
            link(31, "AXPopover"),
            link(1, "AXWindow"),
        ];
        assert_eq!(
            cover_of(&row_chain(), &popover).map(|c| c.kind),
            Some(CoverKind::Popover)
        );
        let mut dialog = link(40, "AXWindow");
        dialog.modal = true;
        let modal = vec![link(41, "AXButton"), dialog];
        assert_eq!(
            cover_of(&row_chain(), &modal).map(|c| c.kind),
            Some(CoverKind::ModalWindow)
        );
    }

    #[test]
    fn the_target_inside_a_container_is_not_covered_by_it() {
        // The topmost element is the scroll area around the row.
        let container = vec![link(2, "AXScrollArea"), link(1, "AXWindow")];
        assert_eq!(cover_of(&row_chain(), &container), None);
        // Or the row itself, or a label inside it.
        let itself = row_chain();
        assert_eq!(cover_of(&row_chain(), &itself), None);
        let label = vec![
            link(11, "AXStaticText"),
            link(10, "AXButton"),
            link(2, "AXScrollArea"),
        ];
        assert_eq!(cover_of(&row_chain(), &label), None);
    }

    #[test]
    fn an_element_inside_the_sheet_is_not_covered_by_the_sheet() {
        let in_sheet = vec![
            named(link(20, "AXButton"), "Cancel"),
            named(link(21, "AXSheet"), "Save As"),
            link(1, "AXWindow"),
        ];
        let target = in_sheet.clone();
        assert_eq!(cover_of(&target, &in_sheet), None);
        // A sibling button in the same sheet.
        let sibling = vec![
            link(22, "AXButton"),
            named(link(21, "AXSheet"), "Save As"),
            link(1, "AXWindow"),
        ];
        assert_eq!(cover_of(&target, &sibling), None);
    }

    #[test]
    fn an_ordinary_overlap_is_left_to_the_click() {
        let other = vec![
            link(60, "AXImage"),
            link(61, "AXGroup"),
            link(1, "AXWindow"),
        ];
        assert_eq!(cover_of(&row_chain(), &other), None);
    }

    // ── trying the quadrants ──

    #[test]
    fn the_centre_then_each_quadrant_is_tried() {
        let points = probe_points((0.0, 0.0, 100.0, 40.0));
        assert_eq!(points[0], (50.0, 20.0));
        assert_eq!(points[1], (25.0, 10.0));
        assert_eq!(points[4], (75.0, 30.0));
    }

    #[test]
    fn a_covered_centre_falls_to_a_quadrant_that_is_clear() {
        let cover = Cover {
            kind: CoverKind::Popover,
            name: None,
        };
        let points = probe_points((0.0, 0.0, 100.0, 40.0));
        let result = first_uncovered(&points, |p| {
            (p.0 <= 50.0 && p.1 <= 20.0).then(|| cover.clone())
        });
        // Centre (50, 20) and top-left (25, 10) are covered; top-right is not.
        assert_eq!(result, Ok((75.0, 10.0)));
    }

    #[test]
    fn covered_at_every_point_reports_the_cover_and_clicks_nothing() {
        let cover = Cover {
            kind: CoverKind::Sheet,
            name: Some("Save As".to_string()),
        };
        let points = probe_points((0.0, 0.0, 100.0, 40.0));
        assert_eq!(
            first_uncovered(&points, |_| Some(cover.clone())),
            Err(cover)
        );
    }

    #[test]
    fn a_failed_hit_test_does_not_block() {
        let points = probe_points((0.0, 0.0, 100.0, 40.0));
        assert_eq!(first_uncovered(&points, |_| None), Ok((50.0, 20.0)));
    }
}
