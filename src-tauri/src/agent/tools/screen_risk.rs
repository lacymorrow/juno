//! What makes an on-screen action worth asking about.
//!
//! Pure rules. [`key_combo_risk`] reads only the keys pressed.
//! [`screen_hazard`] also needs to know what is on screen, which the caller
//! looks up (`anthropic_computer_use::screen_context`) and passes in.
//!
//! An ordinary click or keystroke never asks: a prompt per click is a prompt
//! nobody reads. Label matching is best effort. A control may expose no label,
//! an icon button may be named something else, and only English is read. The
//! password field rule is the one that rests on what macOS itself reports.

use computer_use_ai_sdk::ax_gate::AxNode;
use serde_json::Value;

use crate::state::RiskLevel;

/// What the screen holds where an action is about to land. Each is an element
/// followed by its ancestors, empty when not looked up or not exposed.
#[derive(Debug, Clone, Default)]
pub struct ScreenContext {
    /// What a keystroke would reach.
    pub focused: Vec<AxNode>,
    /// What a click would hit.
    pub pointed: Vec<AxNode>,
    /// What Return would press.
    pub default_button: Vec<AxNode>,
    /// The lookup did not complete (timeout, dead element, a panicked worker).
    /// That is not "nothing exposed": an empty chain from a lookup that failed
    /// says nothing about whether the field is a password.
    pub focused_failed: bool,
    pub pointed_failed: bool,
    pub default_button_failed: bool,
    /// The app does not expose a focused element at all (Chrome without
    /// accessibility, non-AX Electron). Not a failure, and a click there is
    /// ordinary, but text typed there may be going into a password field.
    pub focused_unexposed: bool,
}

impl ScreenContext {
    /// Every lookup the action needed failed, as when the worker never ran.
    pub fn all_failed() -> Self {
        Self {
            focused_failed: true,
            pointed_failed: true,
            default_button_failed: true,
            ..Self::default()
        }
    }
}

/// Why an action has to be asked about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScreenHazard {
    /// Text is about to go into a password field.
    PasswordField,
    /// A control that sends, deletes or spends is about to be pressed.
    Control(String),
    /// Text, Return or a click is about to land somewhere Juno could not look at.
    Unreadable,
}

impl ScreenHazard {
    /// The sentence on the approval sheet, which is also spoken aloud. It never
    /// carries the text being typed.
    pub fn description(&self) -> String {
        match self {
            Self::PasswordField => "Type into a password field".to_string(),
            Self::Unreadable => {
                "Type, press Return or click where Juno could not check what is on screen"
                    .to_string()
            }
            Self::Control(label) => format!(
                "Press \u{201c}{}\u{201d}",
                label.chars().take(40).collect::<String>()
            ),
        }
    }
}

// --- key combinations ---

#[derive(Debug, Default, PartialEq, Eq)]
struct Chord {
    command: bool,
    control: bool,
    option: bool,
    shift: bool,
    key: String,
}

impl Chord {
    fn parse(combo: &str) -> Self {
        let lower = combo.to_lowercase();
        let mut chord = Self::default();
        for part in lower.split('+').map(str::trim).filter(|p| !p.is_empty()) {
            match part {
                // `super`, `meta` and `win` are how X11-trained models say Command.
                "cmd" | "command" | "super" | "super_l" | "meta" | "win" | "windows" => {
                    chord.command = true
                }
                "ctrl" | "control" => chord.control = true,
                "alt" | "option" | "opt" => chord.option = true,
                "shift" => chord.shift = true,
                key => chord.key = key.to_string(),
            }
        }
        chord
    }

    fn is_return(&self) -> bool {
        matches!(self.key.as_str(), "return" | "enter" | "kp_enter")
    }

    fn is_delete(&self) -> bool {
        matches!(
            self.key.as_str(),
            "delete" | "backspace" | "forwarddelete" | "forward_delete" | "del"
        )
    }

    /// Whether pressing this puts text in a field: one character, a space, or
    /// a paste.
    fn enters_text(&self) -> bool {
        if self.control {
            return false;
        }
        if self.command {
            return self.key == "v";
        }
        self.key.chars().count() == 1 || self.key == "space"
    }

