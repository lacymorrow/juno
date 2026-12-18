//! # The elements of one window, read from the accessibility tree
//!
//! Clicking by pixel means guessing where a button is from a picture of it,
//! and a guess that is half a button off presses the neighbour. The window's
//! accessibility tree already knows every control's role, name and frame in
//! screen points. This module reads that list for one window and presses an
//! element directly, so an agent acts on "button 1" rather than on (321, 649).
//!
//! Text is listed too, read-only, so a result (a calculator's display, a
//! status line) can be read without a screenshot.
//!
//! Only controls and text are listed: wrapper groups are walked through, never
//! sent, and no per-element action list is sent either. A browser's long tab
//! strip is collapsed to the tab being read (rule ported from orca, see
//! `THIRD_PARTY_NOTICES.md`).
//!
//! Nothing here raises the window or moves the pointer: reading attributes and
//! `AXPress` both work on a window that is behind others.

use std::time::Instant;

use serde::Serialize;
#[cfg(any(test, target_os = "macos"))]
use std::collections::VecDeque;

use serde_json::{json, Value};

use crate::element_snapshots::{element_id, Identity, Ledger, Report, WindowKey};

/// Hard ceilings on one walk, so a huge tree (a long web page, a table with
/// thousands of rows) costs a bounded amount of time and tokens.
pub const MAX_NODES_VISITED: usize = 5_000;
const MAX_DEPTH: usize = 50;
/// Longest value reported for an element, in characters.
const MAX_VALUE_CHARS: usize = 200;
/// Nodes read for one window fingerprint. Smaller than a full listing: it runs
/// twice around every background click.
const FINGERPRINT_MAX_NODES: usize = 1_500;
/// A browser tab strip with at least this many tabs lists only the active one.
#[cfg(any(test, target_os = "macos"))]
const MIN_TABS_TO_COLLAPSE: usize = 10;

/// Roles whose value changes by itself (a playback position, a progress bar),
/// which would make an ignored click look like it did something.
pub fn is_self_updating_role(ax_role: &str) -> bool {
    matches!(
        ax_role,
        "AXSlider"
            | "AXProgressIndicator"
            | "AXScrollBar"
            | "AXValueIndicator"
            | "AXLevelIndicator"
    )
}

/// One element of a window, as an agent reads it.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ElementInfo {
    /// Short role: `button`, `textfield`, `statictext`, ...
    pub role: String,
    /// What a person would read on it: title, else description.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Its current value, when it has one worth reading. Never read for
    /// secure (password) fields.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    pub enabled: bool,
    /// On a browser's active tab: how many other tabs of its strip were left
    /// out of the listing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inactive_tabs_omitted: Option<usize>,
    /// x, y, width, height in screen points.
    #[serde(skip)]
    pub frame: (f64, f64, f64, f64),
}

/// One element of a listing: what it reads as, and the handle to act on it.
pub type Element = (ElementInfo, ElementRef);

/// Same control as before: the same accessibility element, still of the same
/// role (apps recycle table rows into other things).
impl Identity for Element {
    fn same_element(&self, other: &Self) -> bool {
        self.0.role == other.0.role && self.1 == other.1
    }
}

/// One listed element as the agent reads it. `at` is its centre in the
/// coordinates the agent is using, when that frame can express it.
pub fn element_entry(id: &str, info: &ElementInfo, at: Option<(f64, f64)>) -> Value {
    let mut entry = json!({ "id": id, "role": info.role });
    if let Some(name) = &info.name {
        entry["name"] = json!(name);
    }
    if let Some(value) = &info.value {
        entry["value"] = json!(value);
    }
    if !info.enabled {
        entry["enabled"] = json!(false);
    }
    if let Some(count) = info.inactive_tabs_omitted {
        entry["inactive_tabs_omitted"] = json!(count);
    }
    if let Some((x, y)) = at {
        entry["at"] = json!([x.round() as i64, y.round() as i64]);
    }
    entry
}

/// Said with every changes-only report: the baseline is marked heard when a
/// listing is described, not delivered, so the model cannot always tell it
/// lost the earlier list.
pub const FULL_LISTING_HINT: &str =
    "If a control you expect is missing, list again with full:true.";

/// Put what a listing has to say into `response`: every entry under
/// `elements`, or what differs from the last listing under `changes`.
pub fn write_report(response: &mut Value, mut entries: Vec<Value>, report: Report) {
    match report {
        Report::Full => response["elements"] = Value::Array(entries),
        Report::NoChange => response["changes"] = json!("No change"),
        Report::Changes { changed, removed } => {
            let changed: Vec<Value> = changed
                .into_iter()
                .filter_map(|i| entries.get_mut(i).map(Value::take))
                .collect();
            let mut changes = json!({});
            if !changed.is_empty() {
                changes["changed"] = Value::Array(changed);
            }
            if let Some(removed) = removed {
                changes["removed"] = json!(removed);
            }
            response["changes"] = changes;
            response["note"] = json!(format!(
                "Since your last listing of this window. Controls not shown are unchanged and keep their ids. {FULL_LISTING_HINT}"
            ));
        }
    }
}

