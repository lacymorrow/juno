//! What is under the pointer, or holding the keyboard, right now.
//!
//! Read-only AX lookups for Juno's ask-first gate. The rules that judge what
//! comes back are pure and live in the app (`agent::tools::screen_risk`).
//!
//! Every lookup returns a chain: the element first, then its ancestors. A web
//! button's hit test usually lands on the text inside it, so the control the
//! person would name is often one or two steps up. An empty chain means the
//! app exposed nothing there.

/// One element of a chain.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AxNode {
    pub role: String,
    pub subrole: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    /// Visible text: a static text's own value, or that of the static texts
    /// inside a control. Never the value of a field.
    pub text: Option<String>,
}

/// How far up a chain goes, and how far down a control's text is looked for.
#[cfg(target_os = "macos")]
const MAX_ANCESTORS: usize = 4;
#[cfg(target_os = "macos")]
const MAX_TEXT_DEPTH: usize = 2;

#[cfg(target_os = "macos")]
mod imp {
    use super::*;
    use accessibility::{AXAttribute, AXUIElement};
    use accessibility_sys::AXUIElementCopyElementAtPosition;
    use core_foundation::base::{CFType, TCFType};
    use core_foundation::string::CFString;
    use core_graphics::event::CGEvent;
    use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};

    /// A hung app must not hang the agent with it. The timeout belongs to one
    /// element, so each one read gets it.
    fn bounded(element: AXUIElement) -> AXUIElement {
        let _ = element.set_messaging_timeout(1.0);
        element
    }

    fn app(pid: i32) -> AXUIElement {
        bounded(AXUIElement::application(pid))
    }

    fn string(element: &AXUIElement, attr: AXAttribute<CFString>) -> Option<String> {
        element
            .attribute(&attr)
            .ok()
            .map(|s| s.to_string())
            .filter(|s| !s.trim().is_empty())
    }

    fn linked(element: &AXUIElement, name: &str) -> Option<AXUIElement> {
        element
            .attribute(&AXAttribute::<CFType>::new(&CFString::new(name)))
            .ok()
            .and_then(|value| value.downcast::<AXUIElement>())
            .map(bounded)
    }

    fn static_value(element: &AXUIElement) -> Option<String> {
        element
            .attribute(&AXAttribute::value())
            .ok()
            .and_then(|value: CFType| value.downcast::<CFString>())
            .map(|s| s.to_string())
            .filter(|s| !s.trim().is_empty())
    }

    fn inner_text(element: &AXUIElement, depth: usize) -> Option<String> {
        let children = element.attribute(&AXAttribute::children()).ok()?;
        let mut words = Vec::new();
        for child in children.iter().take(8) {
            let child = bounded((*child).clone());
            let role = string(&child, AXAttribute::role()).unwrap_or_default();
            let found = if role == "AXStaticText" {
                static_value(&child).or_else(|| string(&child, AXAttribute::title()))
            } else if depth < MAX_TEXT_DEPTH {
                inner_text(&child, depth + 1)
            } else {
                None
            };
            words.extend(found);
        }
        (!words.is_empty()).then(|| words.join(" "))
    }

    fn node(element: &AXUIElement) -> AxNode {
        let role = string(element, AXAttribute::role()).unwrap_or_default();
        let text = match role.as_str() {
            "AXStaticText" => static_value(element),
            "AXButton" | "AXLink" | "AXMenuItem" | "AXMenuButton" => inner_text(element, 0),
            _ => None,
        };
        AxNode {
            subrole: string(element, AXAttribute::subrole()),
            title: string(element, AXAttribute::title()),
            description: string(element, AXAttribute::description()),
            role,
            text,
        }
    }

    pub(crate) fn chain(element: AXUIElement) -> Vec<AxNode> {
        let mut chain = Vec::new();
        let mut current = bounded(element);
        for _ in 0..=MAX_ANCESTORS {
            chain.push(node(&current));
            match current.attribute(&AXAttribute::parent()) {
                Ok(parent) => current = bounded(parent),
                Err(_) => break,
            }
        }
        chain
    }

    /// The element of this app at a screen point.
    pub fn chain_at(pid: i32, x: f64, y: f64) -> Vec<AxNode> {
        let app = app(pid);
        let mut found: accessibility_sys::AXUIElementRef = std::ptr::null_mut();
        // SAFETY: `app` is a live element and `found` is a valid out pointer.
        let error = unsafe {
            AXUIElementCopyElementAtPosition(
                app.as_concrete_TypeRef(),
                x as f32,
                y as f32,
                &mut found,
            )
        };
        if error != 0 || found.is_null() {
            return Vec::new();
        }
        // SAFETY: a Copy function hands the caller one owned reference.
        chain(unsafe { AXUIElement::wrap_under_create_rule(found) })
    }

    /// The element of this app that would receive a keystroke.
    pub fn focused_chain(pid: i32) -> Vec<AxNode> {
        linked(&app(pid), "AXFocusedUIElement")
            .map(chain)
            .unwrap_or_default()
    }

    /// The button Return presses in this app's focused window, if it has one.
    pub fn default_button(pid: i32) -> Vec<AxNode> {
        linked(&app(pid), "AXFocusedWindow")
            .and_then(|window| linked(&window, "AXDefaultButton"))
            .map(chain)
            .unwrap_or_default()
    }

    /// Where the pointer is, in screen points.
    pub fn pointer_location() -> Option<(f64, f64)> {
        let source = CGEventSource::new(CGEventSourceStateID::CombinedSessionState).ok()?;
        let point = CGEvent::new(source).ok()?.location();
        Some((point.x, point.y))
    }
}

#[cfg(target_os = "macos")]
pub use imp::{chain_at, default_button, focused_chain, pointer_location};

/// The chain for a control from an `elements` listing.
#[cfg(target_os = "macos")]
pub fn element_chain(element: &crate::ax_elements::ElementRef) -> Vec<AxNode> {
    imp::chain(element.0.clone())
}

#[cfg(not(target_os = "macos"))]
pub fn chain_at(_pid: i32, _x: f64, _y: f64) -> Vec<AxNode> {
    Vec::new()
}

#[cfg(not(target_os = "macos"))]
pub fn focused_chain(_pid: i32) -> Vec<AxNode> {
    Vec::new()
}

#[cfg(not(target_os = "macos"))]
pub fn default_button(_pid: i32) -> Vec<AxNode> {
    Vec::new()
}

#[cfg(not(target_os = "macos"))]
pub fn pointer_location() -> Option<(f64, f64)> {
    None
}

#[cfg(not(target_os = "macos"))]
pub fn element_chain(_element: &crate::ax_elements::ElementRef) -> Vec<AxNode> {
    Vec::new()
}