    fn risk(&self) -> RiskLevel {
        if self.control && self.option && self.is_delete() {
            return RiskLevel::High;
        }
        if !self.command {
            return RiskLevel::Low;
        }
        // Sends: cmd+return (Gmail, Slack), cmd+shift+d (Mail). Empties the
        // Trash: cmd+shift+delete. None of these can be taken back.
        if self.is_return() || (self.shift && (self.key == "d" || self.is_delete())) {
            return RiskLevel::Critical;
        }
        // Quits an app, or moves things to the Trash.
        if self.key == "q" || self.is_delete() {
            return RiskLevel::High;
        }
        RiskLevel::Low
    }
}

/// The keys a `key` or `hold_key` call presses, read in the order the executor
/// reads them.
fn chords(input: &Value) -> Vec<Chord> {
    input
        .get("key")
        .and_then(Value::as_str)
        .or_else(|| input.get("text").and_then(Value::as_str))
        .unwrap_or("")
        .split_whitespace()
        .map(Chord::parse)
        .collect()
}

/// The risk of the keys alone.
pub fn key_combo_risk(input: &Value) -> RiskLevel {
    chords(input)
        .iter()
        .map(Chord::risk)
        .max()
        .unwrap_or(RiskLevel::Low)
}

// --- labels ---

/// Roles a person would call a button.
const CONTROL_ROLES: &[&str] = &[
    "AXButton",
    "AXMenuItem",
    "AXMenuButton",
    "AXPopUpButton",
    "AXLink",
];

/// Longest label still read as a command. Past this it is a sentence, such as a
/// mail subject that happens to start with "Send".
const MAX_LABEL_WORDS: usize = 5;

// Matching the first word over-asks on purpose ("Send feedback" sends
// something, "Delete filter" deletes something). A needless question costs a
// click; a missed one can't be taken back.

fn reads_as_hazard(label: &str) -> bool {
    // Web labels carry direction marks and shortcut hints: Gmail's button is
    // "Send (⌘Enter)", wrapped in direction marks.
    let cleaned: String = label
        .chars()
        .filter(|c| !matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        .take_while(|c| !matches!(c, '(' | '[' | '⌘' | '⇧' | '⌥' | '⌃'))
        .collect::<String>()
        .to_lowercase();
    let words: Vec<&str> = cleaned
        .split_whitespace()
        .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric() && c != '&'))
        .filter(|w| !w.is_empty())
        .collect();
    if words.len() > MAX_LABEL_WORDS {
        return false;
    }
    matches!(
        words.as_slice(),
        ["send" | "delete" | "pay" | "buy", ..]
            | ["move", "to", "trash" | "bin", ..]
            | ["empty", "trash" | "bin", ..]
            | ["reply", "and" | "&", "send", ..]
    )
}

/// The label that makes this chain's control one to ask about, if any.
fn hazardous_control(chain: &[AxNode]) -> Option<String> {
    let at = chain
        .iter()
        .position(|n| CONTROL_ROLES.contains(&n.role.as_str()))?;
    // The control's own names, then the text the hit test landed on inside it.
    let own = &chain[at];
    [&own.title, &own.description, &own.text]
        .into_iter()
        .chain(chain[..at].iter().map(|n| &n.text))
        .flatten()
        .find(|label| reads_as_hazard(label))
        .map(|label| {
            label
                .chars()
                .filter(|c| {
                    !c.is_control()
                        && !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
                })
                .take_while(|c| *c != '(')
                .collect::<String>()
                .trim()
                .to_string()
        })
}

fn is_password_field(chain: &[AxNode]) -> bool {
    // A password field is an `AXTextField` whose subrole says it is secure.
    chain.first().is_some_and(|n| {
        n.role == "AXSecureTextField" || n.subrole.as_deref() == Some("AXSecureTextField")
    })
}

fn unreadable(failed: bool) -> Option<ScreenHazard> {
    failed.then_some(ScreenHazard::Unreadable)
}