/// Record a fresh read of a window in the agent's `ledger` and describe it:
/// numbered entries, or only what changed since the agent last heard about
/// this window (see [`Ledger::report`]). `at` places a frame in the
/// coordinates the agent is using.
pub fn describe_listing<T: Identity>(
    ledger: &mut Ledger<T>,
    key: WindowKey,
    elements: Vec<T>,
    info: impl Fn(&T) -> &ElementInfo,
    at: impl Fn((f64, f64, f64, f64)) -> Option<(f64, f64)>,
    want_full: bool,
) -> Value {
    // The entry's text is what is compared, so render before the ledger takes
    // ownership; the ids are filled in once it has numbered them.
    let rendered: Vec<Value> = elements
        .iter()
        .map(|element| {
            let info = info(element);
            element_entry("", info, at(info.frame))
        })
        .collect();
    let numbers = ledger.record(key, elements);
    let entries: Vec<Value> = numbers
        .iter()
        .zip(rendered)
        .map(|(number, mut entry)| {
            entry["id"] = json!(element_id(*number));
            entry
        })
        .collect();
    let lines = numbers
        .iter()
        .zip(&entries)
        .map(|(number, entry)| (*number, entry.to_string()))
        .collect();
    let report = ledger.report(key, lines, want_full, Instant::now());
    let mut response = json!({});
    write_report(&mut response, entries, report);
    response
}

/// Roles worth listing: things a person can act on, plus text to read.
pub fn is_listed_role(ax_role: &str) -> bool {
    matches!(
        ax_role,
        "AXButton"
            | "AXCheckBox"
            | "AXRadioButton"
            | "AXPopUpButton"
            | "AXMenuButton"
            | "AXComboBox"
            | "AXTextField"
            | "AXSecureTextField"
            | "AXTextArea"
            | "AXSearchField"
            | "AXSlider"
            | "AXIncrementor"
            | "AXLink"
            | "AXMenuItem"
            | "AXDisclosureTriangle"
            | "AXColorWell"
            | "AXStaticText"
    )
}

/// `AXPopUpButton` -> `popupbutton`.
pub fn short_role(ax_role: &str) -> String {
    ax_role
        .strip_prefix("AX")
        .unwrap_or(ax_role)
        .to_ascii_lowercase()
}

/// The name a person would read on an element: its title, else its
/// description (Calculator's digit buttons have no title, only a description
/// such as "1" or "Add"), else a developer identifier that reads like a word.
pub fn element_name(
    title: Option<&str>,
    description: Option<&str>,
    identifier: Option<&str>,
) -> Option<String> {
    let usable = |s: &&str| !s.trim().is_empty();
    title
        .filter(usable)
        .or(description.filter(usable))
        .or(identifier
            .filter(usable)
            // AppKit's generated ids ("_NS:9") name nothing a person sees.
            .filter(|id| !id.starts_with("_NS:")))
        .map(|s| s.trim().to_string())
}

/// Clip a value to [`MAX_VALUE_CHARS`] characters, on a char boundary.
pub fn clip_value(value: &str) -> String {
    if value.chars().count() <= MAX_VALUE_CHARS {
        value.to_string()
    } else {
        let head: String = value.chars().take(MAX_VALUE_CHARS).collect();
        format!("{head}…")
    }
}

/// Whether an element of this role should be listed with what it holds.
/// Static text with nothing in it is noise; a button is worth listing bare.
pub fn worth_listing(ax_role: &str, name: Option<&str>, value: Option<&str>) -> bool {
    if ax_role == "AXStaticText" {
        return value.is_some_and(|v| !v.trim().is_empty())
            || name.is_some_and(|n| !n.trim().is_empty());
    }
    true
}

/// Whether an app is a web browser, by bundle identifier. Only a browser's
/// tabs are collapsed: an editor's or a terminal's tabs stay listed.
pub fn is_browser_bundle(bundle_id: &str) -> bool {
    const FAMILIES: [&str; 11] = [
        "com.apple.safari",
        "com.google.chrome",
        "org.chromium.chromium",
        "com.microsoft.edgemac",
        "com.brave.browser",
        "com.operasoftware.opera",
        "com.vivaldi.vivaldi",
        "org.mozilla.firefox",
        "org.mozilla.nightly",
        "company.thebrowser.",
        "app.zen-browser.zen",
    ];
    let bundle_id = bundle_id.to_ascii_lowercase();
    FAMILIES.iter().any(|family| bundle_id.starts_with(family))
}

