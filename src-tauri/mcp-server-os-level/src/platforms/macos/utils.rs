#[cfg(feature = "screencapturekit-backend")]
use super::capture_backend::{capture_backend, CaptureBackend};
use super::element::MacOSUIElement; // Added for the new function
use crate::element::UIElementImpl; // Import the trait providing .attributes()
use crate::AutomationError;
use accessibility::{AXAttribute, AXUIElement, AXUIElementAttributes}; // Import AXUIElementAttributes trait
use base64::prelude::{Engine as _, BASE64_STANDARD};
use core_foundation::string::CFString;
use core_graphics::display::{
    CGDirectDisplayID, CGDisplay, CGDisplayBounds, CGGetActiveDisplayList, CGMainDisplayID,
}; // Use CGGetActiveDisplayList
use core_graphics::event::CGEvent; // From HEAD
use core_graphics::event_source::{CGEventSource, CGEventSourceStateID}; // From HEAD
use core_graphics::geometry::{CGPoint, CGRect}; // Removed CGPointMake, CGRectContainsPoint
use core_graphics::image::CGImage;
use image::{imageops, ImageBuffer, ImageFormat, Rgba}; // Use ImageFormat instead of ImageOutputFormat. Removed unused Pixel, RgbaImage. Added imageops
use std::io::Cursor; // Added for image encoding
use tracing::{debug, warn}; // Added warn // From Main

// Modified to return Vec<String> for multiple possible role matches
pub(crate) fn map_generic_role_to_macos_roles(role: &str) -> Vec<String> {
    match role.to_lowercase().as_str() {
        "window" => vec!["AXWindow".to_string()],
        "button" => vec![
            "AXButton".to_string(),
            "AXMenuItem".to_string(),
            "AXMenuBarItem".to_string(),
            "AXStaticText".to_string(), // Some text might be clickable buttons
            "AXImage".to_string(),      // Some images might be clickable buttons
        ], // Button can be any of these
        "checkbox" => vec!["AXCheckBox".to_string()],
        "menu" => vec!["AXMenu".to_string()],
        "menuitem" => vec!["AXMenuItem".to_string(), "AXMenuBarItem".to_string()], // Include both types
        "dialog" => vec!["AXSheet".to_string(), "AXDialog".to_string()], // macOS often uses Sheet or Dialog
        "text" | "textfield" | "input" | "textbox" => vec![
            "AXTextField".to_string(),
            "AXTextArea".to_string(),
            "AXText".to_string(),
            "AXComboBox".to_string(),
            "AXTextEdit".to_string(),
            "AXSearchField".to_string(),
            "AXWebArea".to_string(), // Web content might contain inputs
            "AXGroup".to_string(),   // Twitter uses groups that contain editable content
            "AXGenericElement".to_string(), // Generic elements that might be inputs
            "AXURIField".to_string(), // Explicit URL field type
            "AXAddressField".to_string(), // Another common name for URL fields
            "AXStaticText".to_string(), // Static text fields
        ],
        // Add specific support for URL fields
        "url" | "urlfield" => vec![
            "AXTextField".to_string(),    // URL fields are often text fields
            "AXURIField".to_string(),     // Explicit URL field type
            "AXAddressField".to_string(), // Another common name for URL fields
        ],
        "list" => vec!["AXList".to_string()],
        "listitem" => vec!["AXCell".to_string()], // List items are often cells in macOS
        "combobox" => vec!["AXPopUpButton".to_string(), "AXComboBox".to_string()],
        "tab" => vec!["AXTabGroup".to_string()],
        "tabitem" => vec!["AXRadioButton".to_string()], // Tab items are sometimes radio buttons
        "toolbar" => vec!["AXToolbar".to_string()],

        _ => vec![role.to_string()], // Keep as-is for unknown roles
    }
}

pub(crate) fn macos_role_to_generic_role(role: &str) -> Vec<String> {
    match role.to_lowercase().as_str() {
        "axwindow" => vec!["window".to_string()],
        "axbutton" | "axmenuitem" | "axmenubaritem" => vec!["button".to_string()],
        "axtextfield" | "axtextarea" | "axtextedit" | "axsearchfield" | "axurifield"
        | "axaddressfield" => vec![
            "textfield".to_string(),
            "input".to_string(),
            "textbox".to_string(),
            "url".to_string(),
            "urlfield".to_string(),
        ],
        "axlist" => vec!["list".to_string()],
        "axcell" => vec!["listitem".to_string()],
        "axsheet" | "axdialog" => vec!["dialog".to_string()],
        "axgroup" | "axgenericelement" | "axwebarea" => {
            vec!["group".to_string(), "genericElement".to_string()]
        }
        _ => vec![role.to_string()],
    }
}
// Helper function to get PIDs of running applications using NSWorkspace
// #[allow(clippy::unexpected_cfg_condition)] // Removed: deprecated cfg condition
pub(crate) fn get_running_application_pids(
    use_background_apps: bool,
) -> Result<Vec<i32>, AutomationError> {
    // Implementation using Objective-C bridging
    unsafe {
        use objc::{class, msg_send, sel, sel_impl};

        let workspace_class = class!(NSWorkspace);
        let shared_workspace: *mut objc::runtime::Object =
            msg_send![workspace_class, sharedWorkspace];
        let apps: *mut objc::runtime::Object = msg_send![shared_workspace, runningApplications];
        let count: usize = msg_send![apps, count];

        let mut pids = Vec::with_capacity(count);
        for i in 0..count {
            let app: *mut objc::runtime::Object = msg_send![apps, objectAtIndex:i];

            if !use_background_apps {
                let activation_policy: i32 = msg_send![app, activationPolicy];
                // NSApplicationActivationPolicyRegular = 0
                // NSApplicationActivationPolicyAccessory = 1
                // NSApplicationActivationPolicyProhibited = 2 (background only)
                if activation_policy == 2 || activation_policy == 1 {
                    // NSApplicationActivationPolicyProhibited or NSApplicationActivationPolicyAccessory
                    continue;
                }
            }
            // Filter out common background workers by bundle identifier
            let bundle_id: *mut objc::runtime::Object = msg_send![app, bundleIdentifier];
            if !bundle_id.is_null() {
                let bundle_id_str: String = {
                    let nsstring = bundle_id as *const objc::runtime::Object;
                    let bytes: *const std::os::raw::c_char = msg_send![nsstring, UTF8String];
                    let len: usize = msg_send![nsstring, lengthOfBytesUsingEncoding:4]; // NSUTF8StringEncoding = 4
                    let bytes_slice = std::slice::from_raw_parts(bytes as *const u8, len);
                    String::from_utf8_lossy(bytes_slice).into_owned()
                };

                // Skip common background processes and workers
                if bundle_id_str.contains(".worker")
                    || bundle_id_str.contains("com.apple.WebKit")
                    || bundle_id_str.contains("com.apple.CoreServices")
                    || bundle_id_str.contains(".helper")
                    || bundle_id_str.contains(".agent")
                {
                    debug!("Filtered out background worker: {}", bundle_id_str);
                    continue;
                }
            }

            let pid: i32 = msg_send![app, processIdentifier];
            pids.push(pid);
        }

        debug!("Found {} application PIDs", pids.len());
        Ok(pids)
    }
}

