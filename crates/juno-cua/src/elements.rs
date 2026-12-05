//! `listElements` and `pressElement`: a window's controls by number, in the MCP
//! server.
//!
//! Numbering and "only what changed" are the app's own
//! (`computer_use_ai_sdk::element_snapshots`). They are offered by `serve-mcp`
//! alone: a one-shot command ends with its process, so a number it printed
//! could not be acted on or compared against by the next one.

use computer_use_ai_sdk::ax_elements::{self, Element};
use computer_use_ai_sdk::click_verify::ClickKind;
use computer_use_ai_sdk::element_snapshots::{parse_element_id, Ledger, WindowKey};
use computer_use_ai_sdk::window_target::WindowSelector;
use serde_json::{json, Value};
use std::time::Duration;

/// The most elements one listing returns, as in the app.
const MAX_LISTED: usize = 200;

/// Gaps before believing a press changed nothing: an app answers a beat later.
const READBACK_GAPS_MS: [u64; 4] = [50, 100, 120, 150];

/// What this server's client has been told about each window.
#[derive(Default)]
pub struct Elements {
    ledger: Ledger<Element>,
}

impl Elements {
    /// The tool entries for `tools/list`.
    pub fn definitions() -> [Value; 2] {
        let window = json!({
            "type": ["integer", "string"],
            "description": "A window's title, its app's name (when the app has one window), or its id."
        });
        [
            json!({
                "name": "listElements",
                "description": "List a window's controls and text, each with an id that stays the same while the control exists. A repeat listing within two minutes returns only 'changes' (changed controls, removed ids, or \"No change\") unless controls were added or moved. Works on windows behind other windows.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "window": window.clone(),
                        "full": {
                            "type": "boolean",
                            "description": "Send every control, not only what changed."
                        }
                    },
                    "required": ["window"]
                }
            }),
            json!({
                "name": "pressElement",
                "description": "Press a control by its id from the latest listElements, without moving the pointer. The result's 'window_changes' holds what changed in the window you pressed in; a window the press opened is not covered, so list it by name. If the result has no 'window_changes', list again. An id from another window, or of a control that has gone, is refused with the reason.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "element": {
                            "type": ["string", "integer"],
                            "description": "An id such as \"e7\"."
                        },
                        "window": window
                    },
                    "required": ["element"]
                }
            }),
        ]
    }

    /// Run one of these tools, or `None` when `name` is not one of them.
    pub fn call(&mut self, name: &str, args: &Value) -> Option<Result<Value, String>> {
        match name {
            "listElements" => Some(self.list(args)),
            "pressElement" => Some(self.press(args)),
            _ => None,
        }
    }

    fn list(&mut self, args: &Value) -> Result<Value, String> {
        let key = named_window(args)?
            .ok_or("Name the window to list, for example {\"window\": \"Calculator\"}")?;
        self.read(key, args["full"].as_bool().unwrap_or(false))
    }

    fn press(&mut self, args: &Value) -> Result<Value, String> {
        let id = match &args["element"] {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            _ => return Err("Missing 'element': an id from listElements".to_string()),
        };
        let number = parse_element_id(&id)
            .ok_or_else(|| format!("'{id}' is not an element id; ids look like \"e12\""))?;
        let named = named_window(args)?.map(|w| w.window_id);
        let (key, element) = self
            .ledger
            .resolve(number, named)
            .map(|(key, (_, element))| (key, element.clone()))
            .map_err(|refusal| refusal.reason(&id))?;
        let method = ax_elements::press_nearest(&element, ClickKind::Left)?;
        let mut response = json!({ "success": true, "method": method });

        // Nothing to add when the press closed the window.
        let mut gaps = READBACK_GAPS_MS.into_iter();
        while let Ok(mut changes) = self.read(key, false) {
            if changes["changes"] == "No change" {
                if let Some(gap) = gaps.next() {
                    // Blocking is fine: this server answers one request at a time.
                    std::thread::sleep(Duration::from_millis(gap));
                    continue;
                }
            }
            if let Some(changes) = changes.as_object_mut() {
                changes.remove("note");
            }
            response["window_changes"] = changes;
            break;
        }
        Ok(response)
    }

    fn read(&mut self, key: WindowKey, full: bool) -> Result<Value, String> {
        let mut elements = ax_elements::window_elements(key.pid, key.window_id, MAX_LISTED + 1)?;
        let truncated = elements.len() > MAX_LISTED;
        elements.truncate(MAX_LISTED);
        let mut response = ax_elements::describe_listing(
            &mut self.ledger,
            key,
            elements,
            |(info, _)| info,
            |(x, y, width, height)| Some((x + width / 2.0, y + height / 2.0)),
            full,
        );
        response["window"] = json!({ "id": key.window_id });
        if truncated {
            response["truncated"] =
                json!(format!("Only the first {MAX_LISTED} elements are listed."));
        }
        Ok(response)
    }
}

/// The on-screen window the `window` argument names, when it names one.
fn named_window(args: &Value) -> Result<Option<WindowKey>, String> {
    let Some(selector) = WindowSelector::from_input(args)? else {
        return Ok(None);
    };
    #[cfg(target_os = "macos")]
    {
        let records = computer_use_ai_sdk::platforms::macos::display::list_window_records();
        let own_pid = std::process::id() as i32;
        let window =
            computer_use_ai_sdk::window_target::select_window(&records, &selector, own_pid)?;
        Ok(Some(WindowKey {
            pid: window.pid,
            window_id: window.id,
        }))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = selector;
        Err("Window targeting is only available on macOS".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_its_own_tools_are_handled() {
        let mut elements = Elements::default();
        assert!(elements.call("getUiTree", &json!({})).is_none());
        let refused = elements.call("pressElement", &json!({ "element": "e1" }));
        assert!(matches!(refused, Some(Err(reason)) if reason.contains("listed")));
    }
}