/// What the listing walk reads from one node of a window's tree.
#[cfg(any(test, target_os = "macos"))]
trait TreeNode: Sized {
    fn role(&self) -> String;
    fn children(&self) -> Vec<Self>;
    /// The entry to list for this node, whose role is `role`, if any.
    fn describe(&self, role: &str) -> Option<ElementInfo>;
    /// Whether this node is one tab of a tab strip.
    fn is_tab(&self) -> bool;
    /// For a tab: whether it is the one showing.
    fn is_selected(&self) -> bool;
}

/// Drop the inactive tabs from `children` when they form a long tab strip,
/// and say where the first active tab now sits and how many were dropped.
/// A strip is left whole unless the active tab is known and will be listed, so
/// the count always has an entry to appear on.
#[cfg(any(test, target_os = "macos"))]
fn collapse_tabs<N: TreeNode>(children: &mut Vec<N>) -> Option<(usize, usize)> {
    if children.len() < MIN_TABS_TO_COLLAPSE {
        return None;
    }
    // Per child: `None` for something else, else whether it is the active tab.
    let tabs: Vec<Option<bool>> = children
        .iter()
        .map(|child| child.is_tab().then(|| child.is_selected()))
        .collect();
    if tabs.iter().flatten().count() < MIN_TABS_TO_COLLAPSE {
        return None;
    }
    let active = tabs.iter().position(|tab| *tab == Some(true))?;
    // The same two questions `walk` asks before it lists a node.
    let role = children[active].role();
    if !is_listed_role(&role) {
        return None;
    }
    children[active].describe(&role)?;
    let omitted = tabs.iter().filter(|tab| **tab == Some(false)).count();
    if omitted == 0 {
        return None;
    }
    let kept_before = tabs[..active]
        .iter()
        .filter(|tab| **tab != Some(false))
        .count();
    let mut state = tabs.iter();
    children.retain(|_| state.next() != Some(&Some(false)));
    Some((kept_before, omitted))
}

/// The listed elements under `root`, breadth first, at most `limit` of them.
/// Inactive tabs of a collapsed strip are never visited, so they count
/// against neither limit. A tab list inside a web page is page content and is
/// never collapsed.
#[cfg(any(test, target_os = "macos"))]
fn walk<N: TreeNode>(root: N, limit: usize, in_browser: bool) -> Vec<(ElementInfo, N)> {
    let mut found = Vec::new();
    // node, depth, inside a web page, tabs omitted beside it
    let mut queue = VecDeque::from([(root, 0usize, false, None)]);
    let mut visited = 0usize;

    while let Some((node, depth, in_web_page, omitted)) = queue.pop_front() {
        visited += 1;
        if visited > MAX_NODES_VISITED || found.len() >= limit {
            break;
        }
        let role = node.role();
        let info = if is_listed_role(&role) {
            node.describe(&role)
        } else {
            None
        };
        if depth < MAX_DEPTH {
            let in_web_page = in_web_page || role == "AXWebArea";
            let mut children = node.children();
            let collapsed = if in_browser && !in_web_page {
                collapse_tabs(&mut children)
            } else {
                None
            };
            for (i, child) in children.into_iter().enumerate() {
                let omitted = collapsed.and_then(|(at, count)| (at == i).then_some(count));
                queue.push_back((child, depth + 1, in_web_page, omitted));
            }
        }
        if let Some(mut info) = info {
            info.inactive_tabs_omitted = omitted;
            found.push((info, node));
        }
    }
    found
}

#[cfg(target_os = "macos")]
pub use macos_impl::{
    focus, live_frame, press, press_nearest, show_menu, window_elements, window_fingerprint,
    ElementRef,
};

#[cfg(not(target_os = "macos"))]
#[derive(Clone, Debug, PartialEq)]
pub struct ElementRef;

#[cfg(not(target_os = "macos"))]
pub fn window_elements(
    _pid: i32,
    _window_id: u32,
    _limit: usize,
) -> Result<Vec<(ElementInfo, ElementRef)>, String> {
    Err("Reading a window's elements is only available on macOS".to_string())
}

#[cfg(not(target_os = "macos"))]
pub fn press(_element: &ElementRef) -> Result<(), String> {
    Err("Pressing an element is only available on macOS".to_string())
}

#[cfg(not(target_os = "macos"))]
pub fn show_menu(_element: &ElementRef) -> Result<(), String> {
    Err("Opening an element's menu is only available on macOS".to_string())
}

#[cfg(not(target_os = "macos"))]
pub fn focus(_element: &ElementRef) -> Result<(), String> {
    Err("Focusing an element is only available on macOS".to_string())
}

#[cfg(not(target_os = "macos"))]
pub fn live_frame(_element: &ElementRef) -> Option<(f64, f64, f64, f64)> {
    None
}

#[cfg(not(target_os = "macos"))]
pub fn press_nearest(
    _element: &ElementRef,
    _kind: crate::click_verify::ClickKind,
) -> Result<&'static str, String> {
    Err("Pressing an element is only available on macOS".to_string())
}

#[cfg(not(target_os = "macos"))]
pub fn window_fingerprint(_pid: i32, _window_id: u32) -> Option<u64> {
    None
}