// Add this helper function after the selector handler
pub(crate) fn element_contains_text(e: &AXUIElement, text: &str) -> bool {
    // Check immediate element attributes for text
    let contains_in_value = e
        .value()
        .ok()
        .and_then(|v| v.downcast_into::<CFString>())
        .is_some_and(|s| s.to_string().contains(text));

    if contains_in_value {
        return true;
    }

    // Check title, description and other text attributes
    let contains_in_title = e.title().ok().is_some_and(|t| t.to_string().contains(text));

    let contains_in_desc = e
        .description()
        .ok()
        .is_some_and(|d| d.to_string().contains(text));

    // Check common text attributes
    for attr_name in &[
        // Changed to &[&str]
        "AXValue",
        "AXTitle",
        "AXDescription",
        "AXHelp",
        "AXLabel",
        "AXText",
    ] {
        let attr = AXAttribute::new(&CFString::new(attr_name)); // Correctly create CFString here
        if let Ok(value) = e.attribute(&attr) {
            if let Some(cf_string) = value.downcast_into::<CFString>() {
                if cf_string.to_string().contains(text) {
                    return true;
                }
            }
        }
    }

    contains_in_title || contains_in_desc
}

/// Captures a screenshot of the display containing the cursor and returns the raw
/// image buffer, with no PNG or base64 encoding applied.
///
/// This is the zero-encode sibling of [`capture_and_encode_screenshot`]. Callers that
/// re-encode the image themselves (resize + JPEG, for example) should use this instead:
/// the PNG encode plus base64 round-trip in `capture_and_encode_screenshot` costs roughly
/// 180ms per capture at 1920x1080 and is pure waste when the PNG is immediately discarded.
pub fn capture_screenshot_buffer() -> Result<ImageBuffer<Rgba<u8>, Vec<u8>>, AutomationError> {
    // 1. Get current cursor position
    let cursor_point = {
        // Use kCGEventSourceStateHIDSystemState to get the event source for system events
        let event_source =
            CGEventSource::new(CGEventSourceStateID::HIDSystemState).map_err(|_| {
                AutomationError::PlatformError("Failed to create HID event source".to_string())
            })?;
        let event = CGEvent::new(event_source).map_err(|_| {
            AutomationError::PlatformError(
                "Failed to create null CGEvent to get location".to_string(),
            )
        })?;
        event.location() // This returns CGPoint in global coordinates
    };
    debug!(
        "Current cursor position: ({}, {})",
        cursor_point.x, cursor_point.y
    );

    // 2. Find the display containing the cursor
    let target_display_id = match find_display_containing_point(cursor_point) {
        Ok(id) => {
            debug!("Cursor found on display ID: {}", id);
            id
        }
        Err(e) => {
            warn!(
                "Failed to find display for cursor at ({}, {}): {}. Falling back to main display.",
                cursor_point.x, cursor_point.y, e
            );
            unsafe { CGMainDisplayID() } // Fallback to main display
        }
    };

    // 3. Capture the specific display (uses ScreenCaptureKit when available)
    let buffer = capture_display_buffer(Some(target_display_id))?;
    debug!("Captured screenshot for display ID: {}", target_display_id);

    Ok(buffer)
}

/// Captures one display, chosen by the caller, as a raw image buffer.
///
/// For callers that have already decided which display a picture is of (and
/// record its size and origin for the coordinates sent against it): capturing
/// "the display under the cursor" a second time could pick another display
/// if the pointer crossed over in between.
pub fn capture_display_screenshot_buffer(
    display_id: CGDirectDisplayID,
) -> Result<ImageBuffer<Rgba<u8>, Vec<u8>>, AutomationError> {
    capture_display_buffer(Some(display_id))
}

/// Captures a screenshot of the main display and encodes it as base64 PNG.
///
/// Behaviour is unchanged for existing callers: this performs exactly the same capture
/// as before (now shared with `capture_screenshot_buffer`) followed by the same PNG +
/// base64 encode it always did.
pub fn capture_and_encode_screenshot() -> Result<String, AutomationError> {
    let buffer = capture_screenshot_buffer()?;

    // 4. Encode
    encode_imagebuffer_to_base64_png(&buffer)
}

/// Captures a screenshot of a specific UI element and encodes it as base64 PNG.
/// Currently assumes the element is on the main display.
pub fn capture_element_screenshot(element: &MacOSUIElement) -> Result<String, AutomationError> {
    let (x, y, width, height) = element.bounds()?;

    // Add check for zero or negative dimensions immediately after getting bounds
    // Check if dimensions are strictly positive before proceeding
    if width <= 0.0 || height <= 0.0 {
        let attrs = element.attributes(); // Get attributes for context
        let role = attrs.role;
        let label = attrs.label.unwrap_or_else(|| "N/A".to_string());
        // Log the specific warning
        warn!(
            "Cannot capture screenshot for element with zero or negative dimensions. Role: '{}', Label: '{}', Bounds: ({}, {}, {}, {})",
            role, label, x, y, width, height
        );
        // Return the specific error variant
        return Err(AutomationError::ZeroElementDimensions {
            role,
            label,
            x,
            y,
            width,
            height,
        });
    }

    // Get the center point of the element
    let center_x = x + width / 2.0;
    let center_y = y + height / 2.0;
    let element_center_point = CGPoint {
        x: center_x,
        y: center_y,
    }; // Construct CGPoint directly

    // Find the display containing the element's center point
    let target_display_id = match find_display_containing_point(element_center_point) {
        Ok(id) => id,
        Err(_) => {
            warn!(
                "Could not determine display for element at ({}, {}). Defaulting to main display.",
                center_x, center_y
            );
            unsafe { CGMainDisplayID() } // Fallback to main display
        }
    };

    // Get the bounds of the target display
    let display_bounds = unsafe { CGDisplayBounds(target_display_id) };

    // Adjust element coordinates to be relative to the target display's origin
    let relative_x = x - display_bounds.origin.x;
    let relative_y = y - display_bounds.origin.y;

    // Create a CGRect for the element's bounds, now relative to the target display
    // Ensure bounds are positive and convert to u32 for cropping
    // Use floor() for position and ceil() for dimensions, ensuring minimum 1px size.
    let crop_x = relative_x.max(0.0).floor() as u32;
    let crop_y = relative_y.max(0.0).floor() as u32;
    let crop_width = width.max(1.0).ceil() as u32; // Ensure at least 1px width
    let crop_height = height.max(1.0).ceil() as u32; // Ensure at least 1px height

    // Capture the *target* display (uses ScreenCaptureKit when available)
    let display_buffer = capture_display_buffer(Some(target_display_id))?;

    // Crop the ImageBuffer
    // Check if crop dimensions are valid within the display buffer
    if crop_x + crop_width > display_buffer.width()
        || crop_y + crop_height > display_buffer.height()
    {
        warn!(
            "Element bounds ({}, {}, {}, {}) exceed screen dimensions ({}, {}). Clamping crop.",
            crop_x,
            crop_y,
            crop_width,
            crop_height,
            display_buffer.width(),
            display_buffer.height()
        );
        // Optionally clamp dimensions, or return error. For now, let crop_imm handle it (it might panic or return subimage).
        // Let's clamp to avoid panic from crop_imm if width/height are 0 or exceed boundaries after clamping x/y.
        let clamped_width = crop_width.min(display_buffer.width().saturating_sub(crop_x));
        let clamped_height = crop_height.min(display_buffer.height().saturating_sub(crop_y));
        if clamped_width == 0 || clamped_height == 0 {
            // Add element context to this error message as well
            let attrs = element.attributes();
            let role = attrs.role;
            let label = attrs.label.unwrap_or_else(|| "N/A".to_string());
            let err_msg = format!(
                "Element bounds result in zero-size crop area after clamping. Role: '{}', Label: '{}', Original Bounds: ({}, {}, {}, {}), Clamped Crop: ({}, {}, {}, {})",
                role, label, x, y, width, height, crop_x, crop_y, clamped_width, clamped_height
             );
            warn!("{}", err_msg);
            // Keep this as PlatformError for now, as it's a different condition (clamping issue)
            return Err(AutomationError::PlatformError(err_msg));
        }
        let cropped_buffer = imageops::crop_imm(
            &display_buffer,
            crop_x,
            crop_y,
            clamped_width,
            clamped_height,
        )
        .to_image();
        encode_imagebuffer_to_base64_png(&cropped_buffer) // Encode the cropped buffer
    } else if crop_width == 0 || crop_height == 0 {
        // Also add context here for the direct zero-size crop case
        let attrs = element.attributes();
        let role = attrs.role;
        let label = attrs.label.unwrap_or_else(|| "N/A".to_string());
        let err_msg = format!(
            "Element bounds result in zero-size crop area before clamping (likely due to u32 conversion). Role: '{}', Label: '{}', Original Bounds: ({}, {}, {}, {})",
            role, label, x, y, width, height
         );
        warn!("{}", err_msg);
        // Keep this as PlatformError as well (conversion/clamping issue)
        Err(AutomationError::PlatformError(err_msg))
    } else {
        // Crop the buffer using the original element bounds (as u32)
        let cropped_buffer =
            imageops::crop_imm(&display_buffer, crop_x, crop_y, crop_width, crop_height).to_image();
        encode_imagebuffer_to_base64_png(&cropped_buffer) // Encode the cropped buffer
    }
}

