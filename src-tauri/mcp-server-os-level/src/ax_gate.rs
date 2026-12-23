//! What is under the pointer, or holding the keyboard, right now.
//!
//! Read-only AX lookups for Juno's ask-first gate. The rules that judge what
//! comes back are pure and live in the app (`agent::tools::screen_risk`).
//!
//! Every lookup returns a chain: the element first, then its ancestors. A web
//! button's hit test usually lands on the text inside it, so the control the
//! person would name is often one or two steps up. An empty chain means the
//! app exposed nothing there.
//!
//! "Exposed nothing" and "could not look" are different answers, so a lookup
//! returns a [`Lookup`]. An app that has no such element (no default button, no
//! focused field) is [`Lookup::Empty`]; one that does not expose the attribute
//! at all is [`Lookup::NotExposed`]. A hung app, a timeout, a dead
//! element or any other AX error is [`Lookup::Failed`], and the gate must not
//! read that as "nothing hazardous here".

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

/// The answer to one lookup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Lookup {
    /// The element and its ancestors.
    Found(Vec<AxNode>),
    /// The app answered that there is no such element right now (no focus, no
    /// default button). A normal state, not a gap in what Juno can see.
    Empty,
    /// The app does not expose the attribute at all (`AttributeUnsupported`,
    /// `NotImplemented`): Chrome without accessibility, most non-AX Electron.
    /// Juno cannot see a password field there, so typing asks.
    NotExposed,
    /// The lookup did not complete: timeout, invalid element, API error.
    Failed,
}

impl Lookup {
    /// The chain, empty unless found.
    pub fn into_chain(self) -> Vec<AxNode> {
        match self {
            Self::Found(chain) => chain,
            _ => Vec::new(),
        }
    }

    pub fn is_failed(&self) -> bool {
        matches!(self, Self::Failed)
    }
}

/// `kAXErrorNoValue` is "nothing there", `kAXErrorAttributeUnsupported` and
/// `kAXErrorNotImplemented` are "this app does not expose it". Every other code
/// (`CannotComplete` is what a hung app's timeout returns) is a failure.
pub fn lookup_for_error(code: i32) -> Lookup {
    match code {
        -25212 => Lookup::Empty,
        -25205 | -25208 => Lookup::NotExposed,
        _ => Lookup::Failed,
    }
}