#[cfg(target_os = "macos")]
mod macos_impl {
    use super::*;
    use accessibility::{AXAttribute, AXUIElement};
    use accessibility_sys::{kAXValueTypeCGPoint, kAXValueTypeCGSize, AXValueGetValue, AXValueRef};
    use core_foundation::base::{CFType, TCFType};
    use core_foundation::boolean::CFBoolean;
    use core_foundation::number::CFNumber;
    use core_foundation::string::CFString;
    use core_graphics::geometry::{CGPoint, CGSize};
    use std::os::raw::c_void;

    /// A live handle on one element, kept so it can be pressed later.
    ///
    /// SAFETY: an `AXUIElementRef` is an immutable Core Foundation reference
    /// to a remote element; the Accessibility API may be called on it from any
    /// thread. Same reasoning as the crate's `ThreadSafeAXUIElement`.
    #[derive(Clone, PartialEq)]
    pub struct ElementRef(pub(crate) AXUIElement);
    unsafe impl Send for ElementRef {}
    unsafe impl Sync for ElementRef {}

    impl std::fmt::Debug for ElementRef {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("ElementRef")
        }
    }

    fn string_attr(element: &AXUIElement, attr: AXAttribute<CFString>) -> Option<String> {
        element.attribute(&attr).ok().map(|s| s.to_string())
    }

    /// A value as text: strings as-is, numbers formatted, booleans as 0/1
    /// (what checkboxes report).
    fn value_text(element: &AXUIElement) -> Option<String> {
        let value: CFType = element.attribute(&AXAttribute::value()).ok()?;
        if let Some(s) = value.downcast::<CFString>() {
            return Some(s.to_string());
        }
        if let Some(n) = value.downcast::<CFNumber>() {
            if let Some(i) = n.to_i64() {
                return Some(i.to_string());
            }
            return n.to_f64().map(|f| f.to_string());
        }
        if let Some(b) = value.downcast::<CFBoolean>() {
            return Some(if bool::from(b) { "1" } else { "0" }.to_string());
        }
        None
    }

    /// Read an `AXValue` attribute (a point or a size) into `out`.
    fn read_ax_value<T>(element: &AXUIElement, name: &str, kind: u32, out: &mut T) -> bool {
        let attr = AXAttribute::<CFType>::new(&CFString::new(name));
        let Ok(value) = element.attribute(&attr) else {
            return false;
        };
        unsafe {
            AXValueGetValue(
                value.as_CFTypeRef() as AXValueRef,
                kind,
                out as *mut T as *mut c_void,
            )
        }
    }

    fn frame(element: &AXUIElement) -> Option<(f64, f64, f64, f64)> {
        let mut origin = CGPoint::new(0.0, 0.0);
        let mut size = CGSize::new(0.0, 0.0);
        let read = read_ax_value(element, "AXPosition", kAXValueTypeCGPoint, &mut origin)
            && read_ax_value(element, "AXSize", kAXValueTypeCGSize, &mut size);
        read.then_some((origin.x, origin.y, size.width, size.height))
    }

    fn find_window(pid: i32, window_id: u32) -> Result<AXUIElement, String> {
        let app = AXUIElement::application(pid);
        // A hung app must not hang the agent with it.
        let _ = app.set_messaging_timeout(1.0);
        let windows = app
            .attribute(&AXAttribute::windows())
            .map_err(|e| format!("Could not read the app's windows: {e}"))?;
        windows
            .iter()
            .find(|w| {
                crate::ax_text::window_id_of_window(w.as_concrete_TypeRef()) == Some(window_id)
            })
            .map(|w| (*w).clone())
            .ok_or_else(|| format!("Window {window_id} is not one of the app's accessible windows"))
    }

    impl TreeNode for AXUIElement {
        fn role(&self) -> String {
            string_attr(self, AXAttribute::role()).unwrap_or_default()
        }

        fn children(&self) -> Vec<Self> {
            self.attribute(&AXAttribute::children())
                .map(|children| children.iter().map(|child| (*child).clone()).collect())
                .unwrap_or_default()
        }

        fn describe(&self, role: &str) -> Option<ElementInfo> {
            let frame = frame(self).filter(|f| f.2 > 0.0 && f.3 > 0.0)?;
            let title = string_attr(self, AXAttribute::title());
            let description = string_attr(self, AXAttribute::description());
            let identifier = string_attr(self, AXAttribute::identifier());
            let name = element_name(
                title.as_deref(),
                description.as_deref(),
                identifier.as_deref(),
            );
            let value = if role == "AXSecureTextField" {
                None
            } else {
                value_text(self)
                    .filter(|v| !v.is_empty())
                    .map(|v| clip_value(&v))
            };
            if !worth_listing(role, name.as_deref(), value.as_deref()) {
                return None;
            }
            let enabled = self
                .attribute(&AXAttribute::enabled())
                .map(bool::from)
                .unwrap_or(true);
            Some(ElementInfo {
                role: short_role(role),
                name,
                value,
                enabled,
                inactive_tabs_omitted: None,
                frame,
            })
        }

        fn is_tab(&self) -> bool {
            TreeNode::role(self) == "AXRadioButton"
                && string_attr(self, AXAttribute::subrole()).as_deref() == Some("AXTabButton")
        }

        fn is_selected(&self) -> bool {
            let selected = AXAttribute::<CFType>::new(&CFString::new("AXSelected"));
            value_text(self).as_deref() == Some("1")
                || self
                    .attribute(&selected)
                    .ok()
                    .and_then(|v| v.downcast::<CFBoolean>())
                    .is_some_and(bool::from)
        }
    }

    /// The listed elements of one window, in reading order (breadth first),
    /// at most `limit` of them. In a browser, a long tab strip lists only the
    /// active tab (see [`ElementInfo::inactive_tabs_omitted`]).
    pub fn window_elements(
        pid: i32,
        window_id: u32,
        limit: usize,
    ) -> Result<Vec<(ElementInfo, ElementRef)>, String> {
        let window = find_window(pid, window_id)?;
        let in_browser =
            crate::ax_text::bundle_id_for_pid(pid).is_some_and(|id| is_browser_bundle(&id));
        Ok(walk(window, limit, in_browser)
            .into_iter()
            .map(|(info, element)| (info, ElementRef(element)))
            .collect())
    }

    /// Press an element with `AXPress`: no pointer, no focus change.
    pub fn press(element: &ElementRef) -> Result<(), String> {
        element
            .0
            .perform_action(&CFString::new("AXPress"))
            .map_err(|e| format!("The element did not accept a press: {e}"))
    }

    /// Open an element's context menu with `AXShowMenu`.
    pub fn show_menu(element: &ElementRef) -> Result<(), String> {
        element
            .0
            .perform_action(&CFString::new("AXShowMenu"))
            .map_err(|e| format!("The element has no menu to open: {e}"))
    }

    /// Run `action` on the element, or on the nearest ancestor that offers an
    /// action fit for this click (a row or cell around a title), and say which
    /// action ran. No pointer, no focus change.
    pub fn press_nearest(
        element: &ElementRef,
        kind: crate::click_verify::ClickKind,
    ) -> Result<&'static str, String> {
        let mut current = element.0.clone();
        for _ in 0..=crate::click_verify::MAX_ANCESTORS {
            let actions: Vec<String> = current
                .action_names()
                .map(|names| names.iter().map(|n| n.to_string()).collect())
                .unwrap_or_default();
            if let Some(action) = crate::click_verify::pick_ax_action(kind, &actions) {
                current
                    .perform_action(&CFString::new(action))
                    .map_err(|e| format!("The element did not accept {action}: {e}"))?;
                return Ok(action);
            }
            match current.attribute(&AXAttribute::parent()) {
                Ok(parent) => current = parent,
                Err(_) => break,
            }
        }
        Err("No action on the element or its parents fits this click".to_string())
    }

    /// A cheap hash of everything about one window a click could change:
    /// which windows the app has, which element has focus, and each listed
    /// element's role, name, value, enabled and selected state.
    ///
    /// Values that tick on their own (sliders, progress bars) are left out, so
    /// a playing track does not make every click look effective. `None` when
    /// the window cannot be read.
    pub fn window_fingerprint(pid: i32, window_id: u32) -> Option<u64> {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();

        let app = AXUIElement::application(pid);
        let _ = app.set_messaging_timeout(1.0);
        let windows = app.attribute(&AXAttribute::windows()).ok()?;
        let mut window = None;
        for w in windows.iter() {
            let id = crate::ax_text::window_id_of_window(w.as_concrete_TypeRef());
            id.hash(&mut hasher);
            if id == Some(window_id) {
                window = Some((*w).clone());
            }
        }
        let window = window?;

        if let Some(focused) = app
            .attribute(&AXAttribute::<CFType>::new(&CFString::new(
                "AXFocusedUIElement",
            )))
            .ok()
            .and_then(|value| value.downcast::<AXUIElement>())
        {
            string_attr(&focused, AXAttribute::role()).hash(&mut hasher);
            string_attr(&focused, AXAttribute::title()).hash(&mut hasher);
            value_text(&focused).hash(&mut hasher);
        }

        let selected = AXAttribute::<CFType>::new(&CFString::new("AXSelected"));
        let mut queue = VecDeque::from([(window, 0usize)]);
        let mut visited = 0usize;
        while let Some((element, depth)) = queue.pop_front() {
            visited += 1;
            if visited > FINGERPRINT_MAX_NODES {
                break;
            }
            let role = string_attr(&element, AXAttribute::role()).unwrap_or_default();
            role.hash(&mut hasher);
            string_attr(&element, AXAttribute::title()).hash(&mut hasher);
            string_attr(&element, AXAttribute::description()).hash(&mut hasher);
            if !is_self_updating_role(&role) && role != "AXSecureTextField" {
                value_text(&element).hash(&mut hasher);
            }
            element
                .attribute(&AXAttribute::enabled())
                .map(bool::from)
                .ok()
                .hash(&mut hasher);
            element
                .attribute(&selected)
                .ok()
                .and_then(|v| v.downcast::<CFBoolean>())
                .map(bool::from)
                .hash(&mut hasher);
            if depth < MAX_DEPTH {
                if let Ok(children) = element.attribute(&AXAttribute::children()) {
                    for child in children.iter() {
                        queue.push_back(((*child).clone(), depth + 1));
                    }
                }
            }
        }
        Some(hasher.finish())
    }

    /// Where an element is now, in screen points, or `None` once it is gone
    /// (its window closed, or the app rebuilt that part of its UI). A listing's
    /// frame is only true when it was read; this is read at the moment of use.
    pub fn live_frame(element: &ElementRef) -> Option<(f64, f64, f64, f64)> {
        frame(&element.0).filter(|f| f.2 > 0.0 && f.3 > 0.0)
    }

    /// Give an element keyboard focus inside its app, without raising the
    /// window, so typing that follows lands in it.
    pub fn focus(element: &ElementRef) -> Result<(), String> {
        element
            .0
            .set_attribute(&AXAttribute::focused(), CFBoolean::true_value())
            .map_err(|e| format!("The element cannot take focus: {e}"))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_changes_report_carries_the_full_listing_hint() {
        let mut response = json!({});
        write_report(
            &mut response,
            vec![],
            Report::Changes {
                changed: vec![],
                removed: Some("e2".to_string()),
            },
        );
        let note = response["note"].as_str().unwrap_or_default();
        assert!(note.contains(FULL_LISTING_HINT), "{note}");
    }

    use super::*;

    #[test]
    fn calculator_digits_are_named_by_their_description() {
        assert_eq!(element_name(None, Some("1"), None), Some("1".to_string()));
        assert_eq!(
            element_name(Some(""), Some("Add"), Some("_NS:42")),
            Some("Add".to_string())
        );
    }

    #[test]
    fn a_title_wins_over_a_description() {
        assert_eq!(
            element_name(Some("Save"), Some("Saves the file"), None),
            Some("Save".to_string())
        );
    }

    #[test]
    fn generated_appkit_ids_are_not_names() {
        assert_eq!(element_name(None, None, Some("_NS:9")), None);
        assert_eq!(
            element_name(None, None, Some("clearButton")),
            Some("clearButton".to_string())
        );
    }

    #[test]
    fn ticking_controls_do_not_count_as_a_reaction() {
        assert!(is_self_updating_role("AXSlider"));
        assert!(is_self_updating_role("AXProgressIndicator"));
        assert!(!is_self_updating_role("AXButton"));
        assert!(!is_self_updating_role("AXRow"));
    }

    #[test]
    fn roles_read_short() {
        assert_eq!(short_role("AXPopUpButton"), "popupbutton");
        assert_eq!(short_role("AXButton"), "button");
        assert_eq!(short_role("custom"), "custom");
    }

    #[test]
    fn empty_static_text_is_not_listed_but_a_bare_button_is() {
        assert!(!worth_listing("AXStaticText", None, Some("  ")));
        assert!(worth_listing("AXStaticText", None, Some("1,035")));
        assert!(worth_listing("AXButton", None, None));
    }

    #[test]
    fn long_values_are_clipped_on_a_char_boundary() {
        let long = "界".repeat(500);
        let clipped = clip_value(&long);
        assert_eq!(clipped.chars().count(), MAX_VALUE_CHARS + 1);
        assert!(clipped.ends_with('…'));
        assert_eq!(clip_value("short"), "short");
    }

    /// A fake window tree. `id` identifies a node across the two walks.
    #[derive(Clone, Default)]
    struct Node {
        id: String,
        role: &'static str,
        tab: bool,
        selected: bool,
        /// Zero-sized, so it is never listed.
        hidden: bool,
        children: Vec<Node>,
    }

    impl TreeNode for Node {
        fn role(&self) -> String {
            self.role.to_string()
        }
        fn children(&self) -> Vec<Self> {
            self.children.clone()
        }
        fn describe(&self, role: &str) -> Option<ElementInfo> {
            (!self.hidden).then(|| ElementInfo {
                role: short_role(role),
                name: Some(self.id.clone()),
                value: None,
                enabled: true,
                inactive_tabs_omitted: None,
                frame: (0.0, 0.0, 1.0, 1.0),
            })
        }
        fn is_tab(&self) -> bool {
            self.tab
        }
        fn is_selected(&self) -> bool {
            self.selected
        }
    }

    fn node(id: &str, role: &'static str, children: Vec<Node>) -> Node {
        Node {
            id: id.to_string(),
            role,
            children,
            ..Node::default()
        }
    }

    /// `count` tabs named `tab0`.., then a new-tab button.
    fn strip(count: usize, active: Option<usize>) -> Node {
        let mut children: Vec<Node> = (0..count)
            .map(|i| Node {
                tab: true,
                selected: active == Some(i),
                ..node(&format!("tab{i}"), "AXRadioButton", vec![])
            })
            .collect();
        children.push(node("new-tab", "AXButton", vec![]));
        node("strip", "AXTabGroup", children)
    }

    fn window(children: Vec<Node>) -> Node {
        node("window", "AXWindow", children)
    }

    fn names(listed: &[(ElementInfo, Node)]) -> Vec<&str> {
        listed.iter().map(|(_, n)| n.id.as_str()).collect()
    }

    #[test]
    fn wrapper_groups_are_walked_through_and_never_listed() {
        let tree = window(vec![node(
            "outer",
            "AXGroup",
            vec![node(
                "inner",
                "AXUnknown",
                vec![node("save", "AXButton", vec![])],
            )],
        )]);
        assert_eq!(names(&walk(tree, 200, false)), ["save"]);
    }

    #[test]
    fn a_long_tab_strip_lists_the_active_tab_and_how_many_it_left_out() {
        let listed = walk(window(vec![strip(30, Some(7))]), 200, true);
        assert_eq!(names(&listed), ["tab7", "new-tab"]);
        assert_eq!(listed[0].0.inactive_tabs_omitted, Some(29));
        assert_eq!(listed[1].0.inactive_tabs_omitted, None);
    }

    #[test]
    fn only_inactive_tabs_leave_the_set_of_elements_to_act_on() {
        let tree = window(vec![
            strip(12, Some(11)),
            node(
                "toolbar",
                "AXGroup",
                vec![
                    node("back", "AXButton", vec![]),
                    node("address", "AXTextField", vec![]),
                ],
            ),
        ]);
        let before = walk(tree.clone(), 200, false);
        let after = walk(tree, 200, true);
        let expected: Vec<&str> = names(&before)
            .into_iter()
            .filter(|id| !id.starts_with("tab") || *id == "tab11")
            .collect();
        assert_eq!(names(&after), expected);
    }

    #[test]
    fn the_limit_counts_what_is_kept() {
        let tree = window(vec![
            strip(30, Some(0)),
            node("page", "AXGroup", vec![node("link", "AXLink", vec![])]),
        ]);
        assert_eq!(names(&walk(tree, 3, true)), ["tab0", "new-tab", "link"]);
    }

    #[test]
    fn a_short_strip_or_one_with_no_known_active_tab_stays_whole() {
        assert_eq!(walk(window(vec![strip(9, Some(0))]), 200, true).len(), 10);
        assert_eq!(walk(window(vec![strip(12, None)]), 200, true).len(), 13);
        let mut unlisted = strip(12, Some(3));
        unlisted.children[3].hidden = true;
        assert_eq!(walk(window(vec![unlisted]), 200, true).len(), 12);
    }

    #[test]
    fn a_strip_whose_active_tab_has_an_unlisted_role_stays_whole() {
        let mut odd = strip(12, Some(3));
        odd.children[3].role = "AXTab";
        let listed = walk(window(vec![odd]), 200, true);
        // Every listed tab is still there; only the unlisted one is absent.
        assert_eq!(listed.len(), 12);
    }

    #[test]
    fn tabs_outside_a_browser_or_inside_a_web_page_stay_listed() {
        assert_eq!(walk(window(vec![strip(12, Some(0))]), 200, false).len(), 13);
        let page = node(
            "page",
            "AXWebArea",
            vec![node("wrap", "AXGroup", vec![strip(12, Some(0))])],
        );
        assert_eq!(walk(window(vec![page]), 200, true).len(), 13);
    }

    #[test]
    fn browsers_are_known_by_bundle_id() {
        for id in [
            "com.apple.Safari",
            "com.apple.SafariTechnologyPreview",
            "com.google.Chrome.canary",
            "org.mozilla.firefox",
            "company.thebrowser.Browser",
        ] {
            assert!(is_browser_bundle(id), "{id}");
        }
        for id in [
            "com.apple.Terminal",
            "com.apple.finder",
            "org.mozilla.thunderbird",
        ] {
            assert!(!is_browser_bundle(id), "{id}");
        }
    }

    #[test]
    fn a_listing_is_numbered_in_full_then_told_as_changes() {
        #[derive(Clone)]
        struct Fake(u32, ElementInfo);
        impl Identity for Fake {
            fn same_element(&self, other: &Self) -> bool {
                self.0 == other.0
            }
        }
        let fake = |identity: u32, name: &str| {
            Fake(
                identity,
                ElementInfo {
                    role: "button".into(),
                    name: Some(name.into()),
                    value: None,
                    enabled: true,
                    inactive_tabs_omitted: None,
                    frame: (0.0, 0.0, 10.0, 10.0),
                },
            )
        };
        let key = WindowKey {
            pid: 1,
            window_id: 2,
        };
        let mut ledger = Ledger::default();
        let mut elements: Vec<Fake> = (1..=6).map(|i| fake(i, "key")).collect();
        let mut list = |elements: &[Fake]| {
            describe_listing(
                &mut ledger,
                key,
                elements.to_vec(),
                |f| &f.1,
                |_| None,
                false,
            )
        };

        let first = list(&elements);
        assert_eq!(first["elements"].as_array().map(Vec::len), Some(6));
        assert_eq!(first["elements"][0]["id"], json!("e1"));
        assert_eq!(list(&elements)["changes"], json!("No change"));

        elements[2] = fake(3, "pressed");
        elements.pop();
        let after = list(&elements);
        assert!(after.get("elements").is_none());
        assert_eq!(
            after["changes"],
            json!({
                "changed": [{ "id": "e3", "role": "button", "name": "pressed" }],
                "removed": "e6"
            })
        );
    }

    /// Ten presses on a calculator-sized window: what the agent was sent
    /// before (the action's result, then the whole listing again) against what
    /// it is sent now (the result with what changed). One step opens a history
    /// panel, so the full-listing fallback is counted too. `--nocapture`
    /// prints both transcripts for token counting.
    #[test]
    fn a_ten_step_task_sends_far_less_than_relisting() {
        #[derive(Clone)]
        struct Fake(u32, ElementInfo);
        impl Identity for Fake {
            fn same_element(&self, other: &Self) -> bool {
                self.0 == other.0
            }
        }
        let fake = |identity: u32, role: &str, name: Option<String>, value: Option<String>| {
            let column = f64::from(identity % 4);
            let row = f64::from(identity / 4);
            Fake(
                identity,
                ElementInfo {
                    role: role.into(),
                    name,
                    value,
                    enabled: true,
                    inactive_tabs_omitted: None,
                    frame: (300.0 + column * 58.0, 200.0 + row * 50.0, 56.0, 48.0),
                },
            )
        };
        let keys = [
            "All Clear",
            "Change Sign",
            "Percent",
            "Divide",
            "7",
            "8",
            "9",
            "Multiply",
            "4",
            "5",
            "6",
            "Subtract",
            "1",
            "2",
            "3",
            "Add",
            "Calculator",
            "0",
            "Decimal",
            "Equals",
            "Close",
            "Minimize",
            "Zoom",
            "Show Sidebar",
            "Mode",
        ];
        let mut window = vec![fake(0, "statictext", None, Some("0".into()))];
        window.extend(
            keys.iter()
                .zip(1..)
                .map(|(name, i)| fake(i, "button", Some((*name).into()), None)),
        );

        let key = WindowKey {
            pid: 1,
            window_id: 2,
        };
        let mut ledger = Ledger::default();
        let mut list = |window: &[Fake], full: bool| {
            describe_listing(
                &mut ledger,
                key,
                window.to_vec(),
                |f| &f.1,
                |(x, y, w, h)| Some((x + w / 2.0, y + h / 2.0)),
                full,
            )
        };
        let pressed = json!({
            "success": true,
            "method": "AXPress",
            "pressed": { "role": "button", "name": "7" },
            "screen_point": [328, 274]
        });

        list(&window, false);
        let (mut before, mut after) = (0, 0);
        let displays = [
            "7", "78", "78", "4", "42", "3,276", "3,276", "1", "12", "3,288",
        ];
        for (step, display) in displays.into_iter().enumerate() {
            window[0].1.value = Some(display.into());
            if step == 6 {
                window.push(fake(90, "statictext", None, Some("78×42 = 3,276".into())));
            }
            let relisted = list(&window, true);
            // The same state again: put the baseline back one step, as the app
            // would have it, by listing the previous state in full first.
            let mut previous = window.clone();
            if step == 6 {
                previous.pop();
            }
            previous[0].1.value =
                Some(step.checked_sub(1).map_or("0", |i| displays[i]).to_string());
            list(&previous, true);
            let mut result = pressed.clone();
            result["window_changes"] = list(&window, false);

            for payload in [&pressed, &relisted] {
                println!("TOKENS\tbefore\t{payload}");
                before += payload.to_string().len();
            }
            println!("TOKENS\tafter\t{result}");
            after += result.to_string().len();
        }
        println!("BYTES before={before} after={after}");
        assert!(after * 3 < before, "before={before} after={after}");
    }

    #[test]
    fn listed_roles_cover_controls_and_text_but_not_containers() {
        assert!(is_listed_role("AXButton"));
        assert!(is_listed_role("AXStaticText"));
        assert!(!is_listed_role("AXGroup"));
        assert!(!is_listed_role("AXUnknown"));
        assert!(!is_listed_role("AXWindow"));
    }
}