/// What on screen makes this `computer` call one to ask about, if anything.
///
/// `input` is in the `computer` tool's shape. `click_focused` is the one extra
/// action, for the tool that presses whatever holds focus.
pub fn screen_hazard(input: &Value, screen: &ScreenContext) -> Option<ScreenHazard> {
    let control = |chain: &[AxNode]| hazardous_control(chain).map(ScreenHazard::Control);
    let password = || is_password_field(&screen.focused);

    match input.get("action").and_then(Value::as_str).unwrap_or("") {
        // A press that is released elsewhere does nothing, so the press is the
        // half to ask about.
        "left_click" | "double_click" | "triple_click" | "left_mouse_down" => {
            control(&screen.pointed).or_else(|| unreadable(screen.pointed_failed))
        }
        "click_focused" => control(&screen.focused).or_else(|| unreadable(screen.focused_failed)),
        "type" => {
            if password() {
                return Some(ScreenHazard::PasswordField);
            }
            let text = input.get("text").and_then(Value::as_str).unwrap_or("");
            // Could not see the field: it may be a password.
            if !text.is_empty() {
                if let Some(h) = unreadable(screen.focused_failed || screen.focused_unexposed) {
                    return Some(h);
                }
            }
            if text.contains(['\n', '\r']) {
                if let Some(h) = unreadable(screen.default_button_failed) {
                    return Some(h);
                }
            }
            // Typed Return and Space press buttons too.
            if text.contains(['\n', '\r']) {
                control(&screen.focused).or_else(|| control(&screen.default_button))
            } else if text.contains(' ') {
                control(&screen.focused)
            } else {
                None
            }
        }
        "key" | "hold_key" => chords(input).iter().find_map(|chord| {
            if password() && chord.enters_text() {
                return Some(ScreenHazard::PasswordField);
            }
            if chord.enters_text() {
                if let Some(h) = unreadable(screen.focused_failed || screen.focused_unexposed) {
                    return Some(h);
                }
            }
            if chord.is_return() && !chord.command && !chord.control {
                if let Some(h) = unreadable(screen.focused_failed || screen.default_button_failed) {
                    return Some(h);
                }
            }
            if chord.command || chord.control {
                None
            } else if chord.is_return() {
                control(&screen.focused).or_else(|| control(&screen.default_button))
            } else if chord.key == "space" {
                control(&screen.focused)
            } else {
                None
            }
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn node(role: &str, name: &str) -> AxNode {
        AxNode {
            role: role.to_string(),
            description: (!name.is_empty()).then(|| name.to_string()),
            ..AxNode::default()
        }
    }

    fn password() -> Vec<AxNode> {
        vec![AxNode {
            role: "AXTextField".to_string(),
            subrole: Some("AXSecureTextField".to_string()),
            ..AxNode::default()
        }]
    }

    fn pointed(chain: Vec<AxNode>) -> ScreenContext {
        ScreenContext {
            pointed: chain,
            ..ScreenContext::default()
        }
    }

    fn focused(chain: Vec<AxNode>) -> ScreenContext {
        ScreenContext {
            focused: chain,
            ..ScreenContext::default()
        }
    }

    fn click() -> Value {
        json!({"action": "left_click", "coordinate": [10, 10]})
    }

    #[test]
    fn typing_into_a_password_field_is_a_hazard() {
        let screen = focused(password());
        for input in [
            json!({"action": "type", "text": "hunter2"}),
            json!({"action": "key", "text": "a"}),
            json!({"action": "key", "text": "shift+a"}),
            json!({"action": "key", "text": "cmd+v"}),
            json!({"action": "hold_key", "text": "a"}),
        ] {
            assert_eq!(
                screen_hazard(&input, &screen),
                Some(ScreenHazard::PasswordField),
                "{input}"
            );
        }
        for input in [
            json!({"action": "key", "text": "Tab"}),
            json!({"action": "key", "text": "cmd+a"}),
            json!({"action": "screenshot"}),
        ] {
            assert_eq!(screen_hazard(&input, &screen), None, "{input}");
        }
    }

    #[test]
    fn the_sheet_never_shows_what_was_typed() {
        let hazard = screen_hazard(
            &json!({"action": "type", "text": "hunter2"}),
            &focused(password()),
        );
        assert_eq!(
            hazard.map(|h| h.description()),
            Some("Type into a password field".to_string())
        );
    }

    #[test]
    fn clicking_a_send_delete_or_pay_control_is_a_hazard() {
        for label in [
            "Send",
            "Send \u{202a}(\u{2318}Enter)\u{202c}",
            "Send Message",
            "Reply and send",
            "Delete",
            "Delete forever",
            "Delete 3 items",
            "Move to Trash",
            "Move to Bin",
            "Empty Trash\u{2026}",
            "Pay",
            "Pay $12.99",
            "Buy now with 1-Click",
        ] {
            let screen = pointed(vec![node("AXButton", label)]);
            assert!(screen_hazard(&click(), &screen).is_some(), "{label}");
        }
    }

    #[test]
    fn the_text_inside_a_web_button_names_it() {
        let inner = AxNode {
            role: "AXStaticText".to_string(),
            text: Some("Send".to_string()),
            ..AxNode::default()
        };
        let screen = pointed(vec![inner, node("AXButton", "")]);
        assert_eq!(
            screen_hazard(&click(), &screen),
            Some(ScreenHazard::Control("Send".to_string()))
        );
    }

    #[test]
    fn an_ordinary_click_or_keystroke_never_asks() {
        for label in [
            "",
            "OK",
            "Compose",
            "Reply",
            "Sender",
            "Sent",
            "Payment methods",
            "Buyer guide",
            "Send me the invoice when you get a chance",
        ] {
            let screen = pointed(vec![node("AXButton", label)]);
            assert_eq!(screen_hazard(&click(), &screen), None, "{label}");
        }
        // A folder or a heading called "Delete" is not a control.
        let screen = pointed(vec![node("AXStaticText", "Delete"), node("AXRow", "")]);
        assert_eq!(screen_hazard(&click(), &screen), None);
        // Nothing exposed, nothing to read.
        assert_eq!(screen_hazard(&click(), &ScreenContext::default()), None);
        let typing = json!({"action": "type", "text": "hello there\n"});
        assert_eq!(
            screen_hazard(&typing, &focused(vec![node("AXTextArea", "Message")])),
            None
        );
    }

    #[test]
    fn return_and_space_press_the_focused_control() {
        let screen = focused(vec![node("AXButton", "Send")]);
        for key in ["Return", "space", "KP_Enter"] {
            let input = json!({"action": "key", "text": key});
            assert!(screen_hazard(&input, &screen).is_some(), "{key}");
        }
        let tab = json!({"action": "key", "text": "Tab"});
        assert_eq!(screen_hazard(&tab, &screen), None);
    }

    #[test]
    fn return_presses_the_default_button_and_space_does_not() {
        let screen = ScreenContext {
            default_button: vec![node("AXButton", "Empty Trash")],
            ..ScreenContext::default()
        };
        let enter = json!({"action": "key", "text": "Return"});
        assert!(screen_hazard(&enter, &screen).is_some());
        let space = json!({"action": "key", "text": "space"});
        assert_eq!(screen_hazard(&space, &screen), None);
    }

    #[test]
    fn sends_and_empty_trash_are_critical_however_command_is_spelled() {
        for combo in [
            "cmd+Return",
            "super+Return",
            "command+enter",
            "cmd+shift+d",
            "super+shift+D",
            "cmd+shift+Delete",
            "cmd+shift+BackSpace",
            "cmd+alt+shift+delete",
            "meta+Return",
        ] {
            assert_eq!(
                key_combo_risk(&json!({"action": "key", "text": combo})),
                RiskLevel::Critical,
                "{combo}"
            );
        }
        for combo in [
            "cmd+Delete",
            "super+BackSpace",
            "cmd+q",
            "super+q",
            "ctrl+alt+delete",
        ] {
            assert_eq!(
                key_combo_risk(&json!({"action": "key", "text": combo})),
                RiskLevel::High,
                "{combo}"
            );
        }
        for combo in [
            "Return",
            "cmd+c",
            "cmd+d",
            "shift+Delete",
            "Delete",
            "ctrl+a",
        ] {
            assert_eq!(
                key_combo_risk(&json!({"action": "key", "text": combo})),
                RiskLevel::Low,
                "{combo}"
            );
        }
    }

    #[test]
    fn the_key_field_is_read_like_the_executor_reads_it() {
        let input = json!({"action": "key", "key": "cmd+Return", "text": "a"});
        assert_eq!(key_combo_risk(&input), RiskLevel::Critical);
    }

    fn failed_focus() -> ScreenContext {
        ScreenContext {
            focused_failed: true,
            ..ScreenContext::default()
        }
    }

    #[test]
    fn a_failed_lookup_asks_before_typing_or_return() {
        let typing = json!({"action": "type", "text": "hunter2"});
        assert_eq!(
            screen_hazard(&typing, &failed_focus()),
            Some(ScreenHazard::Unreadable)
        );
        let letter = json!({"action": "key", "text": "a"});
        assert_eq!(
            screen_hazard(&letter, &failed_focus()),
            Some(ScreenHazard::Unreadable)
        );
        let enter = json!({"action": "key", "text": "Return"});
        assert_eq!(
            screen_hazard(&enter, &failed_focus()),
            Some(ScreenHazard::Unreadable)
        );
        let default_failed = ScreenContext {
            default_button_failed: true,
            ..ScreenContext::default()
        };
        assert_eq!(
            screen_hazard(&enter, &default_failed),
            Some(ScreenHazard::Unreadable)
        );
        assert_eq!(
            screen_hazard(&typing, &ScreenContext::all_failed()),
            Some(ScreenHazard::Unreadable)
        );
    }

    #[test]
    fn empty_focus_and_failed_keys_that_enter_nothing_stay_quiet() {
        // Nothing focused (empty chain, no flag) never asks.
        let typing = json!({"action": "type", "text": "hello"});
        assert_eq!(screen_hazard(&typing, &ScreenContext::default()), None);
        // Tab and Escape enter no text and press nothing.
        let tab = json!({"action": "key", "text": "Tab"});
        assert_eq!(screen_hazard(&tab, &failed_focus()), None);
    }

    #[test]
    fn typing_where_the_app_hides_its_focus_asks() {
        let hidden = ScreenContext {
            focused_unexposed: true,
            ..ScreenContext::default()
        };
        let typing = json!({"action": "type", "text": "hunter2"});
        assert_eq!(
            screen_hazard(&typing, &hidden),
            Some(ScreenHazard::Unreadable)
        );
        let letter = json!({"action": "key", "text": "a"});
        assert_eq!(
            screen_hazard(&letter, &hidden),
            Some(ScreenHazard::Unreadable)
        );
        // Empty text, keys that enter nothing, and clicks stay quiet.
        let empty = json!({"action": "type", "text": ""});
        assert_eq!(screen_hazard(&empty, &hidden), None);
        let tab = json!({"action": "key", "text": "Tab"});
        assert_eq!(screen_hazard(&tab, &hidden), None);
        let click = json!({"action": "left_click", "coordinate": [10, 10]});
        assert_eq!(screen_hazard(&click, &hidden), None);
    }

    #[test]
    fn a_click_with_nothing_exposed_does_not_ask_but_a_failed_lookup_does() {
        let click = json!({"action": "left_click", "coordinate": [10, 10]});
        assert_eq!(screen_hazard(&click, &ScreenContext::default()), None);
        let failed_point = ScreenContext {
            pointed_failed: true,
            ..ScreenContext::default()
        };
        for action in [
            "left_click",
            "double_click",
            "triple_click",
            "left_mouse_down",
        ] {
            let click = json!({"action": action, "coordinate": [10, 10]});
            assert_eq!(
                screen_hazard(&click, &failed_point),
                Some(ScreenHazard::Unreadable),
                "{action}"
            );
        }
    }

    #[test]
    fn a_failed_lookup_on_the_send_button_asks() {
        // A hung app answers nothing about the Send button under the pointer;
        // the click must not run unprompted.
        let click = json!({"action": "left_click", "coordinate": [10, 10]});
        let hung = ScreenContext {
            pointed_failed: true,
            ..ScreenContext::default()
        };
        assert_eq!(screen_hazard(&click, &hung), Some(ScreenHazard::Unreadable));
        // A readable Send still names itself rather than reading as unreadable.
        let send = pointed(vec![node("AXButton", "Send")]);
        assert_eq!(
            screen_hazard(&click, &send),
            Some(ScreenHazard::Control("Send".to_string()))
        );
    }
}
