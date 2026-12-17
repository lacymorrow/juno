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
//!    shows. A scroll area's sticky header is taken off the top of what counts
//!    as in view, or a row is scrolled to rest underneath it and the click
//!    lands on the header. An element bigger than its scroll area is clicked on
//!    the part that is visible; scrolling cannot make all of it fit.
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

/// Scrolled a few points past the edge, so a row brought to rest exactly on
/// the boundary is not left a rounding error short of showing.
const SCROLL_MARGIN: f64 = 4.0;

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

/// The band a scroll area's sticky header occupies: the union of the header
/// element's own frame and its children's frames.
///
/// The children are not an embellishment. AppKit does not report the band on
/// the header itself: Finder's file list answers `AXHeader` with an `AXGroup`
/// whose frame is `(419,213 744x0)` — **zero height** — while its column
/// buttons are 28 points tall at the same origin (measured against Finder,
/// 2026-12-05, LAC-9304). Reading the group's own frame alone yields a
/// zero-point correction, which is no correction at all.
///
/// `None` when nothing readable has height, which is the answer for a list
/// with no header: then there is no band to take off.
pub fn header_band(own: Option<Frame>, children: &[Frame]) -> Option<Frame> {
    let band = own
        .into_iter()
        .chain(children.iter().copied())
        .reduce(|a, b| {
            let left = a.0.min(b.0);
            let top = a.1.min(b.1);
            let right = (a.0 + a.2).max(b.0 + b.2);
            let bottom = (a.1 + a.3).max(b.1 + b.3);
            (left, top, right - left, bottom - top)
        })?;
    let readable =
        band.0.is_finite() && band.1.is_finite() && band.2.is_finite() && band.3.is_finite();
    // A band with no height is no band: that is the zero-height header group on
    // its own, and taking nothing off the top is the right answer for it.
    (readable && band.3 > TOLERANCE).then_some(band)
}