/// Captures a screenshot of a specific window and encodes it as base64 PNG.
/// `window_element` should be a UIElement representing a window (role == "AXWindow").
pub fn capture_window_screenshot(
    window_element: &MacOSUIElement,
) -> Result<String, AutomationError> {
    // Verify that the element is a window
    let attrs = window_element.attributes();
    if attrs.role != "AXWindow" {
        return Err(AutomationError::PlatformError(format!(
            "Element is not a window. Expected role 'AXWindow', got '{}'",
            attrs.role
        )));
    }

    // Get window bounds
    let (x, y, width, height) = window_element.bounds()?;

    // Check for valid dimensions
    if width <= 0.0 || height <= 0.0 {
        let label = attrs.label.unwrap_or_else(|| "N/A".to_string());
        warn!(
            "Cannot capture screenshot for window with zero or negative dimensions. Label: '{}', Bounds: ({}, {}, {}, {})",
            label, x, y, width, height
        );
        return Err(AutomationError::ZeroElementDimensions {
            role: attrs.role,
            label,
            x,
            y,
            width,
            height,
        });
    }

    // Get the center point of the window to determine which display it's on
    let center_x = x + width / 2.0;
    let center_y = y + height / 2.0;
    let window_center_point = CGPoint {
        x: center_x,
        y: center_y,
    };

    // Find the display containing the window's center point
    let target_display_id = match find_display_containing_point(window_center_point) {
        Ok(id) => id,
        Err(_) => {
            warn!(
                "Could not determine display for window at ({}, {}). Defaulting to main display.",
                center_x, center_y
            );
            unsafe { CGMainDisplayID() }
        }
    };

    // Get the bounds of the target display
    let display_bounds = unsafe { CGDisplayBounds(target_display_id) };

    // Adjust window coordinates to be relative to the target display's origin
    let relative_x = x - display_bounds.origin.x;
    let relative_y = y - display_bounds.origin.y;

    // Create crop parameters, ensuring they're positive and within display bounds
    let crop_x = relative_x.max(0.0).floor() as u32;
    let crop_y = relative_y.max(0.0).floor() as u32;
    let crop_width = width.max(1.0).ceil() as u32;
    let crop_height = height.max(1.0).ceil() as u32;

    // Capture the target display (uses ScreenCaptureKit when available)
    let display_buffer = capture_display_buffer(Some(target_display_id))?;

    // Validate crop dimensions
    if crop_x + crop_width > display_buffer.width()
        || crop_y + crop_height > display_buffer.height()
    {
        warn!(
            "Window bounds ({}, {}, {}, {}) exceed screen dimensions ({}, {}). Clamping crop.",
            crop_x,
            crop_y,
            crop_width,
            crop_height,
            display_buffer.width(),
            display_buffer.height()
        );

        let clamped_width = crop_width.min(display_buffer.width().saturating_sub(crop_x));
        let clamped_height = crop_height.min(display_buffer.height().saturating_sub(crop_y));

        if clamped_width == 0 || clamped_height == 0 {
            let label = attrs.label.unwrap_or_else(|| "N/A".to_string());
            let err_msg = format!(
                "Window bounds result in zero-size crop area after clamping. Label: '{}', Original Bounds: ({}, {}, {}, {}), Clamped Crop: ({}, {}, {}, {})",
                label, x, y, width, height, crop_x, crop_y, clamped_width, clamped_height
            );
            warn!("{}", err_msg);
            return Err(AutomationError::PlatformError(err_msg));
        }

        let cropped_buffer = imageops::crop_imm(
            &display_buffer,
            crop_x,
            crop_y,
            clamped_width,
            clamped_height,
        )
        .to_image();
        encode_imagebuffer_to_base64_png(&cropped_buffer)
    } else if crop_width == 0 || crop_height == 0 {
        let label = attrs.label.unwrap_or_else(|| "N/A".to_string());
        let err_msg = format!(
            "Window bounds result in zero-size crop area. Label: '{}', Original Bounds: ({}, {}, {}, {})",
            label, x, y, width, height
        );
        warn!("{}", err_msg);
        Err(AutomationError::PlatformError(err_msg))
    } else {
        // Crop the buffer using the window bounds
        let cropped_buffer =
            imageops::crop_imm(&display_buffer, crop_x, crop_y, crop_width, crop_height).to_image();
        encode_imagebuffer_to_base64_png(&cropped_buffer)
    }
}

/// Converts a CGImage into an ImageBuffer<Rgba<u8>, Vec<u8>>.
fn cgimage_to_imagebuffer(
    cg_image: CGImage,
) -> Result<ImageBuffer<Rgba<u8>, Vec<u8>>, AutomationError> {
    let width = cg_image.width();
    let height = cg_image.height();
    let data = cg_image.data();
    let bytes = data.bytes();

    let expected_len_min = width * height * 4;
    if bytes.len() < expected_len_min {
        return Err(AutomationError::PlatformError(format!(
            "Screenshot data length mismatch: expected at least {}, got {}",
            expected_len_min,
            bytes.len()
        )));
    }

    let mut img_buffer = ImageBuffer::new(width as u32, height as u32);
    for y in 0..height {
        for x in 0..width {
            let index = (y * cg_image.bytes_per_row()) + (x * 4);
            if index + 3 >= bytes.len() {
                warn!(
                    "Reached end of screenshot data prematurely at ({}, {}), index {}",
                    x, y, index
                );
                break;
            }
            let b = bytes[index];
            let g = bytes[index + 1];
            let r = bytes[index + 2];
            let a = bytes[index + 3];
            img_buffer.put_pixel(x as u32, y as u32, Rgba([r, g, b, a]));
        }
    }
    Ok(img_buffer)
}