/// The result of reading the role of the first element in a chain. An app that
/// says it has no role is still an answer (an empty role); a timeout or any
/// other error is not, and a chain built on it must not read as "not a
/// password field".
pub fn role_or_failed(read: Result<String, i32>) -> Result<String, Lookup> {
    match read {
        Ok(role) => Ok(role),
        Err(code) => match lookup_for_error(code) {
            Lookup::Failed => Err(Lookup::Failed),
            _ => Ok(String::new()),
        },
    }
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

    fn linked(element: &AXUIElement, name: &str) -> Result<AXUIElement, Lookup> {
        let value = element
            .attribute(&AXAttribute::<CFType>::new(&CFString::new(name)))
            .map_err(|e| match e {
                accessibility::Error::Ax(code) => lookup_for_error(code),
                _ => Lookup::Failed,
            })?;
        value
            .downcast::<AXUIElement>()
            .map(bounded)
            .ok_or(Lookup::Empty)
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

    /// The role, with a failed read told apart from an app that has none.
    fn role_of(element: &AXUIElement) -> Result<String, Lookup> {
        role_or_failed(
            element
                .attribute(&AXAttribute::role())
                .map(|s| s.to_string())
                .map_err(|e| match e {
                    accessibility::Error::Ax(code) => code,
                    _ => -1,
                }),
        )
    }

    fn node(element: &AXUIElement) -> Result<AxNode, Lookup> {
        let role = role_of(element)?;
        let text = match role.as_str() {
            "AXStaticText" => static_value(element),
            "AXButton" | "AXLink" | "AXMenuItem" | "AXMenuButton" => inner_text(element, 0),
            _ => None,
        };
        Ok(AxNode {
            subrole: string(element, AXAttribute::subrole()),
            title: string(element, AXAttribute::title()),
            description: string(element, AXAttribute::description()),
            role,
            text,
        })
    }

    /// The element and its ancestors. If the element's own role cannot be read
    /// the lookup failed: the role is what says whether it is a password field.
    /// An ancestor that cannot be read is left blank and the walk goes on.
    pub(crate) fn chain(element: AXUIElement) -> Lookup {
        let mut chain = Vec::new();
        let mut current = bounded(element);
        for depth in 0..=MAX_ANCESTORS {
            match node(&current) {
                Ok(n) => chain.push(n),
                Err(failed) if depth == 0 => return failed,
                Err(_) => chain.push(AxNode::default()),
            }
            match current.attribute(&AXAttribute::parent()) {
                Ok(parent) => current = bounded(parent),
                Err(_) => break,
            }
        }
        Lookup::Found(chain)
    }

    /// The element of this app at a screen point.
    pub fn chain_at(pid: i32, x: f64, y: f64) -> Lookup {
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
        if error != 0 {
            return lookup_for_error(error);
        }
        if found.is_null() {
            return Lookup::Failed;
        }
        // SAFETY: a Copy function hands the caller one owned reference.
        chain(unsafe { AXUIElement::wrap_under_create_rule(found) })
    }

    /// The element of this app that would receive a keystroke.
    pub fn focused_chain(pid: i32) -> Lookup {
        match linked(&app(pid), "AXFocusedUIElement") {
            Ok(element) => chain(element),
            Err(lookup) => lookup,
        }
    }

    /// The button Return presses in this app's focused window, if it has one.
    pub fn default_button(pid: i32) -> Lookup {
        let window = match linked(&app(pid), "AXFocusedWindow") {
            Ok(window) => window,
            Err(lookup) => return lookup,
        };
        match linked(&window, "AXDefaultButton") {
            Ok(button) => chain(button),
            Err(lookup) => lookup,
        }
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
pub fn element_chain(element: &crate::ax_elements::ElementRef) -> Lookup {
    imp::chain(element.0.clone())
}

#[cfg(not(target_os = "macos"))]
pub fn chain_at(_pid: i32, _x: f64, _y: f64) -> Lookup {
    Lookup::Empty
}

#[cfg(not(target_os = "macos"))]
pub fn focused_chain(_pid: i32) -> Lookup {
    Lookup::Empty
}

#[cfg(not(target_os = "macos"))]
pub fn default_button(_pid: i32) -> Lookup {
    Lookup::Empty
}

#[cfg(not(target_os = "macos"))]
pub fn pointer_location() -> Option<(f64, f64)> {
    None
}

#[cfg(not(target_os = "macos"))]
pub fn element_chain(_element: &crate::ax_elements::ElementRef) -> Lookup {
    Lookup::Empty
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_saying_nothing_is_there_is_empty_and_no_attribute_is_not_exposed() {
        assert_eq!(lookup_for_error(-25212), Lookup::Empty);
        for code in [-25205, -25208] {
            assert_eq!(lookup_for_error(code), Lookup::NotExposed, "{code}");
        }
    }

    #[test]
    fn a_role_read_that_times_out_fails_the_lookup() {
        assert_eq!(
            role_or_failed(Ok("AXTextField".into())).as_deref(),
            Ok("AXTextField")
        );
        // The app answered "no role": an empty role, still an answer.
        for code in [-25205, -25208, -25212] {
            assert_eq!(role_or_failed(Err(code)).as_deref(), Ok(""), "{code}");
        }
        // -25204 is the 1s messaging timeout; -25202 a dead element.
        for code in [-25204, -25202, -25211, -25200, -1] {
            assert_eq!(role_or_failed(Err(code)), Err(Lookup::Failed), "{code}");
        }
    }

    #[test]
    fn a_timeout_or_any_other_error_is_failed() {
        // -25204 CannotComplete is what the 1s messaging timeout returns;
        // -25202 InvalidUIElement, -25211 APIDisabled, -25200 Failure.
        for code in [-25204, -25202, -25211, -25200, -1] {
            assert!(lookup_for_error(code).is_failed(), "{code}");
        }
    }

    #[test]
    fn only_found_yields_a_chain() {
        assert!(Lookup::Failed.into_chain().is_empty());
        assert!(Lookup::NotExposed.into_chain().is_empty());
        assert!(Lookup::Empty.into_chain().is_empty());
        assert_eq!(Lookup::Found(vec![AxNode::default()]).into_chain().len(), 1);
    }
}