/// A scroll area's viewport: its frame, with a sticky header taken off the top.
///
/// The area's frame includes its sticky header, so an element scrolled "into
/// view" against the bare frame comes to rest *under* the header while
/// `clickable_rect` still calls it visible. Live, that put the click on
/// Finder's Name column header and re-sorted the person's window instead of
/// reaching the row it had just scrolled to (measured 2026-12-05, LAC-9304).
/// This module's own comments had recorded that as an accepted limit; Finder,
/// the archetypal long list, is where accepting it stops being tenable.
///
/// Only a band that starts at or above the area's top is taken off. A header
/// is sticky by definition, so one beginning lower down is something else, and
/// clipping on it would hide content that genuinely shows.
pub fn viewport_below_header(area: Frame, header: Option<Frame>) -> Frame {
    let Some(band) = header else { return area };
    let band_bottom = band.1 + band.3;
    let area_bottom = area.1 + area.3;
    if band.1 > area.1 + TOLERANCE || band_bottom <= area.1 + TOLERANCE {
        return area;
    }
    let top = band_bottom.min(area_bottom);
    (area.0, top, area.2, (area_bottom - top).max(0.0))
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

/// How far the content must move for `frame` to sit inside `viewport`:
/// positive to scroll down, negative up, zero when it already fits vertically.
///
/// An element taller than the viewport is brought to the nearer edge, which
/// fills the viewport with it; no scroll position shows all of it.
fn scroll_delta(frame: Frame, viewport: Frame) -> f64 {
    let below = (frame.1 + frame.3) - (viewport.1 + viewport.3);
    let above = viewport.1 - frame.1;
    if below > TOLERANCE {
        below + SCROLL_MARGIN
    } else if above > TOLERANCE {
        -(above + SCROLL_MARGIN)
    } else {
        0.0
    }
}

/// The scrollable range in points: the content's height less the height of the
/// visible content, which is the scroll **area's** height and *not* the
/// viewport the element has to land inside.
///
/// That distinction is the whole of this function.
/// [`viewport_below_header`] shortens the viewport by a sticky header's band so
/// a row comes to rest below the header, and that shortened rect is the right
/// one for [`scroll_delta`] and [`clickable_rect`]. It is the wrong one here:
/// AppKit scrolls the document *under* the header, so the bar's value maps over
/// the content less the full area.
///
/// Measured against Finder's `/usr/bin` list on 2026-12-07 (LAC-9304) by
/// writing the bar and reading the document's origin back: content 18525, area
/// 348, header band 28. Writing `1.0` moved the document **18175** points,
/// which is the content less the area (18177, a 2 point inset) and not the
/// content less the header-corrected viewport (18205). Writing `0.5` moved it
/// 9087.5, exactly half, so the mapping is linear over that range.
///
/// Using the viewport here overstates the range by the header's height, and
/// every write then undershoots by `delta * header / range`. That is invisible
/// on a short scroll (0.5 points over 324) and reaches the full header height
/// on a long one, which leaves a row wholly outside the viewport and gets the
/// click refused as off-screen: the bug this file exists to fix.
pub fn scroll_range(content: f64, area: Frame) -> f64 {
    content - area.3
}

/// The value to write on a scroll area's vertical scroll bar to bring `frame`
/// into `viewport`, given the bar's `current` value (0 to 1) and the scrollable
/// `range` in points, which is [`scroll_range`] and not the viewport's height.
///
/// `None` when the element already fits vertically, when there is nothing to
/// scroll, or when the write would not move the bar — each a case where writing
/// it would be a change for its own sake.
///
/// This exists because `AXScrollToVisible` is not the universal answer the name
/// suggests. AppKit's table and outline rows do not implement it: Finder's file
/// list answers `kAXErrorActionUnsupported` on the row and the cell, and offers
/// the action on nothing in the chain, while the same tree reports its vertical
/// scroll bar's value as settable and honours a write to it (measured against
/// Finder, LAC-9304). Without this, every row below the fold in an AppKit list
/// is refused instead of clicked.
pub fn scroll_bar_value(frame: Frame, viewport: Frame, current: f64, range: f64) -> Option<f64> {
    if !current.is_finite() || !range.is_finite() || range <= TOLERANCE {
        return None;
    }
    let delta = scroll_delta(frame, viewport);
    if delta == 0.0 {
        return None;
    }
    let next = (current + delta / range).clamp(0.0, 1.0);
    (next != current).then_some(next)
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

/// Where an element came to rest after a scroll was asked for, re-reading its
/// frame until it has moved and then stopped. `None` when the element is gone.
/// `pause` runs between reads, so this ends when the animation does rather
/// than after a fixed wait.
///
/// **Two equal reads do not end the wait while the frame is still `before`.**
/// A scroll animation does not start on the same tick it was asked for, so
/// taking the first two agreeing reads as the answer returns the frame from
/// before the scroll: the click is then aimed at the element's old position and
/// the view is reported as not having moved (LAC-9304, review of #1157).
///
/// The returned frame equals `before` when the app moved nothing at all, which
/// is the caller's signal that asking did not work.
pub fn settle_after_scroll(
    before: Frame,
    mut read: impl FnMut() -> Option<Frame>,
    max_reads: usize,
    mut pause: impl FnMut(),
) -> Option<Frame> {
    let mut previous = before;
    let mut moved = false;
    for _ in 0..max_reads {
        pause();
        let next = read()?;
        if moved && frames_settled(previous, next) {
            return Some(next);
        }
        moved |= !frames_settled(before, next);
        previous = next;
    }
    Some(previous)
}

/// Bring an element into view with at most one movement of the view, and
/// report where it came to rest. `None` when the element is gone.
///
/// `ask` asks the app (`AXScrollToVisible`), `write_bar` writes the scroll
/// area's bar, and `settle` waits for the frame to come to rest.
///
/// **Only movement counts as a scroll.** `ask` reporting success is not
/// evidence: AppKit's table and outline rows answer the action with an error,
/// and an app may equally accept it and move nothing — the same situation, and
/// one that must still reach the bar, or every row below the fold in such a
/// list is refused instead of clicked, which is the case this module exists
/// for (LAC-9304).
///
/// The bar is written only when asking moved nothing, and only once, so a bad
/// target cannot walk the person's view around.
pub fn scroll_into_view_once(
    before: Frame,
    mut ask: impl FnMut() -> bool,
    mut write_bar: impl FnMut() -> bool,
    mut settle: impl FnMut() -> Option<Frame>,
) -> Option<Frame> {
    let mut settled = if ask() { settle()? } else { before };
    if frames_settled(before, settled) && write_bar() {
        settled = settle()?;
    }
    Some(settled)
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
    /// `scrolled` when the view was moved before the cover was found, so the
    /// caller can say the person's view changed even though nothing was clicked.
    Covered { cover: Cover, scrolled: bool },
    /// The element exists but none of it shows. `scrolled` when the one
    /// permitted scroll was attempted and still did not bring it into view.
    OffScreen { scrolled: bool },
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
        kAXValueTypeCGPoint, kAXValueTypeCGSize, AXUIElementCopyElementAtPosition,
        AXUIElementSetAttributeValue, AXValueGetValue, AXValueRef,
    };
    use core_foundation::base::{CFType, TCFType};
    use core_foundation::boolean::CFBoolean;
    use core_foundation::number::CFNumber;
    use core_foundation::string::CFString;
    use core_foundation_sys::base::CFEqual;
    use core_graphics::geometry::{CGPoint, CGSize};
    use std::os::raw::c_void;
    use tracing::{debug, warn};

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

    /// The nearest scroll area around the element, if any.
    ///
    /// Known limits: only the nearest area counts, so an element clipped by an
    /// outer area (a web view inside a pane) reads as visible; and the area's
    /// frame includes its scroll bars, so an element under one reads as
    /// visible. A **sticky header** used to be on this list and is not any
    /// more: `viewport_of` takes it off the top, because accepting it meant
    /// scrolling a row to rest underneath the header and clicking the header
    /// (LAC-9304).
    fn scroll_area_of(element: &AXUIElement) -> Option<AXUIElement> {
        let mut current = parent_of(element)?;
        for _ in 0..MAX_CHAIN {
            if string_attr(&current, "AXRole").as_deref() == Some("AXScrollArea") {
                return Some(current);
            }
            current = parent_of(&current)?;
        }
        None
    }

    fn number_attr(element: &AXUIElement, name: &str) -> Option<f64> {
        let attr = AXAttribute::<CFType>::new(&CFString::new(name));
        let value = element.attribute(&attr).ok()?;
        value.downcast::<CFNumber>()?.to_f64()
    }

    /// The area's vertical scroll bar, if it has one.
    fn vertical_scroll_bar(area: &AXUIElement) -> Option<AXUIElement> {
        let attr = AXAttribute::<CFType>::new(&CFString::new("AXVerticalScrollBar"));
        let bar = area.attribute(&attr).ok()?.downcast::<AXUIElement>()?;
        // A timeout belongs to one element object, so the bar needs its own.
        let _ = bar.set_messaging_timeout(1.0);
        Some(bar)
    }

    /// The element's children, each with the short messaging timeout set on it:
    /// a timeout belongs to one element object, so a hung app cannot hold this
    /// thread through a read of a child it handed back.
    fn children_of(element: &AXUIElement) -> Vec<AXUIElement> {
        element
            .attribute(&AXAttribute::children())
            .map(|children| {
                children
                    .iter()
                    .map(|child| {
                        let child = (*child).clone();
                        let _ = child.set_messaging_timeout(1.0);
                        child
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The element an area's content reports as its header, if any.
    fn header_of(element: &AXUIElement) -> Option<AXUIElement> {
        let attr = AXAttribute::<CFType>::new(&CFString::new("AXHeader"));
        let header = element.attribute(&attr).ok()?.downcast::<AXUIElement>()?;
        let _ = header.set_messaging_timeout(1.0);
        Some(header)
    }

    /// The band `area`'s sticky header occupies, if it has one.
    ///
    /// The area itself is asked first and then each child, because `AXHeader`
    /// is answered by the *content* element rather than by the scroll area:
    /// Finder's file list exposes it on the `AXOutline` inside the area, and
    /// the area answers with nothing. The same window's sidebar outline also
    /// answers with nothing, so a list without a header has no band taken off
    /// it (both measured 2026-12-05, LAC-9304).
    fn header_band_of(area: &AXUIElement) -> Option<Frame> {
        std::iter::once(area.clone())
            .chain(children_of(area))
            .find_map(|node| {
                let header = header_of(&node)?;
                let kids: Vec<Frame> = children_of(&header).iter().filter_map(frame_of).collect();
                header_band(frame_of(&header), &kids)
            })
    }

    /// Where the area actually shows content: its frame less any sticky header.
    /// This, not the bare frame, is the viewport every visibility and scroll
    /// decision is made against.
    fn viewport_of(area: &AXUIElement) -> Option<Frame> {
        Some(viewport_below_header(frame_of(area)?, header_band_of(area)))
    }

    /// The height of what the area scrolls: its tallest child that is not a
    /// scroll bar. The bars are skipped because a vertical one is as tall as the
    /// area, which would read as "nothing to scroll".
    fn content_height(area: &AXUIElement) -> Option<f64> {
        children_of(area)
            .iter()
            .filter(|child| string_attr(child, "AXRole").as_deref() != Some("AXScrollBar"))
            .filter_map(frame_of)
            .map(|frame| frame.3)
            .reduce(f64::max)
    }

    /// Write the area's vertical scroll bar so the element comes into view.
    ///
    /// One computed write, not a loop, so a bad target still cannot walk the
    /// person's view around. False when the area has no readable bar, no
    /// measurable content, or is already where it needs to be.
    fn scroll_by_bar(area: &AXUIElement, frame: Frame, viewport: Frame) -> bool {
        let Some(bar) = vertical_scroll_bar(area) else {
            return false;
        };
        let Some(current) = number_attr(&bar, "AXValue") else {
            return false;
        };
        let Some(content) = content_height(area) else {
            return false;
        };
        // The area's own height, not `viewport`: the bar's value maps over the
        // content less the whole area, because the document scrolls under the
        // sticky header. See [`scroll_range`], which has the measurement.
        let Some(area_frame) = frame_of(area) else {
            return false;
        };
        let Some(next) =
            scroll_bar_value(frame, viewport, current, scroll_range(content, area_frame))
        else {
            return false;
        };
        let value = CFNumber::from(next);
        let err = unsafe {
            AXUIElementSetAttributeValue(
                bar.as_concrete_TypeRef(),
                CFString::new("AXValue").as_concrete_TypeRef(),
                value.as_CFTypeRef(),
            )
        };
        err == 0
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
            let shared = known
                .iter()
                .find(|(_, other)| same(other, &node))
                .map(|(id, _)| *id);
            let id = shared.unwrap_or_else(|| {
                *next_id += 1;
                *next_id
            });
            let role = string_attr(&node, "AXRole").unwrap_or_default();
            // `cover_of` consults `modal` on an `AXWindow` link and nowhere
            // else, so reading it on every ancestor buys nothing and costs a
            // cross-process read per link on a chain up to `MAX_CHAIN` long.
            let modal = role == "AXWindow"
                && node
                    .attribute(&AXAttribute::<CFType>::new(&CFString::new("AXModal")))
                    .ok()
                    .and_then(|v| v.downcast::<CFBoolean>())
                    .is_some_and(bool::from);
            links.push(ChainLink {
                id,
                role,
                subrole: string_attr(&node, "AXSubrole"),
                modal,
                name: string_attr(&node, "AXTitle").filter(|t| !t.trim().is_empty()),
            });
            elements.push((id, node.clone()));
            // Everything above a link the target's chain already holds is
            // shared with it, and `cover_of` never reports a shared link as a
            // cover, so walking further cannot change the answer. Keeping this
            // link (not stopping before it) is what lets `cover_of` still see
            // that the target is an ancestor of the hit.
            if shared.is_some() {
                break;
            }
            current = parent_of(&node);
        }
        (links, elements)
    }

    /// What is topmost in app `pid` at a screen point.
    ///
    /// One coordinate space throughout: points (not pixels) with the origin at
    /// the top left of the primary display, y growing downward, which is what
    /// `AXPosition` reports and what `AXUIElementCopyElementAtPosition` expects.
    /// A display left of or above the primary one therefore has negative
    /// coordinates, and they are passed through unchanged; nothing here
    /// normalises per display, because the frames being compared come from the
    /// same space. **Untested on a negative-origin layout**: this Mac has one
    /// display (LAC-9304).
    ///
    /// The `f64` to `f32` narrowing is lossless at screen scale: `f32` holds
    /// every integer to 2^24, and these are points in the thousands.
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

    /// Ask the app to put the element in view, and report where it came to rest.
    /// `None` when the element is gone.
    ///
    /// `AXScrollToVisible` first: an app that implements it knows better than we
    /// do where to stop. AppKit's table and outline rows do not implement it, so
    /// the fallback writes the area's vertical scroll bar. The policy, including
    /// why an accepted action that moves nothing still reaches the bar, is
    /// `scroll_into_view_once`.
    fn scroll_into_view(
        element: &AXUIElement,
        area: &AXUIElement,
        frame: Frame,
        viewport: Frame,
    ) -> Option<Frame> {
        scroll_into_view_once(
            frame,
            || {
                element
                    .perform_action(&CFString::new("AXScrollToVisible"))
                    .is_ok()
            },
            || scroll_by_bar(area, frame, viewport),
            || {
                settle_after_scroll(
                    frame,
                    || frame_of(element),
                    SETTLE_MAX_READS,
                    || std::thread::sleep(std::time::Duration::from_millis(SETTLE_PAUSE_MS)),
                )
            },
        )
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
        let area = scroll_area_of(element);
        let viewport = area.as_ref().and_then(viewport_of);
        // True only when the element actually moved: the scroll can be refused,
        // or reported done and leave everything where it was.
        let mut scrolled = false;
        if let (Some(area), Some(viewport)) = (area.as_ref(), viewport) {
            if needs_scroll(frame, viewport) {
                let before = frame;
                match scroll_into_view(element, area, before, viewport) {
                    Some(settled) => {
                        scrolled = !frames_settled(before, settled);
                        if !scrolled {
                            debug!(
                                "[AX] asked to scroll an element into view and nothing moved; \
                                 clicking it only if part of it already shows"
                            );
                        }
                        frame = settled;
                    }
                    None => return PointerTarget::Gone,
                }
            }
        }
        // The scroll area itself may have moved with the layout; read it fresh.
        let viewport = if scrolled {
            scroll_area_of(element).as_ref().and_then(viewport_of)
        } else {
            viewport
        };
        let Some(rect) = clickable_rect(frame, viewport) else {
            return PointerTarget::OffScreen { scrolled };
        };

        let mut next_id = 0usize;
        let (target_chain, target_elements) = chain(element, &[], &mut next_id);
        // A hit-test the app answers with an error is not evidence that nothing
        // covers the point, but refusing the click on a failed read would stop
        // clicks that work today, so it is left to the click as before. Counted
        // so the one case that is indistinguishable from "nothing on top" — a
        // wedged app, where every read failed — leaves a trace.
        let mut hit_tests_failed = 0usize;
        let mut points_tried = 0usize;
        let mut cover_at = |point: (f64, f64)| -> Option<Cover> {
            points_tried += 1;
            let Some(hit) = topmost_at(pid, point) else {
                hit_tests_failed += 1;
                return None;
            };
            let (hit_chain, _) = chain(&hit, &target_elements, &mut next_id);
            cover_of(&target_chain, &hit_chain)
        };
        let points = probe_points(rect);
        let reached = first_uncovered(&points, &mut cover_at);
        // A click that does not land on the element's centre is the shape of
        // every reach bug on this ticket, and the point alone does not say so.
        if let Ok(point) = reached {
            if point != points[0] {
                debug!(
                    "[AX] the centre of this element was covered; clicking ({:.0},{:.0}) instead \
                     of ({:.0},{:.0})",
                    point.0, point.1, points[0].0, points[0].1
                );
            }
        }
        // Warn, not debug: this is the single case where the cover check is
        // silently inert, so a click lands with nothing known about what is on
        // top of it. It is what a wedged app looks like from here, and the
        // click still proceeds deliberately (refusing on a failed read would
        // stop clicks that work today). Both reviews of #1157 asked for it to
        // be findable in the log rather than only at debug level.
        if hit_tests_failed > 0 && hit_tests_failed == points_tried {
            warn!(
                "[AX] every hit test of this element failed ({hit_tests_failed} points); \
                 clicking it without knowing what is on top"
            );
        }
        match reached {
            Ok((x, y)) => PointerTarget::Point { x, y, scrolled },
            Err(cover) => PointerTarget::Covered { cover, scrolled },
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

    const START: Frame = (0.0, 900.0, 10.0, 10.0);

    #[test]
    fn the_frame_is_reread_until_it_stops_moving() {
        let mut reads = vec![
            (0.0, 700.0, 10.0, 10.0),
            (0.0, 480.0, 10.0, 10.0),
            (0.0, 480.0, 10.0, 10.0),
            (0.0, 0.0, 10.0, 10.0), // never read
        ]
        .into_iter();
        let mut pauses = 0;
        let settled = settle_after_scroll(START, || reads.next(), 40, || pauses += 1);
        assert_eq!(settled, Some((0.0, 480.0, 10.0, 10.0)));
        assert_eq!(pauses, 3, "stopped at the first repeat, no fixed wait");
    }

    /// The regression test for the second half of LAC-9304: a scroll animation
    /// does not start on the tick it was asked for, so the first reads still
    /// show the old frame. Ending the wait there returns the pre-scroll frame,
    /// which aims the click at where the element used to be and reports that
    /// the view never moved.
    #[test]
    fn a_scroll_that_starts_late_is_not_mistaken_for_one_that_never_moved() {
        let mut reads = vec![
            START, // animation has not started
            START, // still not: two agreeing reads, and not the answer
            (0.0, 700.0, 10.0, 10.0),
            (0.0, 480.0, 10.0, 10.0),
            (0.0, 480.0, 10.0, 10.0),
        ]
        .into_iter();
        assert_eq!(
            settle_after_scroll(START, || reads.next(), 40, || {}),
            Some((0.0, 480.0, 10.0, 10.0))
        );
    }

    #[test]
    fn a_scroll_the_app_accepted_and_ignored_comes_to_rest_where_it_started() {
        let mut pauses = 0;
        assert_eq!(
            settle_after_scroll(START, || Some(START), 4, || pauses += 1),
            Some(START),
            "unmoved is the caller's signal that asking did not work"
        );
        assert_eq!(pauses, 4, "spent the whole budget before giving up");
    }

    #[test]
    fn an_element_that_vanishes_mid_scroll_is_gone() {
        let mut reads = vec![Some(START), None].into_iter();
        assert_eq!(
            settle_after_scroll(START, || reads.next().flatten(), 40, || {}),
            None
        );
    }

    #[test]
    fn a_frame_that_never_settles_gives_up_with_the_last_read() {
        let mut y = 0.0;
        let last = settle_after_scroll(
            (0.0, 0.0, 1.0, 1.0),
            || {
                y += 10.0;
                Some((0.0, y, 1.0, 1.0))
            },
            5,
            || {},
        );
        assert_eq!(last, Some((0.0, 50.0, 1.0, 1.0)));
    }

    /// `chain()` stops walking the hit's ancestors at the first link the
    /// target's chain already holds, which saves a cross-process read per link
    /// above it on a chain up to `MAX_CHAIN` long. This pins why that is safe:
    /// a shared link and everything above it are shared, `cover_of` never
    /// reports a shared link as a cover, so the verdict cannot change. The
    /// shared link itself is kept, which is what lets `cover_of` still see that
    /// the target is an ancestor of the hit.
    #[test]
    fn truncating_the_hit_chain_at_shared_ancestry_does_not_change_the_verdict() {
        // window(1) > sheet(5) > button(6) hit, over window(1) > scroll(2) > row(10).
        let target = row_chain();
        let full = vec![
            link(6, "AXButton"),
            named(link(5, "AXSheet"), "Save As"),
            link(1, "AXWindow"),
        ];
        // Walking up from the button, the window is the first link the target
        // already holds, so that is where the walk stops: same chain here.
        let truncated = full.clone();
        assert_eq!(cover_of(&target, &full), cover_of(&target, &truncated));

        // And when the target is an ancestor of the hit, the walk stops on the
        // target itself, which is the link that says "not covered".
        let inside_target = vec![link(11, "AXStaticText"), link(10, "AXButton")];
        assert_eq!(cover_of(&target, &inside_target), None);
    }

    // ── asking, then the bar, at most once ──

    /// Scripted outcomes for one `scroll_into_view_once` call: what `ask` and
    /// `write_bar` answer, and where each `settle` finds the frame.
    fn run_scroll(
        ask: bool,
        bar: bool,
        settles: Vec<Frame>,
    ) -> (Option<Frame>, usize, usize, usize) {
        let (mut asks, mut bars, mut settled_calls) = (0, 0, 0);
        let mut settles = settles.into_iter();
        let out = scroll_into_view_once(
            START,
            || {
                asks += 1;
                ask
            },
            || {
                bars += 1;
                bar
            },
            || {
                settled_calls += 1;
                settles.next()
            },
        );
        (out, asks, bars, settled_calls)
    }

    /// The regression test for the first half of LAC-9304's second round: an
    /// app that *accepts* `AXScrollToVisible` and moves nothing used to be
    /// taken at its word, so the bar was never written and the row was refused.
    #[test]
    fn an_accepted_scroll_that_moved_nothing_still_writes_the_bar() {
        let moved = (0.0, 480.0, 10.0, 10.0);
        let (out, asks, bars, settles) = run_scroll(true, true, vec![START, moved]);
        assert_eq!(out, Some(moved));
        assert_eq!((asks, bars, settles), (1, 1, 2));
    }

    #[test]
    fn a_refused_scroll_writes_the_bar() {
        let moved = (0.0, 480.0, 10.0, 10.0);
        let (out, asks, bars, settles) = run_scroll(false, true, vec![moved]);
        assert_eq!(out, Some(moved), "the measured Finder case");
        assert_eq!(
            (asks, bars, settles),
            (1, 1, 1),
            "a refused action is not waited on"
        );
    }

    #[test]
    fn a_scroll_the_app_performed_leaves_the_bar_alone() {
        let moved = (0.0, 480.0, 10.0, 10.0);
        let (out, asks, bars, settles) = run_scroll(true, true, vec![moved]);
        assert_eq!(out, Some(moved));
        assert_eq!(
            (asks, bars, settles),
            (1, 0, 1),
            "the view moves at most once"
        );
    }

    #[test]
    fn the_bar_is_written_once_even_when_it_moves_nothing() {
        let (out, asks, bars, settles) = run_scroll(true, true, vec![START, START]);
        assert_eq!(out, Some(START), "still off-screen, and the caller refuses");
        assert_eq!((asks, bars, settles), (1, 1, 2), "no second write");
    }

    #[test]
    fn nothing_is_waited_on_when_the_action_and_the_bar_both_refuse() {
        let (out, asks, bars, settles) = run_scroll(false, false, vec![]);
        assert_eq!(out, Some(START));
        assert_eq!((asks, bars, settles), (1, 1, 0));
    }

    #[test]
    fn an_element_that_goes_while_the_bar_scroll_settles_is_gone() {
        let (out, _, bars, settles) = run_scroll(false, true, vec![]);
        assert_eq!(out, None);
        assert_eq!((bars, settles), (1, 1));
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

    // ── Scrolling a list that will not scroll itself ─────────────────────────
    //
    // Measured against Finder's file list, LAC-9304: `AXScrollToVisible` is
    // unsupported on the row (`kAXErrorActionUnsupported`) and on the cell, and
    // is offered by nothing in the chain, while the area's vertical scroll bar
    // reports its value as settable and honours a write. These pin the
    // arithmetic of that write.

    /// The scrollable range of a 400pt viewport over 2000pt of content.
    const RANGE: f64 = 2000.0 - 400.0;

    /// Where `frame` ends up once the bar moves from `current` to `next`.
    fn shifted(frame: Frame, current: f64, next: f64) -> Frame {
        (
            frame.0,
            frame.1 - (next - current) * RANGE,
            frame.2,
            frame.3,
        )
    }

    #[test]
    fn a_row_below_the_fold_gets_a_bar_write_that_brings_it_into_view() {
        let row = (0.0, 900.0, 300.0, 24.0);
        assert!(needs_scroll(row, LIST));
        let next = scroll_bar_value(row, LIST, 0.0, RANGE).expect("a bar value");
        assert!(next > 0.0, "{next} should scroll down");
        assert!(
            fully_inside(shifted(row, 0.0, next), LIST),
            "{:?} is still not in view",
            shifted(row, 0.0, next)
        );
    }

    #[test]
    fn a_row_above_the_fold_is_brought_back_down() {
        let row = (0.0, 20.0, 300.0, 24.0);
        assert!(needs_scroll(row, LIST));
        let next = scroll_bar_value(row, LIST, 0.5, RANGE).expect("a bar value");
        assert!(next < 0.5, "{next} should scroll up");
        assert!(fully_inside(shifted(row, 0.5, next), LIST));
    }

    #[test]
    fn a_row_in_view_is_not_written_to_the_bar() {
        let row = (0.0, 200.0, 300.0, 24.0);
        assert_eq!(scroll_bar_value(row, LIST, 0.3, RANGE), None);
    }

    #[test]
    fn a_list_with_nothing_to_scroll_is_left_alone() {
        let row = (0.0, 900.0, 300.0, 24.0);
        // Content no taller than the viewport: there is no scroll position to
        // move to, so writing the bar would only jolt the view.
        assert_eq!(scroll_bar_value(row, LIST, 0.0, 0.0), None);
        assert_eq!(scroll_bar_value(row, LIST, 0.0, -50.0), None);
    }

    #[test]
    fn the_bar_is_never_written_past_its_end() {
        let row = (0.0, 9000.0, 300.0, 24.0);
        let next = scroll_bar_value(row, LIST, 0.9, RANGE).expect("a bar value");
        assert_eq!(next, 1.0);
    }

    #[test]
    fn a_bar_already_at_its_end_is_not_written_again() {
        let row = (0.0, 9000.0, 300.0, 24.0);
        // Clamping would land on the value it already holds, and a write that
        // changes nothing is still a write the app may animate.
        assert_eq!(scroll_bar_value(row, LIST, 1.0, RANGE), None);
    }

    #[test]
    fn an_unreadable_bar_value_is_never_written() {
        let row = (0.0, 900.0, 300.0, 24.0);
        assert_eq!(scroll_bar_value(row, LIST, f64::NAN, RANGE), None);
        assert_eq!(scroll_bar_value(row, LIST, 0.0, f64::INFINITY), None);
    }

    #[test]
    fn an_oversized_row_below_the_fold_is_brought_to_the_edge_it_can_reach() {
        // Taller than the viewport, so no scroll position shows all of it: the
        // write has to fill the viewport with it rather than fit it.
        let row = (0.0, 900.0, 300.0, 900.0);
        let next = scroll_bar_value(row, LIST, 0.0, RANGE).expect("a bar value");
        let part = visible_part(shifted(row, 0.0, next), LIST).expect("some of it shows");
        assert!(part.3 > LIST.3 * 0.9, "only {}pt of it shows", part.3);
    }

    // ── A sticky header over the top of the list ─────────────────────────────
    //
    // Finder's /usr/bin window in list view, read off the live app on
    // 2026-12-05 (LAC-9304). The scroll area's frame starts at the same y as
    // the column header buttons, so the header sits inside it.

    /// The file list's `AXScrollArea`.
    const FINDER_LIST: Frame = (419.0, 213.0, 761.0, 348.0);
    /// What the outline answers `AXHeader` with: a group with **no height**.
    const FINDER_HEADER_GROUP: Frame = (419.0, 213.0, 744.0, 0.0);
    /// Its column buttons, which are where the 28 points of height live.
    const FINDER_HEADER_COLUMNS: [Frame; 3] = [
        (429.0, 213.0, 325.0, 28.0),
        (754.0, 213.0, 181.0, 28.0),
        (935.0, 213.0, 97.0, 28.0),
    ];

    fn finder_header() -> Option<Frame> {
        header_band(Some(FINDER_HEADER_GROUP), &FINDER_HEADER_COLUMNS)
    }

    // ── The bar's range is the area, not the header-corrected viewport ───────
    //
    // Measured on the same window on 2026-12-07 by writing the bar and reading
    // the document's origin back, because reasoning about which rect AppKit
    // scrolls under the header got it the wrong way round (LAC-9304).

    /// The `AXOutline`'s height: the only non-scrollbar child of the area, so
    /// the one `content_height` returns.
    const FINDER_CONTENT: f64 = 18525.0;
    /// Points the document actually moved for a full-throw write of `1.0`.
    /// `0.5` moved it exactly half of this, so the mapping is linear.
    const FINDER_TRUE_RANGE: f64 = 18175.0;

    /// Where `frame` comes to rest once the bar moves to `next`, moved by the
    /// range the **app** uses rather than the one the caller passed in. That
    /// gap is the bug these three tests exist for.
    fn rested(frame: Frame, current: f64, next: f64) -> Frame {
        (
            frame.0,
            frame.1 - (next - current) * FINDER_TRUE_RANGE,
            frame.2,
            frame.3,
        )
    }

    #[test]
    fn the_scroll_range_is_the_content_less_the_whole_area() {
        // 18525 - 348 = 18177 against 18175 measured, a 2 point inset that
        // SCROLL_MARGIN absorbs. The header-corrected viewport gives 18205,
        // out by the header's 28 and far outside the margin.
        let range = scroll_range(FINDER_CONTENT, FINDER_LIST);
        assert!(
            (range - FINDER_TRUE_RANGE).abs() <= SCROLL_MARGIN,
            "{range} is not the measured {FINDER_TRUE_RANGE}"
        );
        let viewport = viewport_below_header(FINDER_LIST, finder_header());
        let from_viewport = FINDER_CONTENT - viewport.3;
        assert!(
            (from_viewport - FINDER_TRUE_RANGE).abs() > SCROLL_MARGIN,
            "{from_viewport} would be indistinguishable from the area's range"
        );
    }

    #[test]
    fn a_row_far_down_a_long_list_comes_to_rest_inside_the_viewport() {
        let viewport = viewport_below_header(FINDER_LIST, finder_header());
        // A row 17,000 points into the document, with the view at the top: the
        // case the ticket is about, and the one where the error is largest.
        let row = (430.0, FINDER_LIST.1 + 17_000.0, 300.0, 18.5);
        assert!(needs_scroll(row, viewport));
        let next = scroll_bar_value(
            row,
            viewport,
            0.0,
            scroll_range(FINDER_CONTENT, FINDER_LIST),
        )
        .expect("a bar value");
        let landed = rested(row, 0.0, next);
        assert!(
            fully_inside(landed, viewport),
            "{landed:?} is not inside {viewport:?}"
        );
    }

    #[test]
    fn ranging_the_bar_on_the_viewport_leaves_a_far_row_off_screen() {
        // The defect the measurement found, and why it is not a rounding nit:
        // the undershoot grows with the distance scrolled and reaches the
        // header's height, which is wider than a row. So the row lands wholly
        // outside the viewport, `clickable_rect` answers `OffScreen`, and the
        // click is refused - the exact failure this file exists to prevent.
        let viewport = viewport_below_header(FINDER_LIST, finder_header());
        let row = (430.0, FINDER_LIST.1 + 17_000.0, 300.0, 18.5);
        let next =
            scroll_bar_value(row, viewport, 0.0, FINDER_CONTENT - viewport.3).expect("a bar value");
        let landed = rested(row, 0.0, next);
        assert!(
            visible_part(landed, viewport).is_none(),
            "{landed:?} should be off-screen, but part of it shows"
        );
    }

    #[test]
    fn a_zero_height_header_group_still_yields_the_band_its_columns_occupy() {
        // The group contributes its width and nothing else; the columns give
        // the 28 points that have to come off the top of the viewport.
        assert_eq!(finder_header(), Some((419.0, 213.0, 744.0, 28.0)));
    }

    #[test]
    fn a_header_group_with_no_columns_is_no_band_at_all() {
        assert_eq!(header_band(Some(FINDER_HEADER_GROUP), &[]), None);
        assert_eq!(header_band(None, &[]), None);
    }

    #[test]
    fn the_viewport_of_a_list_starts_below_its_sticky_header() {
        assert_eq!(
            viewport_below_header(FINDER_LIST, finder_header()),
            (419.0, 241.0, 761.0, 320.0)
        );
    }

    #[test]
    fn a_list_without_a_header_is_its_own_viewport() {
        // The same window's sidebar: an outline whose `AXHeader` is nothing.
        assert_eq!(viewport_below_header(FINDER_LIST, None), FINDER_LIST);
    }

    #[test]
    fn a_band_that_does_not_reach_the_top_is_not_a_sticky_header() {
        // Something 28pt tall in the middle of the list is content, not a
        // header, and clipping the viewport on it would hide rows that show.
        let middle = (419.0, 300.0, 613.0, 28.0);
        assert_eq!(
            viewport_below_header(FINDER_LIST, Some(middle)),
            FINDER_LIST
        );
    }

    #[test]
    fn a_row_scrolled_up_into_a_list_comes_to_rest_below_its_sticky_header() {
        // `auval`, the row the live check clicked: above the fold at y=-117.
        let row = (418.0, -117.0, 746.0, 20.0);

        let viewport = viewport_below_header(FINDER_LIST, finder_header());
        let rest = row.1 - scroll_delta(row, viewport);
        assert_eq!(rest, 245.0, "the row should rest just below the header");
        let header_bottom = FINDER_HEADER_COLUMNS[0].1 + FINDER_HEADER_COLUMNS[0].3;
        assert!(rest >= header_bottom, "{rest} is still under the header");

        // Why the correction is needed: scrolled against the area's bare
        // frame, the row rests at 217 — inside the 213..241 header band. The
        // live check clicked (484,226) there and re-sorted the person's window
        // instead of reaching the row.
        let uncorrected = row.1 - scroll_delta(row, FINDER_LIST);
        assert_eq!(uncorrected, 217.0);
        assert!(uncorrected < header_bottom);
    }

    #[test]
    fn a_row_resting_under_a_sticky_header_is_not_clickable() {
        let viewport = viewport_below_header(FINDER_LIST, finder_header());
        let under_header = (418.0, 217.0, 746.0, 20.0);
        // Refused, rather than clicked at a point the header owns.
        assert_eq!(clickable_rect(under_header, Some(viewport)), None);
        // And it reads as needing a scroll, so it is brought out from under.
        assert!(needs_scroll(under_header, viewport));
    }

    #[test]
    fn a_row_half_under_a_sticky_header_is_clicked_on_the_part_that_shows() {
        let viewport = viewport_below_header(FINDER_LIST, finder_header());
        let straddling = (418.0, 231.0, 746.0, 20.0);
        let rect = clickable_rect(straddling, Some(viewport)).expect("the lower half shows");
        assert_eq!(rect, (419.0, 241.0, 745.0, 10.0));
        // Every probe point is below the header, so none of them hits it.
        for (_, y) in probe_points(rect) {
            assert!(y >= 241.0, "probe point at {y} is under the header");
        }
    }
}