/// Encodes an ImageBuffer into a base64 PNG string.
fn encode_imagebuffer_to_base64_png(
    buffer: &ImageBuffer<Rgba<u8>, Vec<u8>>,
) -> Result<String, AutomationError> {
    let mut png_data = Cursor::new(Vec::new());
    buffer
        .write_to(&mut png_data, ImageFormat::Png)
        .map_err(|e| AutomationError::PlatformError(format!("Failed to encode PNG: {}", e)))?;
    let base64_string = BASE64_STANDARD.encode(png_data.into_inner());
    Ok(base64_string)
}

/// Encodes an ImageBuffer into a base64 JPEG string at the specified quality (1-100).
/// JPEG is ~60% smaller than PNG for UI screenshots with negligible quality loss at quality >= 80.
pub fn encode_imagebuffer_to_base64_jpeg(
    buffer: &ImageBuffer<Rgba<u8>, Vec<u8>>,
    quality: u8,
) -> Result<String, AutomationError> {
    // JPEG doesn't support alpha — convert RGBA to RGB
    let (width, height) = buffer.dimensions();
    let mut rgb_data = Vec::with_capacity((width * height * 3) as usize);
    for pixel in buffer.pixels() {
        rgb_data.push(pixel[0]); // R
        rgb_data.push(pixel[1]); // G
        rgb_data.push(pixel[2]); // B
    }
    let rgb_buffer: ImageBuffer<image::Rgb<u8>, Vec<u8>> =
        ImageBuffer::from_raw(width, height, rgb_data).ok_or_else(|| {
            AutomationError::PlatformError(
                "Failed to create RGB buffer for JPEG encoding".to_string(),
            )
        })?;

    let mut jpeg_data = Cursor::new(Vec::new());
    let encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg_data, quality);
    rgb_buffer
        .write_with_encoder(encoder)
        .map_err(|e| AutomationError::PlatformError(format!("Failed to encode JPEG: {}", e)))?;
    let base64_string = BASE64_STANDARD.encode(jpeg_data.into_inner());
    Ok(base64_string)
}

/// How long one ScreenCaptureKit capture may take before the caller gives up
/// on it and uses CoreGraphics instead. A healthy capture takes well under a
/// second, content enumeration included.
#[cfg(feature = "screencapturekit-backend")]
const SCREENCAPTUREKIT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// ScreenCaptureKit captures that timed out and have still not returned.
#[cfg(feature = "screencapturekit-backend")]
static STALLED_SCREENCAPTUREKIT_CAPTURES: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

/// Runs one ScreenCaptureKit capture with a deadline.
///
/// The crate's synchronous calls (`SCShareableContent::get`,
/// `SCScreenshotManager::capture_image`) wait on a completion handler with no
/// timeout, and ScreenCaptureKit does not promise to call it: on macOS 26 a
/// capture has been seen to never return while `screencapture` and
/// CoreGraphics worked, which left `juno-cua screenshot` and the MCP
/// `captureScreenshot` tool hanging for good. So the capture runs on its own
/// thread and the caller waits at most `timeout`, then gets an error, which
/// every caller already degrades to CoreGraphics.
///
/// A timed-out capture cannot be cancelled; its thread stays parked until
/// ScreenCaptureKit answers. While one is parked, `stalled` is non-zero and
/// further captures are refused at once rather than each parking another
/// thread and costing another `timeout`. When it does finish, ScreenCaptureKit
/// is used again.
#[cfg(feature = "screencapturekit-backend")]
fn run_screencapturekit_bounded<T, F>(
    what: &str,
    timeout: std::time::Duration,
    stalled: &'static std::sync::atomic::AtomicUsize,
    capture: F,
) -> Result<T, AutomationError>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, AutomationError> + Send + 'static,
{
    use std::sync::atomic::Ordering;
    use std::sync::{mpsc, Arc, Mutex, PoisonError};

    #[derive(Default)]
    struct Progress {
        finished: bool,
        abandoned: bool,
    }

    let parked = stalled.load(Ordering::SeqCst);
    if parked > 0 {
        return Err(AutomationError::PlatformError(format!(
            "{what}: an earlier ScreenCaptureKit capture has not returned ({parked} parked)"
        )));
    }

    let progress = Arc::new(Mutex::new(Progress::default()));
    let worker_progress = Arc::clone(&progress);
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("screencapturekit-capture".to_string())
        .spawn(move || {
            let result = capture();
            let mut state = worker_progress
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if state.abandoned {
                stalled.fetch_sub(1, Ordering::SeqCst);
            }
            state.finished = true;
            drop(state);
            let _ = tx.send(result);
        })
        .map_err(|e| {
            AutomationError::PlatformError(format!("{what}: could not start capture thread: {e}"))
        })?;

    match rx.recv_timeout(timeout) {
        Ok(result) => result,
        Err(mpsc::RecvTimeoutError::Timeout) => {
            let mut state = progress.lock().unwrap_or_else(PoisonError::into_inner);
            if state.finished {
                // It finished between the timeout and the lock; the result is
                // already on its way.
                drop(state);
                return rx.recv().map_err(|_| {
                    AutomationError::PlatformError(format!("{what}: capture thread vanished"))
                })?;
            }
            state.abandoned = true;
            stalled.fetch_add(1, Ordering::SeqCst);
            Err(AutomationError::PlatformError(format!(
                "{what}: ScreenCaptureKit did not answer within {timeout:?}"
            )))
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => Err(AutomationError::PlatformError(format!(
            "{what}: capture thread ended without a result"
        ))),
    }
}

/// Captures a screenshot of the specified display using ScreenCaptureKit (macOS 14.0+),
/// giving up after `SCREENCAPTUREKIT_TIMEOUT` (see `run_screencapturekit_bounded`).
#[cfg(feature = "screencapturekit-backend")]
fn capture_via_screencapturekit(
    display_id: Option<CGDirectDisplayID>,
) -> Result<ImageBuffer<Rgba<u8>, Vec<u8>>, AutomationError> {
    run_screencapturekit_bounded(
        "Display capture",
        SCREENCAPTUREKIT_TIMEOUT,
        &STALLED_SCREENCAPTUREKIT_CAPTURES,
        move || capture_via_screencapturekit_unbounded(display_id),
    )
}

/// Captures a screenshot of the specified display using ScreenCaptureKit (macOS 14.0+).
/// Returns raw RGBA pixel data as an ImageBuffer, which is faster and more efficient
/// than the legacy CGDisplay::screenshot() path. Blocks until ScreenCaptureKit
/// answers, which may be never: call it through `capture_via_screencapturekit`.
///
/// # Self-exclusion
/// All windows belonging to the current process are excluded from the capture so the AI
/// agent never sees the companion UI in screenshots. This prevents the agent from being
/// confused by its own interface elements (main window, floating panel, floating bar,
/// desktop cursor overlay, onboarding, and settings windows).
#[cfg(feature = "screencapturekit-backend")]
fn capture_via_screencapturekit_unbounded(
    display_id: Option<CGDirectDisplayID>,
) -> Result<ImageBuffer<Rgba<u8>, Vec<u8>>, AutomationError> {
    use screencapturekit::screenshot_manager::SCScreenshotManager;
    use screencapturekit::shareable_content::SCShareableContent;
    use screencapturekit::stream::configuration::SCStreamConfiguration;
    use screencapturekit::stream::content_filter::SCContentFilter;

    // The gate lives here as well as at the call site, on purpose. Below
    // macOS 14 the class reference is NULL and the call never returns, so a
    // caller that forgets the check does not get an error, it gets a thread
    // parked forever (LAC-7986). Refusing here turns that back into an
    // ordinary error, which every caller already degrades to CoreGraphics.
    if capture_backend() != CaptureBackend::ScreenCaptureKit {
        return Err(AutomationError::PlatformError(
            "ScreenCaptureKit display capture needs macOS 14; this host must use CoreGraphics"
                .to_string(),
        ));
    }

    // Get shareable content (enumerates displays/windows)
    let content = SCShareableContent::get().map_err(|e| {
        AutomationError::PlatformError(format!("SCShareableContent::get failed: {}", e))
    })?;

    let displays = content.displays();

    // Find the target display by CGDirectDisplayID
    let target_display = if let Some(id) = display_id {
        displays.iter().find(|d| d.display_id() == id)
    } else {
        displays.first()
    }
    .ok_or_else(|| {
        AutomationError::PlatformError("No displays found via ScreenCaptureKit".to_string())
    })?;

    debug!(
        "ScreenCaptureKit: capturing display {} ({}x{})",
        target_display.display_id(),
        target_display.width(),
        target_display.height()
    );

    // Self-exclusion: collect all windows owned by this process so the AI agent never
    // sees the companion UI in screenshots. Uses PID (not bundle ID) so this works for
    // both dev and production builds. Covers: main window, floating panel, floating bar,
    // desktop cursor overlay, onboarding window, and settings window.
    let raw_pid = std::process::id();
    let current_pid = match i32::try_from(raw_pid) {
        Ok(p) => p,
        Err(_) => {
            warn!("PID {raw_pid} does not fit in i32; skipping self-exclusion from screenshot");
            -1 // matches no window — falls back to capturing everything
        }
    };
    let all_windows = content.windows();
    let own_windows: Vec<_> = all_windows
        .iter()
        .filter(|w| {
            w.owning_application()
                .map(|app| app.process_id() == current_pid)
                .unwrap_or(false)
        })
        .collect();

    debug!(
        "ScreenCaptureKit: excluding {} own-process window(s) from screenshot (PID {})",
        own_windows.len(),
        current_pid
    );

    // Create content filter for this display, excluding all windows owned by this process
    let filter = SCContentFilter::create()
        .with_display(target_display)
        .with_excluding_windows(&own_windows)
        .build();

    // SCStreamConfiguration::new() outputs 1920x1080 whatever the display is,
    // so a 3024x1964 panel came back resampled and distorted (LAC-10185).
    // Ask for the display's native pixel size. SCDisplay reports points, so
    // the pixel size comes from the current display mode.
    let (px_w, px_h) = native_pixel_size(
        target_display.display_id(),
        target_display.width(),
        target_display.height(),
    );
    debug!("ScreenCaptureKit: requesting native {}x{}", px_w, px_h);
    let config = SCStreamConfiguration::new()
        .with_width(px_w)
        .with_height(px_h);

    // Capture single screenshot (synchronous — blocks until complete)
    let image = SCScreenshotManager::capture_image(&filter, &config).map_err(|e| {
        AutomationError::PlatformError(format!("SCScreenshotManager capture failed: {}", e))
    })?;

    let width = image.width();
    let height = image.height();
    debug!("ScreenCaptureKit: captured {}x{} image", width, height);

    // Get raw RGBA pixel data directly from SCK's CGImage
    let rgba_data = image.rgba_data().map_err(|e| {
        AutomationError::PlatformError(format!("Failed to get RGBA data from SCK image: {}", e))
    })?;

    let data_len = rgba_data.len();

    // Convert raw RGBA data to ImageBuffer
    ImageBuffer::from_raw(width as u32, height as u32, rgba_data)
        .ok_or_else(|| AutomationError::PlatformError(
            format!("Failed to create ImageBuffer from SCK data: dimensions {}x{}, data length {} (expected {})",
                width, height, data_len, width * height * 4)
        ))
}

/// Native pixel size of a display. The current mode's pixel size is the
/// truth; if CoreGraphics gives none (or zero), fall back to the point size
/// SCK reported so the request is never 0x0.
#[cfg(feature = "screencapturekit-backend")]
fn native_pixel_size(display_id: CGDirectDisplayID, points_w: u32, points_h: u32) -> (u32, u32) {
    let mode = core_graphics::display::CGDisplay::new(display_id).display_mode();
    let mode_px = mode.map(|m| (m.pixel_width(), m.pixel_height()));
    pick_pixel_size(mode_px, points_w, points_h)
}

/// Pure choice behind `native_pixel_size`, so it is testable off-device.
#[cfg(feature = "screencapturekit-backend")]
fn pick_pixel_size(mode_px: Option<(u64, u64)>, points_w: u32, points_h: u32) -> (u32, u32) {
    match mode_px {
        Some((w, h)) if w > 0 && h > 0 => (
            u32::try_from(w).unwrap_or(points_w),
            u32::try_from(h).unwrap_or(points_h),
        ),
        _ => (points_w.max(1), points_h.max(1)),
    }
}

/// A window's pixels and its frame (x, y, width, height) in screen points.
pub type WindowCapture = (ImageBuffer<Rgba<u8>, Vec<u8>>, (f64, f64, f64, f64));

/// One window, captured on its own at one pixel per point, with its frame in
/// screen points at the moment of capture.
///
/// ScreenCaptureKit renders the window itself rather than cropping the
/// display, so a window that is behind others still comes out whole. That is
/// what lets an agent work in a window the person is not looking at. A
/// minimized window is not on screen and cannot be captured.
pub fn capture_window_buffer(window_id: u32) -> Result<WindowCapture, AutomationError> {
    #[cfg(feature = "screencapturekit-backend")]
    {
        if capture_backend() == CaptureBackend::ScreenCaptureKit {
            match capture_window_via_screencapturekit(window_id) {
                Ok(capture) => return Ok(capture),
                Err(e) => warn!(
                    "ScreenCaptureKit window capture failed, falling back to CoreGraphics: {}",
                    e
                ),
            }
        } else {
            debug!("ScreenCaptureKit window capture needs macOS 14; using CoreGraphics");
        }
    }

    capture_window_via_coregraphics(window_id)
}

/// One window, captured by ScreenCaptureKit.
///
/// macOS 14+ only. The check cannot live inside `SCScreenshotManager`'s own
/// call — Swift's availability model expects the caller to have made it, and
/// Rust has none (see `capture_backend`) — so it is made twice on the way in:
/// once by the caller to choose a backend, and once at the top of this
/// function so that forgetting the first is an error rather than a hang.
#[cfg(feature = "screencapturekit-backend")]
fn capture_window_via_screencapturekit(window_id: u32) -> Result<WindowCapture, AutomationError> {
    run_screencapturekit_bounded(
        "Window capture",
        SCREENCAPTUREKIT_TIMEOUT,
        &STALLED_SCREENCAPTUREKIT_CAPTURES,
        move || capture_window_via_screencapturekit_unbounded(window_id),
    )
}

/// The body of `capture_window_via_screencapturekit`, without its deadline.
#[cfg(feature = "screencapturekit-backend")]
fn capture_window_via_screencapturekit_unbounded(
    window_id: u32,
) -> Result<WindowCapture, AutomationError> {
    use screencapturekit::screenshot_manager::SCScreenshotManager;
    use screencapturekit::shareable_content::SCShareableContent;
    use screencapturekit::stream::configuration::SCStreamConfiguration;
    use screencapturekit::stream::content_filter::SCContentFilter;

    // The gate lives here as well as at the call site, on purpose. Below
    // macOS 14 the class reference is NULL and the call never returns, so a
    // caller that forgets the check does not get an error, it gets a thread
    // parked forever (LAC-7986). Refusing here turns that back into an
    // ordinary error, which every caller already degrades to CoreGraphics.
    if capture_backend() != CaptureBackend::ScreenCaptureKit {
        return Err(AutomationError::PlatformError(
            "ScreenCaptureKit window capture needs macOS 14; this host must use CoreGraphics"
                .to_string(),
        ));
    }

    let content = SCShareableContent::get().map_err(|e| {
        AutomationError::PlatformError(format!("SCShareableContent::get failed: {}", e))
    })?;
    let windows = content.windows();
    let window = windows
        .iter()
        .find(|w| w.window_id() == window_id)
        .ok_or_else(|| {
            AutomationError::PlatformError(format!(
                "Window {} is not on screen (it may be minimized or closed)",
                window_id
            ))
        })?;
    let frame = window.frame();
    if frame.width < 1.0 || frame.height < 1.0 {
        return Err(AutomationError::PlatformError(format!(
            "Window {} has no area to capture",
            window_id
        )));
    }

    let filter = SCContentFilter::create().with_window(window).build();
    let config = SCStreamConfiguration::new()
        .with_width(frame.width.round() as u32)
        .with_height(frame.height.round() as u32)
        .with_scales_to_fit(true)
        .with_shows_cursor(false)
        .with_ignores_shadows_single_window(true);

    let image = SCScreenshotManager::capture_image(&filter, &config)
        .map_err(|e| AutomationError::PlatformError(format!("Window capture failed: {}", e)))?;
    let width = image.width() as u32;
    let height = image.height() as u32;
    let rgba = image.rgba_data().map_err(|e| {
        AutomationError::PlatformError(format!("Failed to read the window image: {}", e))
    })?;
    let buffer = ImageBuffer::from_raw(width, height, rgba).ok_or_else(|| {
        AutomationError::PlatformError(format!(
            "Window image has the wrong size for {}x{}",
            width, height
        ))
    })?;
    Ok((buffer, (frame.x, frame.y, frame.width, frame.height)))
}

/// One window, captured with `CGWindowListCreateImage` at one pixel per point.
///
/// `kCGWindowListOptionIncludingWindow` composites this window alone, so the
/// result is not a crop of the screen and does not contain whatever is in
/// front. What it cannot promise is freshness: it draws from the window
/// server's backing store, which an occluded or fully off-screen window is not
/// guaranteed to keep current, whereas ScreenCaptureKit re-renders the window
/// on demand. So the ScreenCaptureKit path above stays preferred wherever it
/// exists, and this one is the answer below macOS 14 (see `capture_backend`),
/// where nothing else exists at all.
///
/// Deprecated in macOS 15.0, and deliberately still here: a deprecation on 15
/// does not reach back to the hosts that have no alternative.
///
/// The frame is returned in points alongside the pixels. Callers derive the
/// scale from the two (`ax_targeting::capture_window` divides frame width by
/// image width) rather than assuming they are equal, so
/// `kCGWindowImageNominalResolution` keeps the payload small and matches the
/// ScreenCaptureKit path's one-pixel-per-point output without being load
/// bearing for coordinates.
pub fn capture_window_via_coregraphics(window_id: u32) -> Result<WindowCapture, AutomationError> {
    use core_graphics::display::CGRectNull;
    use core_graphics::window::{
        create_image, kCGWindowImageBoundsIgnoreFraming, kCGWindowImageNominalResolution,
        kCGWindowListOptionIncludingWindow,
    };

    // The frame comes from the same window list the rest of the targeting code
    // reads, so a window this path cannot capture reports the same way it does
    // on the ScreenCaptureKit path: not on screen.
    let frame = super::display::list_window_records()
        .into_iter()
        .find(|record| record.id == window_id)
        .map(|record| record.bounds)
        .ok_or_else(|| {
            AutomationError::PlatformError(format!(
                "Window {} is not on screen (it may be minimized or closed)",
                window_id
            ))
        })?;

    let (_, _, width, height) = frame;
    if width < 1.0 || height < 1.0 {
        return Err(AutomationError::PlatformError(format!(
            "Window {} has no area to capture",
            window_id
        )));
    }

    // `CGRectNull` is the documented way to say "the bounds of the windows in
    // the list" rather than a screen crop, and nominal resolution gives one
    // pixel per point — the same scale the ScreenCaptureKit path produces with
    // `with_scales_to_fit`, so callers see one contract either way.
    // SAFETY: `CGRectNull` is an immutable `extern static CGRect` exported by
    // CoreGraphics, which is linked unconditionally. Reading it copies a
    // plain `#[repr(C)]` value and touches no pointer.
    let null_rect = unsafe { CGRectNull };

    let cg_image = create_image(
        null_rect,
        kCGWindowListOptionIncludingWindow,
        window_id,
        kCGWindowImageBoundsIgnoreFraming | kCGWindowImageNominalResolution,
    )
    .ok_or_else(|| {
        AutomationError::PlatformError(format!(
            "CoreGraphics returned no image for window {} \
             (Screen Recording permission may be missing, or the window just closed)",
            window_id
        ))
    })?;

    let buffer = cgimage_to_imagebuffer(cg_image)?;
    Ok((buffer, frame))
}

/// Captures a screenshot of the specified display and returns it as an ImageBuffer.
///
/// Uses ScreenCaptureKit on macOS 14.0+ for the performance, and
/// `CGDisplay::screenshot()` below that. Which one runs is decided by
/// `capture_backend()` *before* the call: the error arm below is only for a
/// ScreenCaptureKit failure on a host that has it, never for an old host.
fn capture_display_buffer(
    display_id: Option<CGDirectDisplayID>,
) -> Result<ImageBuffer<Rgba<u8>, Vec<u8>>, AutomationError> {
    // Try ScreenCaptureKit first (macOS 14.0+, 8x faster, 50% less CPU).
    // The version check is not an optimisation: below macOS 14 the call does
    // not fail, it never returns. See `capture_backend`.
    #[cfg(feature = "screencapturekit-backend")]
    {
        if capture_backend() == CaptureBackend::ScreenCaptureKit
            && super::capture_backend::force_coregraphics_screenshot()
        {
            // QA switch (LAC-10181): behave as if ScreenCaptureKit had errored.
            warn!(
                "{} is set: skipping ScreenCaptureKit, using the CoreGraphics fallback",
                super::capture_backend::FORCE_COREGRAPHICS_ENV
            );
        } else if capture_backend() == CaptureBackend::ScreenCaptureKit {
            match capture_via_screencapturekit(display_id) {
                Ok(buffer) => {
                    debug!("Screenshot captured via ScreenCaptureKit");
                    return Ok(buffer);
                }
                Err(e) => {
                    warn!(
                        "ScreenCaptureKit capture failed, falling back to CoreGraphics: {}",
                        e
                    );
                }
            }
        } else {
            debug!("ScreenCaptureKit screenshots need macOS 14; using CoreGraphics");
        }
    }

    // CoreGraphics, still without Juno's own windows. This runs on every host
    // below macOS 14 and whenever ScreenCaptureKit errors above it.
    match capture_screenshot_cgimage_excluding_self(display_id) {
        Ok(cg_image) => return cgimage_to_imagebuffer(cg_image),
        Err(e) => warn!(
            "CoreGraphics capture without Juno's windows failed, capturing the whole display: {}",
            e
        ),
    }

    // Last resort: CGDisplay::screenshot (deprecated in macOS 15.0). This one
    // shows Juno's own windows, which is still better than no screenshot.
    let cg_image = capture_screenshot_cgimage_legacy(display_id)?;
    cgimage_to_imagebuffer(cg_image)
}

/// The display, composited by CoreGraphics from every on-screen window except
/// this process's own.
///
/// The CoreGraphics counterpart of the self-exclusion in
/// `capture_via_screencapturekit`. `CGDisplay::screenshot` has no way to leave
/// a window out, so the cursor overlay (with the session tag naming the
/// person's request), the floating bar and the panel all reached the model
/// (LAC-10124). Juno's windows are filtered out of the window list instead of
/// being marked `NSWindowSharingNone`, which would also hide them from screen
/// sharing and QA recordings.
fn capture_screenshot_cgimage_excluding_self(
    display_id: Option<CGDirectDisplayID>,
) -> Result<CGImage, AutomationError> {
    use core_foundation::array::CFArray;
    use core_graphics::window::{create_image_from_array, kCGWindowImageDefault};
    use std::os::raw::c_void;

    let records = super::display::list_screen_window_records();
    if records.is_empty() {
        return Err(AutomationError::PlatformError(
            "The window list is empty, so there is nothing to composite".to_string(),
        ));
    }
    let own_pid = i32::try_from(std::process::id()).map_err(|_| {
        AutomationError::PlatformError("This process id does not fit in i32".to_string())
    })?;
    let ids = crate::window_target::window_ids_excluding_pid(&records, own_pid);
    debug!(
        "CoreGraphics: compositing {} of {} on-screen window(s), leaving out Juno's own",
        ids.len(),
        records.len()
    );

    // The array holds bare CGWindowIDs cast to pointers, with no retain
    // callbacks: the layout `CGWindowListCreateImageFromArray` documents.
    let pointers: Vec<*const c_void> = ids.iter().map(|&id| id as usize as *const c_void).collect();
    let window_array = CFArray::from_copyable(&pointers);

    let target_display_id = display_id.unwrap_or_else(|| unsafe { CGMainDisplayID() });
    let bounds = unsafe { CGDisplayBounds(target_display_id) };

    create_image_from_array(bounds, window_array, kCGWindowImageDefault).ok_or_else(|| {
        AutomationError::PlatformError(format!(
            "CoreGraphics returned no image for display {} \
             (Screen Recording permission may be missing)",
            target_display_id
        ))
    })
}

/// Legacy screenshot capture using CGDisplay::screenshot.
/// Deprecated in macOS 15.0 — prefer ScreenCaptureKit via `capture_display_buffer()`.
fn capture_screenshot_cgimage_legacy(
    display_id: Option<CGDirectDisplayID>,
) -> Result<CGImage, AutomationError> {
    unsafe {
        let target_display_id = display_id.unwrap_or_else(|| {
            warn!("capture_screenshot_cgimage_legacy called with None display_id, defaulting to main display.");
            CGMainDisplayID()
        });
        let cg_image = CGDisplay::screenshot(CGDisplayBounds(target_display_id), 0, 0, 0)
            .ok_or_else(|| {
                AutomationError::PlatformError(format!(
                    "Failed to capture screenshot for display ID {}",
                    target_display_id
                ))
            })?;
        Ok(cg_image)
    }
}

/// Finds the CGDirectDisplayID of the display containing the given point (in global coordinates).
fn find_display_containing_point(point: CGPoint) -> Result<CGDirectDisplayID, AutomationError> {
    unsafe {
        const MAX_DISPLAYS: u32 = 16; // Assume a reasonable maximum number of displays
        let mut online_displays = [0; MAX_DISPLAYS as usize];
        let mut display_count: u32 = 0;

        // Get the list of online displays
        let result = CGGetActiveDisplayList(
            MAX_DISPLAYS,
            online_displays.as_mut_ptr(),
            &mut display_count,
        );
        if result != 0 {
            // Check for errors (kCGErrorSuccess is 0)
            return Err(AutomationError::PlatformError(format!(
                "Failed to get online display list: error code {}",
                result
            )));
        }

        if display_count == 0 {
            return Err(AutomationError::PlatformError(
                "No active displays found".to_string(),
            ));
        }

        // Iterate through the displays and check if the point is within their bounds
        for i in 0..display_count {
            let display_id = online_displays[i as usize];
            let bounds: CGRect = CGDisplayBounds(display_id);
            if bounds.contains(&point) {
                debug!(
                    "Point ({}, {}) found on display {} with bounds {:?}",
                    point.x, point.y, display_id, bounds
                );
                return Ok(display_id);
            }
        }

        // If no display contains the point (e.g., point is in the bezel space?)
        // Fallback: return the main display ID
        warn!(
            "Point ({}, {}) not found within any display bounds. Falling back to main display.",
            point.x, point.y
        );
        Ok(CGMainDisplayID())
        // Or return an error if preferred:
        // Err(AutomationError::PlatformError(format!("Point ({}, {}) not found on any active display", point.x, point.y)))
    }
}

/// Checks if the current process has accessibility permissions.
pub fn check_accessibility_permissions() -> bool {
    unsafe {
        // Call the FFI function. Passing NULL (as CFDictionaryRef which is a pointer)
        // for options dictionary defaults to checking standard accessibility trust.
        use super::ffi::AXIsProcessTrustedWithOptions;
        AXIsProcessTrustedWithOptions(std::ptr::null())
    }
}

pub fn get_display_bounds(
    display_id: Option<CGDirectDisplayID>,
) -> Result<CGRect, AutomationError> {
    unsafe {
        // Use unwrap_or_else with a closure for unsafe call
        let target_display_id = display_id.unwrap_or_else(|| CGMainDisplayID());
        let bounds = CGDisplayBounds(target_display_id);
        if bounds.size.width == 0.0 || bounds.size.height == 0.0 {
            Err(AutomationError::PlatformError(format!(
                "Invalid display bounds for display ID: {:?}",
                target_display_id
            )))
        } else {
            Ok(bounds)
        }
    }
}

/// Convert global screen coordinates to window-relative coordinates.
/// Returns (x, y) relative to the window's top-left corner.
pub fn global_to_window_coordinates(
    global_x: f64,
    global_y: f64,
    window_element: &MacOSUIElement,
) -> Result<(f64, f64), AutomationError> {
    // Verify that the element is a window
    let attrs = window_element.attributes();
    if attrs.role != "AXWindow" {
        return Err(AutomationError::PlatformError(format!(
            "Element is not a window. Expected role 'AXWindow', got '{}'",
            attrs.role
        )));
    }

    // Get window bounds
    let (window_x, window_y, _width, _height) = window_element.bounds()?;

    // Convert to window-relative coordinates
    let relative_x = global_x - window_x;
    let relative_y = global_y - window_y;

    Ok((relative_x, relative_y))
}

/// Convert window-relative coordinates to global screen coordinates.
/// Takes (x, y) relative to the window's top-left corner and returns global coordinates.
pub fn window_to_global_coordinates(
    window_x: f64,
    window_y: f64,
    window_element: &MacOSUIElement,
) -> Result<(f64, f64), AutomationError> {
    // Verify that the element is a window
    let attrs = window_element.attributes();
    if attrs.role != "AXWindow" {
        return Err(AutomationError::PlatformError(format!(
            "Element is not a window. Expected role 'AXWindow', got '{}'",
            attrs.role
        )));
    }

    // Get window bounds
    let (global_window_x, global_window_y, _width, _height) = window_element.bounds()?;

    // Convert to global coordinates
    let global_x = global_window_x + window_x;
    let global_y = global_window_y + window_y;

    Ok((global_x, global_y))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "screencapturekit-backend")]
    #[test]
    fn pixel_size_prefers_native_mode_over_points() {
        // MBP 14": 1512x982 points, 3024x1964 pixels (LAC-10185).
        assert_eq!(pick_pixel_size(Some((3024, 1964)), 1512, 982), (3024, 1964));
    }

    #[cfg(feature = "screencapturekit-backend")]
    #[test]
    fn pixel_size_falls_back_to_points_and_never_zero() {
        assert_eq!(pick_pixel_size(None, 1440, 900), (1440, 900));
        assert_eq!(pick_pixel_size(Some((0, 0)), 1440, 900), (1440, 900));
        assert_eq!(pick_pixel_size(None, 0, 0), (1, 1));
    }

    #[test]
    fn test_macos_role_to_generic_role_known() {
        assert_eq!(macos_role_to_generic_role("AXWindow"), vec!["window"]);
        assert_eq!(macos_role_to_generic_role("AXButton"), vec!["button"]);
        assert_eq!(macos_role_to_generic_role("AXMenuItem"), vec!["button"]);
        assert_eq!(macos_role_to_generic_role("AXMenuBarItem"), vec!["button"]);
        assert_eq!(
            macos_role_to_generic_role("axtextfield"),
            vec!["textfield", "input", "textbox", "url", "urlfield"]
        ); // Case insensitive
        assert_eq!(macos_role_to_generic_role("AXList"), vec!["list"]);
        assert_eq!(macos_role_to_generic_role("AXCell"), vec!["listitem"]);
        assert_eq!(macos_role_to_generic_role("AXSheet"), vec!["dialog"]);
        assert_eq!(macos_role_to_generic_role("AXDialog"), vec!["dialog"]);
        assert_eq!(
            macos_role_to_generic_role("AXGroup"),
            vec!["group", "genericElement"]
        );
    }

    #[test]
    fn test_macos_role_to_generic_role_unknown() {
        assert_eq!(
            macos_role_to_generic_role("AXUnknownRole"),
            vec!["AXUnknownRole"]
        );
        assert_eq!(
            macos_role_to_generic_role("SomeOtherRole"),
            vec!["SomeOtherRole"]
        );
    }

    #[test]
    fn test_macos_role_to_generic_role_case_insensitivity() {
        assert_eq!(macos_role_to_generic_role("axwindow"), vec!["window"]);
        assert_eq!(macos_role_to_generic_role("aXbUtToN"), vec!["button"]);
    }

    #[test]
    fn test_macos_role_to_generic_role_textfield_variants() {
        let expected = vec!["textfield", "input", "textbox", "url", "urlfield"];
        assert_eq!(macos_role_to_generic_role("AXTextField"), expected);
        assert_eq!(macos_role_to_generic_role("AXTextArea"), expected);
        assert_eq!(macos_role_to_generic_role("AXTextEdit"), expected);
        assert_eq!(macos_role_to_generic_role("AXSearchField"), expected);
        assert_eq!(macos_role_to_generic_role("AXURIField"), expected);
        assert_eq!(macos_role_to_generic_role("AXAddressField"), expected);
    }

    #[test]
    fn test_macos_role_to_generic_role_group_variants() {
        let expected = vec!["group", "genericElement"];
        assert_eq!(macos_role_to_generic_role("AXGroup"), expected);
        assert_eq!(macos_role_to_generic_role("AXGenericElement"), expected);
        assert_eq!(macos_role_to_generic_role("AXWebArea"), expected);
    }

    /// A ScreenCaptureKit capture that never answers must not hang the caller:
    /// it times out, later captures are refused at once while it is parked,
    /// and ScreenCaptureKit is used again once it finally returns.
    #[cfg(feature = "screencapturekit-backend")]
    #[test]
    fn test_screencapturekit_capture_is_bounded() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::mpsc;
        use std::time::{Duration, Instant};

        static STALLED: AtomicUsize = AtomicUsize::new(0);
        let timeout = Duration::from_millis(50);
        let (release, parked) = mpsc::channel::<()>();

        let started = Instant::now();
        let stuck = run_screencapturekit_bounded("test", timeout, &STALLED, move || {
            let _ = parked.recv();
            Ok(1)
        });
        assert!(stuck.is_err());
        assert!(started.elapsed() < Duration::from_secs(2));
        assert_eq!(STALLED.load(Ordering::SeqCst), 1);

        let refused = run_screencapturekit_bounded("test", timeout, &STALLED, || Ok(2));
        assert!(refused.is_err(), "a parked capture must refuse new ones");

        release.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while STALLED.load(Ordering::SeqCst) != 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(STALLED.load(Ordering::SeqCst), 0);

        let recovered = run_screencapturekit_bounded("test", timeout, &STALLED, || Ok(3));
        assert_eq!(recovered.unwrap(), 3);
    }

    /// Verifies that the current-process PID is a valid positive integer.
    /// The screenshot self-exclusion path uses `std::process::id() as i32`; this
    /// confirms the cast is safe at test-runner time.
    #[test]
    fn test_screenshot_exclusion_pid_is_valid() {
        let pid = std::process::id() as i32;
        assert!(pid > 0, "current PID should be positive, got {pid}");
    }

    /// Smoke-test the SCK self-exclusion path: enumerate all windows, filter by PID,
    /// and confirm the result is a valid (possibly-empty) list without panicking.
    ///
    /// Ignored by default because it requires screen-recording permission and an
    /// active display. Run with: `cargo test -- --ignored test_screenshot_self_exclusion`
    #[cfg(feature = "screencapturekit-backend")]
    #[test]
    #[ignore = "requires screen-recording permission and active display"]
    fn test_screenshot_self_exclusion() {
        use screencapturekit::shareable_content::SCShareableContent;

        let current_pid = match i32::try_from(std::process::id()) {
            Ok(p) => p,
            Err(_) => return, // extremely unlikely; skip rather than panic
        };

        let content = match SCShareableContent::get() {
            Ok(c) => c,
            Err(_) => return, // no screen-recording permission in this environment
        };

        let all_windows = content.windows();
        let own_count = all_windows
            .iter()
            .filter(|w| {
                w.owning_application()
                    .map(|app| app.process_id() == current_pid)
                    .unwrap_or(false)
            })
            .count();

        println!("PID {current_pid}: {own_count} own-process window(s) found in SCK enumeration");

        // The full capture pipeline must succeed without panicking
        let result = capture_and_encode_screenshot();
        assert!(
            result.is_ok(),
            "capture_and_encode_screenshot failed: {:?}",
            result.err()
        );
    }
}
